//! Sources made from other sources.

use std::num::NonZeroUsize;
use std::time::Duration;

use audio_samples::AudioSamples;

use crate::error::{StreamingError, StreamingResult};
use crate::format::AudioFormat;
use crate::pipeline::{check_frames, truncate_chunk};
use crate::stop::StopHandle;
use crate::traits::AudioStream;

/// A source whose chunks are changed by a function. Made by [`AudioStream::process`].
pub struct Process<S, F> {
    inner: S,
    function: F,
}

impl<S, F> Process<S, F> {
    pub(crate) fn new(inner: S, function: F) -> Self {
        Self { inner, function }
    }
}

impl<S, F> AudioStream for Process<S, F>
where
    S: AudioStream,
    S::Sample: 'static,
    F: FnMut(&mut AudioSamples<'static, S::Sample>) -> StreamingResult<()>,
{
    type Sample = S::Sample;
    type Error = StreamingError;

    fn stop_handle(&self) -> Option<StopHandle> {
        self.inner.stop_handle()
    }

    fn format(&self) -> AudioFormat {
        self.inner.format()
    }

    fn fill_chunk(
        &mut self,
        buffer: &mut AudioSamples<'static, S::Sample>,
    ) -> StreamingResult<Option<usize>> {
        let Some(n) = fill_exact(&mut self.inner, buffer)? else {
            return Ok(None);
        };
        (self.function)(buffer)?;
        if AudioFormat::of(buffer) != self.inner.format() || buffer.samples_per_channel().get() != n
        {
            return Err(StreamingError::FormatMismatch(
                "processing must keep the sample rate, channel count and length of a chunk".into(),
            ));
        }
        Ok(Some(n))
    }
}

/// The first part of a source. Made by [`AudioStream::take`].
pub struct Take<S> {
    inner: S,
    left: u64,
}

impl<S: AudioStream> Take<S> {
    pub(crate) fn new(inner: S, duration: Duration) -> Self {
        let rate = u128::from(inner.format().sample_rate.get());
        let frames = (duration.as_nanos() * rate + 500_000_000) / 1_000_000_000;
        Self {
            inner,
            left: u64::try_from(frames).unwrap_or(u64::MAX),
        }
    }
}

impl<S: AudioStream> AudioStream for Take<S>
where
    S::Sample: 'static,
{
    type Sample = S::Sample;
    type Error = StreamingError;

    fn stop_handle(&self) -> Option<StopHandle> {
        self.inner.stop_handle()
    }

    fn format(&self) -> AudioFormat {
        self.inner.format()
    }

    fn fill_chunk(
        &mut self,
        buffer: &mut AudioSamples<'static, S::Sample>,
    ) -> StreamingResult<Option<usize>> {
        let left = usize::try_from(self.left).unwrap_or(usize::MAX);
        let Some(left) = NonZeroUsize::new(left) else {
            return Ok(None);
        };
        // A shorter buffer, so that a device does not wait for audio that is not wanted.
        if buffer.samples_per_channel() > left {
            *buffer = AudioFormat::of(buffer).buffer(left);
        }
        let n = fill_exact(&mut self.inner, buffer)?;
        self.left -= n.unwrap_or(0) as u64;
        Ok(n)
    }
}

/// Fill `buffer` and shorten it to the frames read.
pub(crate) fn fill_exact<S: AudioStream>(
    source: &mut S,
    buffer: &mut AudioSamples<'static, S::Sample>,
) -> StreamingResult<Option<usize>>
where
    S::Sample: 'static,
{
    let Some(n) = source.fill_chunk(buffer).map_err(Into::into)? else {
        return Ok(None);
    };
    let held = buffer.samples_per_channel().get();
    check_frames(n, held)?;
    if n < held {
        *buffer = truncate_chunk(buffer, n)?;
    }
    Ok(Some(n))
}
