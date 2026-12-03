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

/// Call `function` with windows of `frames` frames that start `hop` frames apart. See
/// [`AudioStream::for_each_window`].
pub(crate) fn for_each_window<S, F>(
    source: &mut S,
    frames: NonZeroUsize,
    hop: NonZeroUsize,
    mut function: F,
) -> StreamingResult<usize>
where
    S: AudioStream,
    S::Sample: 'static,
    F: FnMut(&AudioSamples<'static, S::Sample>) -> StreamingResult<()>,
{
    if hop > frames {
        return Err(StreamingError::Parameter(format!(
            "a hop of {hop} frames is longer than the window, {frames}"
        )));
    }
    let format = source.format();
    let mut window = format.buffer::<S::Sample>(frames);
    let mut read = format.buffer::<S::Sample>(hop);
    let (size, hop) = (frames.get(), hop.get());
    let silence = window
        .as_slice()
        .and_then(|s| s.first().copied())
        .ok_or_else(|| StreamingError::Parameter("buffer not contiguous".into()))?;
    // Frames of the window that hold audio, and whether the source has ended.
    let (mut held, mut ended, mut windows) = (0, false, 0);
    loop {
        let before = held;
        while held < size && !ended {
            // A source may shorten the buffer; ask for no more than the window needs.
            // `held < size`, so `want` is at least 1.
            let want = NonZeroUsize::new((size - held).min(hop)).unwrap_or(NonZeroUsize::MIN);
            if read.samples_per_channel() != want {
                read = format.buffer(want);
            }
            match source.fill_chunk(&mut read).map_err(Into::into)? {
                None => ended = true,
                Some(n) => {
                    let capacity = read.samples_per_channel().get();
                    check_frames(n, capacity)?;
                    copy_frames(&read, capacity, &mut window, size, held, n)?;
                    held += n;
                }
            }
        }
        // Stop when the window holds no audio an earlier window did not.
        if held == before {
            return Ok(windows);
        }
        let samples = window
            .as_slice_mut()
            .ok_or_else(|| StreamingError::Parameter("buffer not contiguous".into()))?;
        for channel in samples.chunks_exact_mut(size) {
            channel[held..].fill(silence);
        }
        function(&window)?;
        windows += 1;
        if ended {
            return Ok(windows);
        }
        let samples = window
            .as_slice_mut()
            .ok_or_else(|| StreamingError::Parameter("buffer not contiguous".into()))?;
        for channel in samples.chunks_exact_mut(size) {
            channel.copy_within(hop.., 0);
        }
        held = size - hop;
    }
}

/// Copy `n` frames from the start of `from` (each channel `from_len` long) to `to` (each
/// channel `to_len` long) at frame `at`.
fn copy_frames<T: audio_samples::traits::StandardSample + 'static>(
    from: &AudioSamples<'static, T>,
    from_len: usize,
    to: &mut AudioSamples<'static, T>,
    to_len: usize,
    at: usize,
    n: usize,
) -> StreamingResult<()> {
    let (Some(from), Some(to)) = (from.as_slice(), to.as_slice_mut()) else {
        return Err(StreamingError::Parameter("buffer not contiguous".into()));
    };
    for (from, to) in from.chunks_exact(from_len).zip(to.chunks_exact_mut(to_len)) {
        to[at..at + n].copy_from_slice(&from[..n]);
    }
    Ok(())
}
