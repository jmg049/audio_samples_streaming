use std::num::NonZeroU32;
use std::sync::atomic::Ordering;
use std::sync::{Arc, Once};
use std::time::Duration;

use audio_samples::AudioSamples;
use audio_samples::simd_conversions;
use cpal::traits::{DeviceTrait, HostTrait};
use cpal::{FromSample, Sample};
use non_empty_slice::NonEmptySlice;

use crate::device::{DeviceControl, Link, for_format, open, try_set_rt_priority};
use crate::devices::{AudioDevice, DeviceOptions, choose};
use crate::error::StreamingError;
use crate::format::AudioFormat;
use crate::ring::pop_all;
use crate::stop::StopHandle;
use crate::traits::AudioStream;

/// An [`AudioStream`] that captures audio from an input device (microphone, line-in).
///
/// Audio is captured on a dedicated cpal callback thread and written into a lock-free
/// ring buffer. [`fill_chunk`](AudioStream::fill_chunk) reads from the consumer side,
/// blocking on a condvar rather than spinning.
///
/// The cpal callback thread requests `SCHED_FIFO` priority on Linux on its first
/// invocation. This silently fails without `CAP_SYS_NICE` or rtkit — configure
/// `/etc/security/limits.d/audio.conf` (`@audio - rtprio 95`) for production use.
pub struct DeviceCapture {
    control: DeviceControl,
    consumer: rtrb::Consumer<f32>,
    channels: u16,
    sample_rate: u32,
    format: AudioFormat,
    scratch: Vec<f32>,
    link: Arc<Link>,
}

impl DeviceCapture {
    /// Open the system default input device.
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
    pub fn from_default_input(target_latency: Option<Duration>) -> Result<Self, StreamingError> {
        let host = cpal::default_host();
        let device = host
            .default_input_device()
            .ok_or_else(|| StreamingError::Parameter("no default input device".into()))?;
        Self::from_device(&device, target_latency)
    }

    /// Open a specific cpal device for capture.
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
        let supported = choose(device, true, options)?;
        let format = supported.sample_format();
        let (stream, consumer, link) =
            open(&supported, options.latency, |config, capacity, link| {
                for_format!(format, build_input(device, config, capacity, link))
            })?;
        Ok(Self {
            control: DeviceControl::new(stream, Arc::clone(&link)),
            consumer,
            format: AudioFormat::new(supported.sample_rate(), u32::from(supported.channels()))?,
            channels: supported.channels(),
            sample_rate: supported.sample_rate(),
            scratch: Vec::new(),
            link,
        })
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

    /// Number of gaps in the captured audio since the device delivered its first block.
    ///
    /// A gap is counted when the ring buffer was full and the newest samples were dropped,
    /// because `fill_chunk` was not called often enough, or when the driver overran because its
    /// thread did not run in time. Read more often, ask for a longer period, or reduce load.
    pub fn xruns(&self) -> u32 {
        self.control.xruns()
    }

    /// Take the last error the device reported that did not end the stream.
    ///
    /// A lost device is also returned by every later read, write and flush.
    pub fn take_error(&self) -> Option<StreamingError> {
        self.control.take_error()
    }

    /// Pause capture.
    ///
    /// The cpal callback stops firing entirely — no CPU cost, no xrun growth. Resume
    /// with [`resume`](Self::resume). Frames captured before pausing stay queued. While paused,
    /// `fill_chunk` returns them if they fill the whole buffer, and
    /// [`DevicePaused`](StreamingError::DevicePaused) otherwise, unless
    /// [`wait_while_paused`](DeviceControl::wait_while_paused) is on.
    ///
    /// # Errors
    /// The device is closed, or its driver cannot pause; the capture then carries on.
    pub fn pause(&self) -> Result<(), StreamingError> {
        self.control.pause()
    }

    /// Resume capture after [`pause`](Self::pause).
    pub fn resume(&self) -> Result<(), StreamingError> {
        self.control.resume()
    }
}

impl Drop for DeviceCapture {
    fn drop(&mut self) {
        self.control.close();
    }
}

impl AudioStream for DeviceCapture {
    type Sample = f32;
    type Error = StreamingError;

    fn stop_handle(&self) -> Option<StopHandle> {
        Some(self.link.stop.clone())
    }

    fn format(&self) -> AudioFormat {
        self.format
    }

    /// Fills the whole buffer, waiting for the device as needed.
    ///
    /// # Errors
    /// The buffer's sample rate or channel count differs from the device's, the device is lost or
    /// stops delivering audio, or it is paused before enough audio has arrived.
    fn fill_chunk(
        &mut self,
        buffer: &mut AudioSamples<'static, f32>,
    ) -> Result<Option<usize>, StreamingError> {
        check_format(buffer, self.channels, self.sample_rate)?;
        self.link.check()?;
        let frames = buffer.samples_per_channel().get();
        let channels = usize::from(self.channels);
        if self.consumer.slots() < frames * channels {
            self.link.check_paused()?;
        }

        if channels == 1 {
            let out = if buffer.as_mono().is_some() {
                buffer.as_mono_mut().and_then(|m| m.as_slice_mut())
            } else {
                buffer.as_multi_channel_mut().and_then(|m| m.as_slice_mut())
            };
            let out = out.ok_or_else(not_contiguous)?;
            pop_all(&mut self.consumer, &self.link, channels, out)?;
        } else {
            self.scratch.resize(frames * channels, 0.0);
            pop_all(&mut self.consumer, &self.link, channels, &mut self.scratch)?;
            let flat = buffer
                .as_multi_channel_mut()
                .and_then(|m| m.as_slice_mut())
                .ok_or_else(not_contiguous)?;
            if let (Some(from), Some(to), Some(count)) = (
                NonEmptySlice::new(&self.scratch),
                NonEmptySlice::new_mut(flat),
                NonZeroU32::new(u32::from(self.channels)),
            ) {
                simd_conversions::deinterleave_multi(from, to, count)?;
            }
        }
        Ok(Some(frames))
    }
}

fn not_contiguous() -> StreamingError {
    StreamingError::Parameter("buffer not contiguous".into())
}

/// The buffer must have the device's sample rate and channel count.
fn check_format(
    buffer: &AudioSamples<'_, f32>,
    channels: u16,
    sample_rate: u32,
) -> Result<(), StreamingError> {
    let (rate, count) = (buffer.sample_rate().get(), buffer.num_channels().get());
    if rate != sample_rate || count != u32::from(channels) {
        return Err(StreamingError::FormatMismatch(format!(
            "buffer is {rate} Hz with {count} channels, device is {sample_rate} Hz with {channels}"
        )));
    }
    Ok(())
}

fn build_input<T>(
    device: &cpal::Device,
    config: cpal::StreamConfig,
    capacity: usize,
    link: Arc<Link>,
) -> Result<(cpal::Stream, rtrb::Consumer<f32>), StreamingError>
where
    T: cpal::SizedSample,
    f32: FromSample<T>,
{
    let (mut producer, consumer) = rtrb::RingBuffer::new(capacity);
    let rt_once = Once::new();
    let errors = Arc::clone(&link);
    let stream = device.build_input_stream(
        config,
        move |data: &[T], _| {
            try_set_rt_priority(&rt_once);
            capture_block(&mut producer, &link, data);
        },
        move |e| errors.report(e),
        None,
    )?;
    Ok((stream, consumer))
}

/// Queue one block from the device callback. What does not fit is dropped and counted.
///
/// Xruns count from the first block on: one the driver reports while the stream starts loses
/// no audio from what is delivered.
#[inline]
fn capture_block<T>(producer: &mut rtrb::Producer<f32>, link: &Link, data: &[T])
where
    T: cpal::SizedSample,
    f32: FromSample<T>,
{
    if !link.active.load(Ordering::Relaxed) {
        link.active.store(true, Ordering::Release);
    }
    let n = producer.slots().min(data.len());
    if n < data.len() {
        link.count_xrun();
    }
    if let Ok(chunk) = producer.write_chunk_uninit(n) {
        chunk.fill_from_iter(data.iter().map(|&s| f32::from_sample(s)));
    }
    link.notify();
}

#[cfg(test)]
mod tests {
    use super::*;
    use audio_samples::{nzu, sample_rate};

    #[test]
    fn buffers_must_match_the_device() {
        let mono = AudioSamples::<f32>::zeros_mono(nzu!(8), sample_rate!(48000));
        assert!(check_format(&mono, 1, 48_000).is_ok());
        assert!(check_format(&mono, 2, 48_000).is_err());
        assert!(check_format(&mono, 1, 44_100).is_err());
    }

    #[test]
    fn an_xrun_before_the_first_block_is_not_a_dropout() {
        let xruns = |link: &Link| link.xruns.load(Ordering::Relaxed);
        let link = Link::new();
        let (mut producer, consumer) = rtrb::RingBuffer::new(16);
        // The driver can overrun while the stream starts, before any audio is delivered.
        link.report(cpal::Error::new(cpal::ErrorKind::Xrun));
        assert_eq!(xruns(&link), 0);

        capture_block(&mut producer, &link, &[1i16; 4]);
        assert_eq!(consumer.slots(), 4);
        link.report(cpal::Error::new(cpal::ErrorKind::Xrun));
        assert_eq!(xruns(&link), 1);

        // A block that does not fit is cut short and counted.
        capture_block(&mut producer, &link, &[1i16; 16]);
        assert_eq!(consumer.slots(), 16);
        assert_eq!(xruns(&link), 2);
    }
}
