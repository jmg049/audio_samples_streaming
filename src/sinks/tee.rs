use audio_samples::AudioSamples;
use audio_samples::traits::StandardSample;

use crate::error::{StreamingError, StreamingResult};
use crate::stop::StopHandle;
use crate::traits::AudioSink;

/// An [`AudioSink`] that writes every chunk to two sinks. For more, chain
/// [`and`](Self::and): `Tee::new(a, b).and(c)`.
///
/// Chunks go to the first sink, then the second. The first error stops the write. `flush`
/// and `finalize` reach every sink even after one fails, and return the first error.
///
/// ```no_run
/// # #[cfg(all(feature = "wav", feature = "flac"))]
/// # fn main() -> audio_samples_streaming::StreamingResult<()> {
/// use audio_samples_streaming::{AudioStream, FileSink, Tee, open};
///
/// let source = open("song.wav")?;
/// let format = source.format();
/// source.write_to(Tee::new(
///     FileSink::<f32>::create("copy.flac", format)?,
///     FileSink::<f32>::create("copy.wav", format)?,
/// ))?;
/// # Ok(())
/// # }
/// # #[cfg(not(all(feature = "wav", feature = "flac")))]
/// # fn main() {}
/// ```
pub struct Tee<A, B> {
    first: A,
    second: B,
}

impl<A, B> Tee<A, B>
where
    A: AudioSink,
    B: AudioSink<Sample = A::Sample>,
{
    /// Write to `first` and `second`.
    pub fn new(first: A, second: B) -> Self {
        Self { first, second }
    }

    /// Write to `third` as well.
    pub fn and<C: AudioSink<Sample = A::Sample>>(self, third: C) -> Tee<Self, C> {
        Tee::new(self, third)
    }

    /// The two sinks, not finalized.
    pub fn into_inner(self) -> (A, B) {
        (self.first, self.second)
    }
}

impl<A, B> AudioSink for Tee<A, B>
where
    A: AudioSink,
    B: AudioSink<Sample = A::Sample>,
    A::Sample: StandardSample + 'static,
{
    type Sample = A::Sample;
    type Error = StreamingError;

    fn write_chunk(&mut self, chunk: &AudioSamples<'static, Self::Sample>) -> StreamingResult<()> {
        self.first.write_chunk(chunk).map_err(Into::into)?;
        self.second.write_chunk(chunk).map_err(Into::into)
    }

    /// A handle that stops every sink that has one, or `None` if neither has one.
    fn stop_handle(&self) -> Option<StopHandle> {
        match (self.first.stop_handle(), self.second.stop_handle()) {
            (Some(first), Some(second)) => Some(StopHandle::all([first, second])),
            (Some(handle), None) | (None, Some(handle)) => Some(handle),
            (None, None) => None,
        }
    }

    fn flush(&mut self) -> StreamingResult<()> {
        let first = self.first.flush().map_err(Into::into);
        let second = self.second.flush().map_err(Into::into);
        first.and(second)
    }

    fn finalize(self) -> StreamingResult<()> {
        let first = self.first.finalize().map_err(Into::into);
        let second = self.second.finalize().map_err(Into::into);
        first.and(second)
    }
}
