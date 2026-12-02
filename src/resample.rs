use std::num::{NonZeroU32, NonZeroUsize};

use audio_samples::operations::types::ResamplingQuality;
use audio_samples::traits::StandardSample;
use audio_samples::{AudioSamples, StreamingResampler};

use crate::error::{StreamingError, StreamingResult};
use crate::format::AudioFormat;
use crate::pipeline::{check_frames, truncate_chunk};
use crate::stop::StopHandle;
use crate::traits::AudioStream;

/// Frames read from the inner source at a time.
const INPUT_FRAMES: NonZeroUsize = NonZeroUsize::new(1024).unwrap();

/// An [`AudioStream`] that converts another source to a different sample rate.
///
/// The whole output equals resampling the whole input at once, to rounding, and has
/// `ceil(frames * output_rate / input_rate)` frames. The resampler looks ahead, so a live
/// source is delayed by up to a few thousand input frames, depending on the quality and the
/// two rates.
///
/// On the last chunk the caller's buffer is shortened to the frames left, as file sources do.
pub struct ResampledStream<S: AudioStream> {
    inner: S,
    input: AudioSamples<'static, S::Sample>,
    output_rate: NonZeroU32,
    /// `None` when the rates are equal.
    resampler: Option<StreamingResampler<S::Sample>>,
    ready: Option<AudioSamples<'static, S::Sample>>,
    used: usize,
    ended: bool,
}

impl<S: AudioStream> ResampledStream<S>
where
    S::Sample: 'static,
{
    /// Convert `inner` to `output_rate` hertz.
    ///
    /// # Errors
    /// `output_rate` is zero, or the two rates are too far apart to convert.
    pub fn new(inner: S, output_rate: u32, quality: ResamplingQuality) -> StreamingResult<Self> {
        let format = inner.format();
        let input = format.buffer(INPUT_FRAMES);
        let output_rate = NonZeroU32::new(output_rate)
            .ok_or_else(|| StreamingError::Parameter("a sample rate of 0 Hz".into()))?;
        let resampler = if input.sample_rate() == output_rate {
            None
        } else {
            Some(StreamingResampler::new(
                input.sample_rate(),
                output_rate,
                input.num_channels(),
                quality,
            )?)
        };
        Ok(Self {
            inner,
            input,
            output_rate,
            resampler,
            ready: None,
            used: 0,
            ended: false,
        })
    }

    /// The inner source.
    pub fn inner(&self) -> &S {
        &self.inner
    }

    /// Change the inner source, such as by seeking, and drop the audio read before the change.
    pub fn restart_with<R>(&mut self, change: impl FnOnce(&mut S) -> R) -> R {
        let result = change(&mut self.inner);
        self.input = self.inner.format().buffer(INPUT_FRAMES);
        if let Some(resampler) = &mut self.resampler {
            resampler.reset();
        }
        self.ready = None;
        self.used = 0;
        self.ended = false;
        result
    }

    /// Get more resampled audio. Returns `false` at the end.
    fn refill(&mut self) -> StreamingResult<bool> {
        self.used = 0;
        self.ready = None;
        while self.ready.is_none() && !self.ended {
            if self.input.samples_per_channel() != INPUT_FRAMES {
                self.input = AudioFormat::of(&self.input).buffer(INPUT_FRAMES);
            }
            match self.inner.fill_chunk(&mut self.input).map_err(Into::into)? {
                Some(n) => {
                    let held = self.input.samples_per_channel().get();
                    check_frames(n, held)?;
                    let part = if n < held || self.resampler.is_none() {
                        Some(truncate_chunk(&self.input, n)?)
                    } else {
                        None
                    };
                    self.ready = match &mut self.resampler {
                        Some(resampler) => {
                            resampler.process_chunk(part.as_ref().unwrap_or(&self.input))?
                        }
                        None => part,
                    };
                }
                None => {
                    self.ended = true;
                    if let Some(resampler) = &mut self.resampler {
                        self.ready = resampler.finish()?;
                    }
                }
            }
        }
        Ok(self.ready.is_some())
    }
}

impl<S: AudioStream> AudioStream for ResampledStream<S>
where
    S::Sample: 'static,
{
    type Sample = S::Sample;
    type Error = StreamingError;

    fn stop_handle(&self) -> Option<StopHandle> {
        self.inner.stop_handle()
    }

    fn format(&self) -> AudioFormat {
        AudioFormat {
            sample_rate: self.output_rate,
            channels: self.input.num_channels(),
        }
    }

    fn fill_chunk(
        &mut self,
        buffer: &mut AudioSamples<'static, S::Sample>,
    ) -> StreamingResult<Option<usize>> {
        let channels = self.input.num_channels();
        let rate = self.output_rate;
        if buffer.num_channels() != channels || buffer.sample_rate() != rate {
            return Err(StreamingError::FormatMismatch(format!(
                "buffer is {} Hz with {} channels, source is {rate} Hz with {channels}",
                buffer.sample_rate(),
                buffer.num_channels(),
            )));
        }

        let wanted = buffer.samples_per_channel().get();
        let mut done = 0;
        while done < wanted {
            let left = self
                .ready
                .as_ref()
                .map_or(0, |r| r.samples_per_channel().get() - self.used);
            if left == 0 {
                if !self.refill()? {
                    break;
                }
                continue;
            }
            let n = left.min(wanted - done);
            if let Some(ready) = &self.ready {
                copy_frames(ready, self.used, buffer, done, n)?;
            }
            self.used += n;
            done += n;
        }

        if done == 0 {
            return Ok(None);
        }
        if done < wanted {
            *buffer = truncate_chunk(buffer, done)?;
        }
        Ok(Some(done))
    }
}

/// Copy `n` frames of `from`, starting at `start`, to frame `at` of `to`.
fn copy_frames<T: StandardSample + 'static>(
    from: &AudioSamples<'static, T>,
    start: usize,
    to: &mut AudioSamples<'static, T>,
    at: usize,
    n: usize,
) -> StreamingResult<()> {
    let (stride_in, stride_out) = (
        from.samples_per_channel().get(),
        to.samples_per_channel().get(),
    );
    let gap = || StreamingError::Parameter("buffer not contiguous".into());
    let src = match from.as_mono() {
        Some(mono) => mono.as_slice(),
        None => from.as_multi_channel().and_then(|m| m.as_slice()),
    }
    .ok_or_else(gap)?;
    let dst = if to.as_mono().is_some() {
        to.as_mono_mut().map(|m| m.as_slice_mut())
    } else {
        to.as_multi_channel_mut().and_then(|m| m.as_slice_mut())
    }
    .ok_or_else(gap)?;
    for (src, dst) in src
        .chunks_exact(stride_in)
        .zip(dst.chunks_exact_mut(stride_out))
    {
        dst[at..at + n].copy_from_slice(&src[start..start + n]);
    }
    Ok(())
}
