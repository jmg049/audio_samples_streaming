//! IIR filters that keep their state from one chunk to the next.
//!
//! A filter's output depends on the audio before it. Filtering each chunk on its own starts
//! from silence every time, which clicks at every chunk boundary. A [`ChunkFilter`] remembers
//! where each channel left off, so filtering a stream chunk by chunk gives the same result as
//! filtering the whole signal at once.
//!
//! The filter design and the maths come from `audio_samples`
//! ([`IirFilterDesign`](audio_samples::operations::types::IirFilterDesign),
//! [`MultiChannelSosFilter`](audio_samples::MultiChannelSosFilter)). Samples are filtered in `f64`; integer samples are
//! converted to full scale and back, and clamped.
//!
//! ```
//! use audio_samples::nzu;
//! use audio_samples::operations::types::IirFilterDesign;
//! use audio_samples_streaming::{AudioFormat, AudioStream, ChunkFilter};
//!
//! let format = AudioFormat::new(44_100, 2)?;
//! let design = IirFilterDesign::butterworth_lowpass(nzu!(4), 1_000.0);
//!
//! // On its own, for example inside `process` or a loop of your own.
//! let mut filter = ChunkFilter::new(&design, format)?;
//! let mut chunk = format.buffer::<f32>(nzu!(256));
//! filter.apply(&mut chunk)?;
//! # Ok::<(), audio_samples_streaming::StreamingError>(())
//! ```

use audio_samples::operations::types::IirFilterDesign;
use audio_samples::traits::StandardSample;
use audio_samples::{AudioSamples, MultiChannelSosFilter, SosFilter};

use crate::adapters::fill_exact;
use crate::error::{StreamingError, StreamingResult};
use crate::format::AudioFormat;
use crate::stop::StopHandle;
use crate::traits::AudioStream;

/// An IIR filter for a stream of chunks, with its own state for each channel.
///
/// Make one with [`new`](Self::new) from a design, or with [`from_sos`](Self::from_sos) from
/// a [`SosFilter`]. Call [`apply`](Self::apply) on each chunk in order.
#[derive(Debug, Clone)]
pub struct ChunkFilter {
    filter: MultiChannelSosFilter,
    format: AudioFormat,
}

impl ChunkFilter {
    /// A filter for audio in `format`, designed for its sample rate.
    ///
    /// # Errors
    /// The design is not valid at this sample rate, for example a cutoff at or above half of it.
    pub fn new(design: &IirFilterDesign, format: AudioFormat) -> StreamingResult<Self> {
        let filter = MultiChannelSosFilter::from_design(
            design,
            f64::from(format.sample_rate.get()),
            format.channels,
        )?;
        Ok(Self { filter, format })
    }

    /// A filter for audio in `format` that runs the coefficients of `filter` on every channel.
    /// `filter` should have been designed for `format`'s sample rate. Every channel starts from
    /// silence; the state of `filter` is not used.
    ///
    /// # Errors
    /// A section of `filter` is not a biquad, or its coefficients are not valid (see
    /// [`MultiChannelSosFilter::from_sos_filter`]).
    pub fn from_sos(filter: &SosFilter, format: AudioFormat) -> StreamingResult<Self> {
        let filter = MultiChannelSosFilter::from_sos_filter(filter, format.channels)?;
        Ok(Self { filter, format })
    }

    /// The format of the audio this filter takes.
    pub fn format(&self) -> AudioFormat {
        self.format
    }

    /// Forget the audio seen so far, as if the next chunk were the start.
    pub fn reset(&mut self) {
        self.filter.reset();
    }

    /// Filter `chunk` in place, carrying on from the previous chunk.
    ///
    /// # Errors
    /// `chunk` has another sample rate or channel count than the filter
    /// ([`StreamingError::FormatMismatch`]).
    pub fn apply<T: StandardSample>(
        &mut self,
        chunk: &mut AudioSamples<'_, T>,
    ) -> StreamingResult<()> {
        if AudioFormat::of(chunk) != self.format {
            return Err(StreamingError::FormatMismatch(format!(
                "the filter is for {}, the chunk is {}",
                self.format,
                AudioFormat::of(chunk)
            )));
        }
        self.filter.process_in_place(chunk)?;
        Ok(())
    }
}

/// A source whose audio goes through a [`ChunkFilter`]. Made by [`AudioStream::filter`].
pub struct Filtered<S> {
    inner: S,
    filter: ChunkFilter,
}

impl<S: AudioStream> Filtered<S> {
    /// Filter `inner` with `filter`.
    ///
    /// # Errors
    /// `filter` is for another format than `inner`'s ([`StreamingError::FormatMismatch`]).
    pub fn new(inner: S, filter: ChunkFilter) -> StreamingResult<Self> {
        if filter.format() != inner.format() {
            return Err(StreamingError::FormatMismatch(format!(
                "the filter is for {}, the source is {}",
                filter.format(),
                inner.format()
            )));
        }
        Ok(Self { inner, filter })
    }

    /// The filter, for example to [`reset`](ChunkFilter::reset) it after a seek.
    pub fn filter_mut(&mut self) -> &mut ChunkFilter {
        &mut self.filter
    }

    /// The source.
    pub fn into_inner(self) -> S {
        self.inner
    }
}

impl<S: AudioStream> AudioStream for Filtered<S>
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
        let n = fill_exact(&mut self.inner, buffer)?;
        if n.is_some() {
            self.filter.apply(buffer)?;
        }
        Ok(n)
    }
}
