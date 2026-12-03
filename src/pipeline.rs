use std::num::NonZeroUsize;
use std::time::{Duration, Instant};

use audio_samples::AudioSamples;
use audio_samples::traits::StandardSample;

use crate::error::{StreamingError, StreamingResult};
use crate::format::AudioFormat;
use crate::stop::StopHandle;
use crate::traits::{AudioSink, AudioStream};

/// Drive `source` into `sink` chunk by chunk using a pre-allocated `buffer`.
///
/// The buffer must be allocated with the correct sample rate, channel count, and chunk size
/// before calling — typically via [`AudioSamples::zeros_multi_channel`]. Returns the total
/// number of frames processed.
///
/// When the source fills only part of the buffer (the final chunk of a file, or a device
/// capture period), only those frames are written to the sink — a partial chunk is copied
/// into a right-sized buffer first, so the sink never receives stale padding frames.
///
/// Calls [`flush`](crate::traits::AudioSink::flush) on the sink after the source is exhausted,
/// but does **not** call [`finalize`](crate::traits::AudioSink::finalize) — use
/// [`run_finalized`] when the sink's lifetime ends with the pipeline, or finalize manually
/// after `run` returns.
///
/// [`AudioSamples::zeros_multi_channel`]: audio_samples::AudioSamples::zeros_multi_channel
pub fn run<S, K>(
    source: &mut S,
    sink: &mut K,
    buffer: &mut AudioSamples<'static, S::Sample>,
) -> StreamingResult<usize>
where
    S: AudioStream,
    K: AudioSink<Sample = S::Sample>,
    S::Error: Into<crate::error::StreamingError>,
    K::Error: Into<crate::error::StreamingError>,
{
    let mut total_frames = 0;
    let frames = buffer.samples_per_channel();

    loop {
        // A source may shorten the buffer, which would shorten every later chunk.
        restore_chunk(buffer, frames);
        match source.fill_chunk(buffer).map_err(Into::into)? {
            None => break,
            Some(n) => {
                check_frames(n, buffer.samples_per_channel().get())?;
                total_frames += n;
                // File sources shrink the buffer itself on a partial (final) read, so
                // the dimensions are re-checked after every fill. When a source reports
                // fewer frames than the buffer holds (e.g. device capture), the frames
                // beyond `n` are stale data and must not reach the sink.
                if n == buffer.samples_per_channel().get() {
                    sink.write_chunk(buffer).map_err(Into::into)?;
                } else {
                    shorten_chunk(buffer, n)?;
                    sink.write_chunk(buffer).map_err(Into::into)?;
                }
            }
        }
    }

    sink.flush().map_err(Into::into)?;

    Ok(total_frames)
}

/// Drive `source` into `sink` like [`run`], then consume and finalize the sink.
///
/// This is the complete-pipeline variant: sinks whose on-disk representation is only
/// valid after finalization (WAV header byte counts, FLAC STREAMINFO) are guaranteed to
/// be finalized before this returns. Returns the total number of frames processed.
pub fn run_finalized<S, K>(
    source: &mut S,
    mut sink: K,
    buffer: &mut AudioSamples<'static, S::Sample>,
) -> StreamingResult<usize>
where
    S: AudioStream,
    K: AudioSink<Sample = S::Sample>,
    S::Error: Into<crate::error::StreamingError>,
    K::Error: Into<crate::error::StreamingError>,
{
    let total_frames = run(source, &mut sink, buffer)?;
    sink.finalize().map_err(Into::into)?;
    Ok(total_frames)
}

/// Why a [`Run`] ended.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
#[non_exhaustive]
pub enum RunEnd {
    /// The source had no more audio.
    Finished,
    /// The stop handle was stopped.
    Stopped,
    /// The time limit passed.
    TimedOut,
}

/// What a [`Run`] did.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct RunSummary {
    /// Frames written to the sink.
    pub frames: usize,
    /// Why the run ended.
    pub end: RunEnd,
}

/// [`run`] with a time limit, a stop handle and progress reports.
///
/// Set the options you want, then call [`run`](Self::run) or
/// [`run_finalized`](Self::run_finalized). A stop or a time limit is not an error: the run
/// ends as if the source had ended, flushes the sink, and says why in its [`RunSummary`].
///
/// The stop handle and the time limit are checked between chunks. A source or sink that is
/// waiting, such as a device, notices a stop at once only if it is its own handle: pass
/// `source.stop_handle()` (or the sink's) to [`stop`](Self::stop). The `Stopped` error it
/// then returns ends the run like any other stop.
///
/// ```
/// use std::time::Duration;
/// use audio_samples::nzu;
/// use audio_samples_streaming::pipeline::{Run, RunEnd};
/// use audio_samples_streaming::{AudioFormat, AudioSink, AudioStream, Generator, StopHandle};
/// # struct Discard;
/// # impl AudioSink for Discard {
/// #     type Sample = f32;
/// #     type Error = audio_samples_streaming::StreamingError;
/// #     fn write_chunk(&mut self, _: &audio_samples::AudioSamples<'static, f32>) -> Result<(), Self::Error> { Ok(()) }
/// #     fn flush(&mut self) -> Result<(), Self::Error> { Ok(()) }
/// #     fn finalize(self) -> Result<(), Self::Error> { Ok(()) }
/// # }
///
/// // A tone with no end, cut off after 50 ms of wall-clock time or a stop, whichever is first.
/// let mut source = Generator::<f32, _>::sine(AudioFormat::new(48_000, 1)?, 440.0, 0.5);
/// let mut buffer = source.buffer(nzu!(480));
/// let stop = StopHandle::new(); // Call `stop.stop()` from another thread to end the run.
/// let mut chunks = 0;
/// let summary = Run::new()
///     .stop(stop.clone())
///     .timeout(Duration::from_millis(50))
///     .progress(|_frames| chunks += 1)
///     .run(&mut source, &mut Discard, &mut buffer)?;
/// assert_eq!(summary.end, RunEnd::TimedOut);
/// assert_eq!(summary.frames, chunks * 480);
/// # Ok::<(), audio_samples_streaming::StreamingError>(())
/// ```
#[must_use]
pub struct Run<P = fn(usize)> {
    stop: Option<StopHandle>,
    timeout: Option<Duration>,
    progress: P,
}

impl Run {
    /// A run with no time limit, no stop handle and no progress reports.
    pub fn new() -> Self {
        Self {
            stop: None,
            timeout: None,
            progress: |_| {},
        }
    }
}

impl Default for Run {
    fn default() -> Self {
        Self::new()
    }
}

impl<P: FnMut(usize)> Run<P> {
    /// End the run when `handle` is stopped.
    pub fn stop(mut self, handle: StopHandle) -> Self {
        self.stop = Some(handle);
        self
    }

    /// End the run once `limit` has passed since it started. This is time on the clock, not
    /// audio time: to keep a length of audio, use [`AudioStream::take`].
    pub fn timeout(mut self, limit: Duration) -> Self {
        self.timeout = Some(limit);
        self
    }

    /// Call `report` after each chunk is written, with the number of frames written so far.
    pub fn progress<Q: FnMut(usize)>(self, report: Q) -> Run<Q> {
        Run {
            stop: self.stop,
            timeout: self.timeout,
            progress: report,
        }
    }

    /// Move `source` into `sink` as [`run`] does, with these options. The sink is flushed but
    /// not finalized.
    ///
    /// # Errors
    /// Reading, writing or flushing fails, or the source reports a frame count its buffer
    /// cannot hold.
    pub fn run<S, K>(
        mut self,
        source: &mut S,
        sink: &mut K,
        buffer: &mut AudioSamples<'static, S::Sample>,
    ) -> StreamingResult<RunSummary>
    where
        S: AudioStream,
        K: AudioSink<Sample = S::Sample>,
    {
        let deadline = self.timeout.map(|limit| Instant::now() + limit);
        let frames = buffer.samples_per_channel();
        let mut total = 0;
        let end = loop {
            if self.stop.as_ref().is_some_and(StopHandle::is_stopped) {
                break RunEnd::Stopped;
            }
            if deadline.is_some_and(|deadline| Instant::now() >= deadline) {
                break RunEnd::TimedOut;
            }
            restore_chunk(buffer, frames);
            let n = match self.stopped(source.fill_chunk(buffer).map_err(Into::into))? {
                Some(Some(n)) => n,
                Some(None) => break RunEnd::Finished,
                None => break RunEnd::Stopped,
            };
            check_frames(n, buffer.samples_per_channel().get())?;
            let written = if n == buffer.samples_per_channel().get() {
                sink.write_chunk(buffer).map_err(Into::into)
            } else {
                shorten_chunk(buffer, n)?;
                sink.write_chunk(buffer).map_err(Into::into)
            };
            if self.stopped(written)?.is_none() {
                break RunEnd::Stopped;
            }
            total += n;
            (self.progress)(total);
        };
        // A sink stopped through its own handle may refuse to flush.
        self.stopped(sink.flush().map_err(Into::into))?;
        Ok(RunSummary { frames: total, end })
    }

    /// As [`run`](Self::run), then finalize `sink`, also when the run was stopped or timed
    /// out.
    ///
    /// # Errors
    /// As [`run`](Self::run), or finalizing fails.
    pub fn run_finalized<S, K>(
        self,
        source: &mut S,
        mut sink: K,
        buffer: &mut AudioSamples<'static, S::Sample>,
    ) -> StreamingResult<RunSummary>
    where
        S: AudioStream,
        K: AudioSink<Sample = S::Sample>,
    {
        let summary = self.run(source, &mut sink, buffer)?;
        sink.finalize().map_err(Into::into)?;
        Ok(summary)
    }

    /// `Ok(None)` for a [`StreamingError::Stopped`] that this run's stop handle caused.
    fn stopped<T>(&self, result: StreamingResult<T>) -> StreamingResult<Option<T>> {
        match result {
            Ok(value) => Ok(Some(value)),
            Err(StreamingError::Stopped)
                if self.stop.as_ref().is_some_and(StopHandle::is_stopped) =>
            {
                Ok(None)
            }
            Err(error) => Err(error),
        }
    }
}

/// A source must report between one frame and as many as the buffer holds.
pub(crate) fn check_frames(n: usize, capacity: usize) -> StreamingResult<()> {
    if n == 0 || n > capacity {
        return Err(StreamingError::Parameter(format!(
            "source reported {n} frames for a buffer of {capacity}"
        )));
    }
    Ok(())
}

/// Shorten `buffer` to its first `n` frames, keeping its allocation.
pub(crate) fn shorten_chunk<T: StandardSample + 'static>(
    buffer: &mut AudioSamples<'static, T>,
    n: usize,
) -> StreamingResult<()> {
    let n = NonZeroUsize::new(n)
        .ok_or_else(|| StreamingError::Parameter("cannot truncate to zero frames".into()))?;
    Ok(buffer.truncate_frames(n)?)
}

/// Give `buffer` `frames` frames again after a source shortened it. The allocation is
/// kept when the buffer owns its samples; otherwise a new buffer replaces it.
pub(crate) fn restore_chunk<T: StandardSample + 'static>(
    buffer: &mut AudioSamples<'static, T>,
    frames: NonZeroUsize,
) {
    if buffer.samples_per_channel() != frames && buffer.resize_frames(frames, T::default()).is_err()
    {
        *buffer = AudioFormat::of(buffer).buffer(frames);
    }
}

/// Copy the first `n` frames of `buffer` into a right-sized `AudioSamples`.
///
/// Allocates — but only runs for partial chunks, which occur at most once per file
/// (and per capture period for device sources).
#[cfg(feature = "resampling")]
pub(crate) fn truncate_chunk<T: StandardSample + 'static>(
    buffer: &AudioSamples<'static, T>,
    n: usize,
) -> StreamingResult<AudioSamples<'static, T>> {
    let n_nz = NonZeroUsize::new(n)
        .ok_or_else(|| StreamingError::Parameter("cannot truncate to zero frames".into()))?;
    let channels = buffer.num_channels();
    let buf_frames = buffer.samples_per_channel().get();
    let sample_rate = buffer.sample_rate();

    if let Some(src) = buffer.as_mono() {
        let src_slice = src
            .as_slice()
            .ok_or_else(|| StreamingError::Parameter("buffer not contiguous".into()))?;
        let mut out = AudioSamples::<T>::zeros_mono(n_nz, sample_rate);
        out.as_mono_mut()
            .ok_or_else(|| StreamingError::Parameter("expected mono buffer".into()))?
            .as_slice_mut()
            .ok_or_else(|| StreamingError::Parameter("buffer not contiguous".into()))?
            .copy_from_slice(&src_slice[..n]);
        Ok(out)
    } else {
        let src = buffer
            .as_multi_channel()
            .ok_or_else(|| StreamingError::Parameter("expected multi-channel buffer".into()))?;
        let src_flat = src
            .as_slice()
            .ok_or_else(|| StreamingError::Parameter("buffer not contiguous".into()))?;
        let mut out = AudioSamples::<T>::zeros_multi_channel(channels, n_nz, sample_rate);
        {
            let dst = out
                .as_multi_channel_mut()
                .ok_or_else(|| StreamingError::Parameter("expected multi-channel buffer".into()))?;
            let dst_flat = dst
                .as_slice_mut()
                .ok_or_else(|| StreamingError::Parameter("buffer not contiguous".into()))?;
            for ch in 0..channels.get() as usize {
                dst_flat[ch * n..(ch + 1) * n]
                    .copy_from_slice(&src_flat[ch * buf_frames..ch * buf_frames + n]);
            }
        }
        Ok(out)
    }
}
