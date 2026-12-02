use std::num::NonZeroU32;
use std::sync::atomic::Ordering;
use std::sync::{Arc, Once};
use std::time::Duration;

use audio_samples::AudioSamples;
use audio_samples::simd_conversions;
use cpal::FromSample;
use cpal::traits::{DeviceTrait, HostTrait};
use non_empty_slice::NonEmptySlice;

use crate::device::{DeviceControl, Link, for_format, open, try_set_rt_priority};
use crate::devices::{AudioDevice, DeviceOptions, choose};
use crate::error::StreamingError;
use crate::format::AudioFormat;
use crate::ring::{drain, drain_or_silence, push_all};
use crate::stop::StopHandle;
use crate::traits::AudioSink;

/// An [`AudioSink`] that plays audio through an output device (speaker, headphones).
///
/// Audio is written into a lock-free ring buffer by [`write_chunk`](AudioSink::write_chunk).
/// The cpal callback drains that buffer on a dedicated thread, notifying the non-RT side
/// via condvar when space opens up. Underrun produces silence rather than stalling.
///
/// The cpal callback thread requests `SCHED_FIFO` priority on Linux on its first
/// invocation. This silently fails without `CAP_SYS_NICE` or rtkit — configure
/// `/etc/security/limits.d/audio.conf` (`@audio - rtprio 95`) for production use.
pub struct DevicePlayback {
    control: DeviceControl,
    producer: rtrb::Producer<f32>,
    channels: u16,
    sample_rate: u32,
    format: AudioFormat,
    interleaved: Vec<f32>,
    link: Arc<Link>,
}

impl DevicePlayback {
    /// Open the system default output device.
    ///
    /// `target_latency` requests a device callback period as a duration:
    /// - `None`                              — let the driver choose (typically 10–20 ms)
    /// - `Some(Duration::from_millis(5))`    — typical professional target
    /// - `Some(Duration::from_millis(2))`    — low-latency; requires JACK/PipeWire and RT scheduling
    ///
    /// The actual period is rounded to the nearest integer frame count at the device's
    /// sample rate. The ring buffer is sized to 8× the period.
    ///
    /// # Errors
    /// There is no default device, it cannot be opened, or `target_latency` is shorter than a
    /// frame or longer than a second.
    pub fn from_default_output(target_latency: Option<Duration>) -> Result<Self, StreamingError> {
        let host = cpal::default_host();
        let device = host
            .default_output_device()
            .ok_or_else(|| StreamingError::Parameter("no default output device".into()))?;
        Self::from_device(&device, target_latency)
    }

    /// Open a specific cpal device for playback.
    pub fn from_device(
        device: &cpal::Device,
        target_latency: Option<Duration>,
    ) -> Result<Self, StreamingError> {
        Self::open(
            &AudioDevice(device.clone()),
            &DeviceOptions {
                latency: target_latency,
                ..DeviceOptions::new()
            },
        )
    }

    /// Open `device` in the format `options` asks for.
    ///
    /// # Errors
    /// The device does not support the format, cannot be opened, or the latency is shorter than
    /// a frame or longer than a second.
    pub fn open(device: &AudioDevice, options: &DeviceOptions) -> Result<Self, StreamingError> {
        let device = &device.0;
        let supported = choose(device, false, options)?;
        let format = supported.sample_format();
        let (stream, producer, link) =
            open(&supported, options.latency, |config, capacity, link| {
                for_format!(format, build_output(device, config, capacity, link))
            })?;
        Ok(Self {
            control: DeviceControl::new(stream, Arc::clone(&link)),
            producer,
            format: AudioFormat::new(supported.sample_rate(), u32::from(supported.channels()))?,
            channels: supported.channels(),
            sample_rate: supported.sample_rate(),
            interleaved: Vec::new(),
            link,
        })
    }

    /// The device's sample rate and channel count.
    pub fn format(&self) -> AudioFormat {
        self.format
    }

    /// Pauses, resumes and watches this device after something else owns it.
    pub fn control(&self) -> DeviceControl {
        self.control.clone()
    }

    /// Sample rate reported by the device. Use this to allocate `AudioSamples` buffers.
    pub fn sample_rate(&self) -> u32 {
        self.sample_rate
    }

    /// Channel count reported by the device. Use this to allocate `AudioSamples` buffers.
    pub fn channels(&self) -> u16 {
        self.channels
    }

    /// Number of playback underruns since the stream was opened.
    ///
    /// An underrun means the ring buffer was empty when the callback fired and silence
    /// was played. Ask for a longer period or reduce processing load to eliminate xruns.
    pub fn xruns(&self) -> u32 {
        self.control.xruns()
    }

    /// Take the last error the device reported that did not end the stream.
    ///
    /// A lost device is also returned by every later read, write and flush.
    pub fn take_error(&self) -> Option<StreamingError> {
        self.control.take_error()
    }

    /// Pause playback.
    ///
    /// The cpal callback stops firing entirely — no CPU cost, no xrun growth. Audio
    /// already queued in the ring buffer stays put; [`resume`](Self::resume) picks up
    /// exactly where playback left off. While paused, a chunk that does not fit in the
    /// ring buffer is an error.
    pub fn pause(&self) -> Result<(), StreamingError> {
        self.control.pause()
    }

    /// Resume playback after [`pause`](Self::pause).
    pub fn resume(&self) -> Result<(), StreamingError> {
        self.control.resume()
    }
}

impl Drop for DevicePlayback {
    fn drop(&mut self) {
        self.control.close();
    }
}

impl AudioSink for DevicePlayback {
    type Sample = f32;
    type Error = StreamingError;

    fn stop_handle(&self) -> Option<StopHandle> {
        Some(self.link.stop.clone())
    }

    /// Queues the whole chunk, waiting for room as needed.
    ///
    /// # Errors
    /// The chunk's sample rate differs from the device's, or its channel count does and is not
    /// one; the device is lost or stops taking audio; or it is paused without room for the chunk,
    /// in which case nothing is queued.
    fn write_chunk(&mut self, chunk: &AudioSamples<'static, f32>) -> Result<(), StreamingError> {
        check_format(chunk, self.channels, self.sample_rate)?;
        self.link.check()?;
        interleave(chunk, self.channels, &mut self.interleaved)?;
        if self.producer.slots() < self.interleaved.len() {
            self.link.check_paused()?;
        }
        push_all(
            &mut self.producer,
            &self.link,
            usize::from(self.channels),
            &self.interleaved,
        )?;
        self.link.active.store(true, Ordering::Release);
        Ok(())
    }

    /// Waits until the device has played everything queued.
    fn flush(&mut self) -> Result<(), StreamingError> {
        self.link.check()?;
        // Silence after the last chunk is not an xrun.
        let played = self.link.active.swap(false, Ordering::AcqRel);
        let queued = self.producer.slots() < self.producer.buffer().capacity();
        drain(&self.producer, &self.link)?;
        if played || queued {
            // The last block has left the ring but is still in the device.
            let delay = Duration::from_nanos(self.link.delay.load(Ordering::Acquire));
            self.link.sleep(delay.min(MAX_DEVICE_DELAY))?;
        }
        Ok(())
    }

    fn finalize(mut self) -> Result<(), StreamingError> {
        self.flush()
    }
}

/// Limits the wait for a device that reports an implausible delay.
const MAX_DEVICE_DELAY: Duration = Duration::from_secs(5);

/// Write `chunk` to `out` with its channels interleaved. One channel goes to every channel.
fn interleave(
    chunk: &AudioSamples<'_, f32>,
    channels: u16,
    out: &mut Vec<f32>,
) -> Result<(), StreamingError> {
    let per_frame = usize::from(channels);
    let flat = match chunk.as_mono() {
        Some(mono) => mono.as_slice(),
        None => chunk.as_multi_channel().and_then(|m| m.as_slice()),
    }
    .ok_or_else(|| StreamingError::Parameter("source buffer not contiguous".into()))?;
    out.resize(chunk.samples_per_channel().get() * per_frame, 0.0);

    if chunk.num_channels().get() == 1 {
        for (frame, &s) in out.chunks_exact_mut(per_frame.max(1)).zip(flat) {
            frame.fill(s);
        }
    } else if let (Some(from), Some(to), Some(count)) = (
        NonEmptySlice::new(flat),
        NonEmptySlice::new_mut(out.as_mut_slice()),
        NonZeroU32::new(u32::from(channels)),
    ) {
        simd_conversions::interleave_multi(from, to, count)?;
    }
    Ok(())
}

/// The chunk must have the device's sample rate and, unless it has one channel, its channel count.
fn check_format(
    chunk: &AudioSamples<'_, f32>,
    channels: u16,
    sample_rate: u32,
) -> Result<(), StreamingError> {
    let rate = chunk.sample_rate().get();
    if rate != sample_rate {
        return Err(StreamingError::FormatMismatch(format!(
            "chunk is {rate} Hz, device is {sample_rate} Hz"
        )));
    }
    let chunk_channels = chunk.num_channels().get();
    if chunk_channels != 1 && chunk_channels != u32::from(channels) {
        return Err(StreamingError::FormatMismatch(format!(
            "chunk has {chunk_channels} channels, device has {channels}"
        )));
    }
    Ok(())
}

fn build_output<T>(
    device: &cpal::Device,
    config: cpal::StreamConfig,
    capacity: usize,
    link: Arc<Link>,
) -> Result<(cpal::Stream, rtrb::Producer<f32>), StreamingError>
where
    T: cpal::SizedSample + FromSample<f32>,
{
    let (producer, mut consumer) = rtrb::RingBuffer::new(capacity);
    let rt_once = Once::new();
    let errors = Arc::clone(&link);
    let samples_per_second = u64::from(config.sample_rate) * u64::from(config.channels);
    let stream = device.build_output_stream(
        config,
        move |data: &mut [T], info: &cpal::OutputCallbackInfo| {
            try_set_rt_priority(&rt_once);
            // Stored before the ring is emptied, so a flush that sees it empty sees this delay.
            let time = info.timestamp();
            let ahead = time.playback.saturating_duration_since(time.callback);
            let block = data.len() as u64 * 1_000_000_000 / samples_per_second;
            let delay = u64::try_from(ahead.as_nanos()).unwrap_or(u64::MAX);
            link.delay
                .store(delay.saturating_add(block), Ordering::Release);
            if drain_or_silence(&mut consumer, data, T::EQUILIBRIUM, T::from_sample) {
                link.count_xrun();
            }
            link.notify();
        },
        move |e| errors.report(e),
        None,
    )?;
    Ok((stream, producer))
}

#[cfg(test)]
mod tests {
    use super::*;
    use audio_samples::{nzu, sample_rate};

    #[test]
    fn chunks_must_match_the_device() {
        let mono = AudioSamples::<f32>::zeros_mono(nzu!(8), sample_rate!(48000));
        assert!(check_format(&mono, 2, 48_000).is_ok());
        assert!(matches!(
            check_format(&mono, 2, 44_100),
            Err(StreamingError::FormatMismatch(_))
        ));
        let channels = NonZeroU32::new(6).unwrap();
        let six = AudioSamples::<f32>::zeros_multi_channel(channels, nzu!(8), sample_rate!(48000));
        assert!(check_format(&six, 6, 48_000).is_ok());
        assert!(matches!(
            check_format(&six, 2, 48_000),
            Err(StreamingError::FormatMismatch(_))
        ));
    }

    #[test]
    fn one_channel_plays_on_every_channel() {
        let one = NonZeroU32::new(1).unwrap();
        let mut mono = AudioSamples::<f32>::zeros_mono(nzu!(3), sample_rate!(48000));
        let mut multi = AudioSamples::<f32>::zeros_multi_channel(one, nzu!(3), sample_rate!(48000));
        for chunk in [&mut mono, &mut multi] {
            chunk.apply(|_| 0.5);
            assert!(check_format(chunk, 2, 48_000).is_ok());
            let mut out = Vec::new();
            interleave(chunk, 2, &mut out).unwrap();
            assert_eq!(out, [0.5; 6]);
        }
    }
}
