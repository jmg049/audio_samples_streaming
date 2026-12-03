//! Filtering chunk by chunk gives the same audio as filtering the whole signal.
#![allow(
    clippy::unwrap_used,
    clippy::expect_used,
    clippy::panic,
    clippy::unreachable,
    clippy::todo,
    clippy::unimplemented,
    reason = "tests may unwrap and panic"
)]
#![cfg(feature = "filter")]

use std::num::NonZeroUsize;

use audio_samples::operations::traits::AudioIirFiltering;
use audio_samples::operations::types::IirFilterDesign;
use audio_samples::traits::StandardSample;
use audio_samples::{AudioSamples, nzu};
use audio_samples_streaming::{
    AudioFormat, AudioStream, ChunkFilter, Filtered, StreamingError, StreamingResult,
};

/// Hands out `audio` in chunks of the buffer's length.
struct Memory<T: StandardSample> {
    interleaved: Vec<T>,
    format: AudioFormat,
    at: usize,
}

impl<T: StandardSample + 'static> Memory<T> {
    fn new(audio: &AudioSamples<'static, T>) -> Self {
        Self {
            interleaved: audio.to_interleaved_vec().into_iter().collect(),
            format: AudioFormat::of(audio),
            at: 0,
        }
    }
}

impl<T: StandardSample + 'static> AudioStream for Memory<T> {
    type Sample = T;
    type Error = StreamingError;

    fn format(&self) -> AudioFormat {
        self.format
    }

    fn fill_chunk(
        &mut self,
        buffer: &mut AudioSamples<'static, T>,
    ) -> StreamingResult<Option<usize>> {
        let channels = self.format.channels.get() as usize;
        let left = (self.interleaved.len() - self.at) / channels;
        let n = left.min(buffer.samples_per_channel().get());
        let Some(frames) = NonZeroUsize::new(n) else {
            return Ok(None);
        };
        let part = &self.interleaved[self.at..self.at + n * channels];
        *buffer = AudioSamples::from_interleaved_vec(
            non_empty_slice::NonEmptyVec::new(part.to_vec()).unwrap(),
            self.format.channels,
            self.format.sample_rate,
        )?;
        assert_eq!(buffer.samples_per_channel(), frames);
        self.at += n * channels;
        Ok(Some(n))
    }
}

fn signal<T: StandardSample + 'static>(channels: u32, frames: usize) -> AudioSamples<'static, T> {
    let format = AudioFormat::new(16_000, channels).unwrap();
    let mut interleaved = Vec::with_capacity(frames * channels as usize);
    for i in 0..frames {
        for c in 0..channels {
            let t = i as f64 / 16_000.0;
            let v = 0.4 * (2.0 * std::f64::consts::PI * (300.0 + 2_500.0 * f64::from(c)) * t).sin()
                + 0.3 * (2.0 * std::f64::consts::PI * 5_000.0 * t).sin();
            interleaved.push(audio_samples::ConvertTo::<T>::convert_to(v));
        }
    }
    AudioSamples::from_interleaved_vec(
        non_empty_slice::NonEmptyVec::new(interleaved).unwrap(),
        format.channels,
        format.sample_rate,
    )
    .unwrap()
}

fn design() -> IirFilterDesign {
    IirFilterDesign::butterworth_lowpass(nzu!(4), 1_000.0)
}

fn check<T: StandardSample + 'static>(channels: u32, chunk: usize, tolerance: f64) {
    let input = signal::<T>(channels, 1_000);
    let mut expected = input.clone();
    expected.apply_iir_filter_in_place(&design()).unwrap();

    let mut got = Vec::new();
    Memory::new(&input)
        .filter(&design())
        .unwrap()
        .for_each_chunk(NonZeroUsize::new(chunk).unwrap(), |c| {
            got.extend(c.to_interleaved_vec());
            Ok(())
        })
        .unwrap();

    let expected: Vec<T> = expected.to_interleaved_vec().into_iter().collect();
    assert_eq!(got.len(), expected.len());
    for (g, e) in got.iter().zip(&expected) {
        let (g, e): (f64, f64) = ((*g).cast_into(), (*e).cast_into());
        assert!((g - e).abs() <= tolerance, "{g} against {e}");
    }
}

#[test]
fn chunks_match_the_whole_signal() {
    for chunk in [1, 7, 256, 999, 1_000, 4_096] {
        check::<f32>(2, chunk, 1e-6);
        check::<f64>(1, chunk, 1e-12);
        // One step of rounding either way.
        check::<i16>(3, chunk, 1.0);
    }
}

#[test]
fn reset_starts_again() {
    let format = AudioFormat::new(16_000, 1).unwrap();
    let mut filter = ChunkFilter::new(&design(), format).unwrap();
    let first = {
        let mut chunk = signal::<f32>(1, 64);
        filter.apply(&mut chunk).unwrap();
        chunk
    };
    filter.reset();
    let mut again = signal::<f32>(1, 64);
    filter.apply(&mut again).unwrap();
    assert_eq!(first, again);
}

#[test]
fn another_format_is_an_error() {
    let format = AudioFormat::new(16_000, 2).unwrap();
    let mut filter = ChunkFilter::new(&design(), format).unwrap();
    let mut mono = signal::<f32>(1, 64);
    assert!(matches!(
        filter.apply(&mut mono),
        Err(StreamingError::FormatMismatch(_))
    ));

    let source = Memory::new(&signal::<f32>(1, 64));
    assert!(matches!(
        Filtered::new(source, filter),
        Err(StreamingError::FormatMismatch(_))
    ));
}

#[test]
fn a_cutoff_above_half_the_rate_is_an_error() {
    let source = Memory::new(&signal::<f32>(1, 64));
    let design = IirFilterDesign::butterworth_lowpass(nzu!(2), 9_000.0);
    assert!(source.filter(&design).is_err());
}
