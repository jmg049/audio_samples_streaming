use audio_samples::AudioSamples;
use audio_samples::traits::StandardSample;

use crate::error::{StreamingError, StreamingResult};
use crate::format::AudioFormat;
use crate::traits::AudioStream;

/// An [`AudioStream`] that reads audio already in memory.
///
/// Useful for tests, and for passing audio you already have to anything that takes a source.
///
/// ```
/// use audio_samples::{nzu, sample_rate, sine_wave};
/// use audio_samples_streaming::{AudioStream, MemoryStream};
/// use std::time::Duration;
///
/// let tone = sine_wave::<f32>(440.0, Duration::from_millis(100), sample_rate!(16_000), 0.5)?;
/// let frames = MemoryStream::new(tone).for_each_chunk(nzu!(256), |_chunk| Ok(()))?;
/// assert_eq!(frames, 1_600);
/// # Ok::<(), audio_samples_streaming::StreamingError>(())
/// ```
pub struct MemoryStream<T: StandardSample> {
    audio: AudioSamples<'static, T>,
    position: usize,
}

impl<T: StandardSample + 'static> MemoryStream<T> {
    /// A source that reads `audio` from the start.
    ///
    /// Audio whose samples are not in one block of memory, such as a view with a step, is
    /// copied once here so that reading needs no copies beyond the one into each chunk.
    pub fn new(audio: AudioSamples<'static, T>) -> Self {
        let audio = if audio.as_slice().is_some() {
            audio
        } else {
            let (channels, rate) = (audio.num_channels(), audio.sample_rate());
            // Cannot fail: the sample count is a whole number of frames.
            AudioSamples::from_interleaved_vec(audio.to_interleaved_vec(), channels, rate)
                .unwrap_or(audio)
        };
        Self { audio, position: 0 }
    }

    /// Total frames.
    pub fn total_frames(&self) -> usize {
        self.audio.samples_per_channel().get()
    }

    /// Frames left from the current position.
    pub fn remaining_frames(&self) -> usize {
        self.total_frames() - self.position
    }

    /// Move to a frame, counted from 0. The end is allowed.
    ///
    /// # Errors
    /// `frame` is past the end.
    pub fn seek_to_frame(&mut self, frame: usize) -> StreamingResult<()> {
        if frame > self.total_frames() {
            return Err(StreamingError::Parameter(format!(
                "frame {frame} is past the end, {}",
                self.total_frames()
            )));
        }
        self.position = frame;
        Ok(())
    }

    /// Move to the start.
    pub fn reset(&mut self) {
        self.position = 0;
    }

    /// The audio.
    pub fn into_inner(self) -> AudioSamples<'static, T> {
        self.audio
    }
}

impl<T: StandardSample + 'static> AudioStream for MemoryStream<T> {
    type Sample = T;
    type Error = StreamingError;

    fn format(&self) -> AudioFormat {
        AudioFormat::of(&self.audio)
    }

    fn fill_chunk(
        &mut self,
        buffer: &mut AudioSamples<'static, T>,
    ) -> StreamingResult<Option<usize>> {
        if AudioFormat::of(buffer) != self.format() {
            return Err(StreamingError::FormatMismatch(format!(
                "the source is {}, the buffer is {}",
                self.format(),
                AudioFormat::of(buffer)
            )));
        }
        let held = buffer.samples_per_channel().get();
        let n = held.min(self.remaining_frames());
        if n == 0 {
            return Ok(None);
        }
        let total = self.total_frames();
        let (from, to) = match (self.audio.as_slice(), buffer.as_slice_mut()) {
            (Some(from), Some(to)) => (from, to),
            _ => return Err(StreamingError::Parameter("buffer not contiguous".into())),
        };
        // Both hold one channel after another.
        for (from, to) in from.chunks_exact(total).zip(to.chunks_exact_mut(held)) {
            to[..n].copy_from_slice(&from[self.position..self.position + n]);
        }
        self.position += n;
        Ok(Some(n))
    }
}
