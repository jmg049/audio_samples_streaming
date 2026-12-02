use std::num::{NonZeroU16, NonZeroU32};
use std::sync::{Arc, Mutex};
use std::time::Duration;

use audio_samples::AudioSamples;
use rodio::Source;

use crate::error::StreamingError;
use crate::pipeline::check_frames;
use crate::traits::AudioStream;

/// The error that ended a [`RodioSource`], readable after rodio owns the source.
#[derive(Debug, Clone, Default)]
pub struct RodioErrors(Arc<Mutex<Option<StreamingError>>>);

impl RodioErrors {
    /// Take the error, if the source ended because of one.
    pub fn take(&self) -> Option<StreamingError> {
        self.0.lock().unwrap_or_else(|e| e.into_inner()).take()
    }

    fn set(&self, error: StreamingError) {
        *self.0.lock().unwrap_or_else(|e| e.into_inner()) = Some(error);
    }
}

/// Adapts any [`AudioStream<Sample = f32>`] into a [`rodio::Source`].
///
/// Internally buffers one chunk at a time (interleaved) and feeds rodio's mixer
/// sample-by-sample. The chunk size is determined by the pre-allocated `buffer`
/// passed at construction — use a size appropriate for your latency requirements
/// (e.g. 1024–4096 frames).
///
/// rodio has no way to report an error, so one ends the sound. Keep the value of
/// [`errors`](Self::errors) to tell an error from the end of the audio.
pub struct RodioSource<S: AudioStream<Sample = f32>> {
    stream: S,
    buffer: AudioSamples<'static, f32>,
    channels: NonZeroU32,
    sample_rate: NonZeroU32,
    interleaved: Vec<f32>,
    pos: usize,
    exhausted: bool,
    errors: RodioErrors,
}

impl<S: AudioStream<Sample = f32>> RodioSource<S> {
    /// Create a rodio source that reads `frames` frames at a time.
    pub fn with_chunk(stream: S, frames: std::num::NonZeroUsize) -> Self {
        let buffer = stream.buffer(frames);
        Self::new(stream, buffer)
    }

    /// Create a rodio source from any `AudioStream<Sample = f32>`.
    ///
    /// `buffer` is a pre-allocated `AudioSamples` that determines the chunk size
    /// and audio format (sample rate, channel count).
    pub fn new(stream: S, buffer: AudioSamples<'static, f32>) -> Self {
        Self {
            channels: buffer.num_channels(),
            sample_rate: buffer.sample_rate(),
            stream,
            buffer,
            interleaved: Vec::new(),
            pos: 0,
            exhausted: false,
            errors: RodioErrors::default(),
        }
    }

    /// Where to find the error if the source ends because of one.
    pub fn errors(&self) -> RodioErrors {
        self.errors.clone()
    }

    /// Read the next chunk. Returns whether there was one.
    fn refill(&mut self) -> Result<bool, StreamingError> {
        if self.channels.get() > u32::from(u16::MAX) {
            return Err(StreamingError::Unsupported(format!(
                "rodio cannot play {} channels",
                self.channels
            )));
        }
        let Some(frames) = self
            .stream
            .fill_chunk(&mut self.buffer)
            .map_err(Into::into)?
        else {
            return Ok(false);
        };
        check_frames(frames, self.buffer.samples_per_channel().get())?;
        if self.buffer.num_channels() != self.channels
            || self.buffer.sample_rate() != self.sample_rate
        {
            return Err(StreamingError::FormatMismatch(
                "the source changed format part-way".into(),
            ));
        }

        self.interleaved.clear();
        if let Some(mono) = self.buffer.as_mono() {
            self.interleaved.extend(mono.iter().take(frames));
        } else if let Some(multi) = self.buffer.as_multi_channel() {
            let channels = self.channels.get() as usize;
            self.interleaved.resize(frames * channels, 0.0);
            // The frame and channel counts were checked against the buffer above.
            for ch in 0..channels {
                for frame in 0..frames {
                    self.interleaved[frame * channels + ch] = multi[[ch, frame]];
                }
            }
        }
        self.pos = 0;
        Ok(true)
    }
}

impl<S: AudioStream<Sample = f32>> Iterator for RodioSource<S> {
    type Item = f32;

    fn next(&mut self) -> Option<f32> {
        if self.exhausted {
            return None;
        }
        if self.pos >= self.interleaved.len() {
            match self.refill() {
                Ok(true) => {}
                Ok(false) => self.exhausted = true,
                Err(e) => {
                    self.errors.set(e);
                    self.exhausted = true;
                }
            }
            if self.exhausted {
                return None;
            }
        }
        let sample = self.interleaved.get(self.pos).copied();
        self.pos += 1;
        sample
    }
}

impl<S: AudioStream<Sample = f32>> Source for RodioSource<S> {
    /// `None`: the format never changes.
    fn current_span_len(&self) -> Option<usize> {
        None
    }

    fn channels(&self) -> NonZeroU16 {
        NonZeroU16::try_from(self.channels).unwrap_or(NonZeroU16::MAX)
    }

    fn sample_rate(&self) -> NonZeroU32 {
        self.sample_rate
    }

    fn total_duration(&self) -> Option<Duration> {
        None
    }
}
