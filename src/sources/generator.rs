use std::marker::PhantomData;

use audio_samples::AudioSamples;
use audio_samples::traits::{ConvertTo, StandardSample};

use crate::error::{StreamingError, StreamingResult};
use crate::format::AudioFormat;
use crate::traits::AudioStream;

/// An [`AudioStream`] whose audio is made by a function. It never ends: use
/// [`take`](AudioStream::take) to stop it.
///
/// The function is called once for each channel of each chunk, with the number of the
/// chunk's first frame (counted from 0 at the start of the stream), the channel number and
/// that channel's samples to fill.
///
/// ```
/// use audio_samples_streaming::{AudioFormat, AudioStream, Generator};
/// use std::time::Duration;
///
/// let format = AudioFormat::new(48_000, 2)?;
///
/// // A rising ramp on the left, silence on the right.
/// let ramp = Generator::new(format, |first, channel, samples: &mut [f32]| {
///     for (i, s) in samples.iter_mut().enumerate() {
///         *s = if channel == 0 { ((first + i as u64) % 100) as f32 / 100.0 } else { 0.0 };
///     }
/// });
///
/// // A 440 Hz tone at half scale, for one second.
/// let tone = Generator::<f32, _>::sine(format, 440.0, 0.5).take(Duration::from_secs(1));
/// assert_eq!(tone.read_to_end()?.samples_per_channel().get(), 48_000);
/// # Ok::<(), audio_samples_streaming::StreamingError>(())
/// ```
pub struct Generator<T, F> {
    format: AudioFormat,
    function: F,
    next_frame: u64,
    _marker: PhantomData<T>,
}

impl<T, F> Generator<T, F>
where
    T: StandardSample,
    F: FnMut(u64, usize, &mut [T]),
{
    /// A source in `format` whose samples come from `function`.
    pub fn new(format: AudioFormat, function: F) -> Self {
        Self {
            format,
            function,
            next_frame: 0,
            _marker: PhantomData,
        }
    }
}

/// The ready-made generators.
impl<T: StandardSample> Generator<T, fn(u64, usize, &mut [T])> {
    /// Silence in `format`.
    pub fn silence(format: AudioFormat) -> Self {
        Generator::new(format, |_, _, samples: &mut [T]| {
            samples.fill(0.0f64.convert_to());
        })
    }

    /// A sine wave of `frequency` hertz and peak `amplitude` (1.0 is full scale) on every
    /// channel.
    pub fn sine(
        format: AudioFormat,
        frequency: f64,
        amplitude: f64,
    ) -> Generator<T, impl FnMut(u64, usize, &mut [T])> {
        let step = std::f64::consts::TAU * frequency / f64::from(format.sample_rate.get());
        Generator::new(format, move |first, _, samples: &mut [T]| {
            for (i, s) in samples.iter_mut().enumerate() {
                // From the frame number, so the phase does not drift on a long stream.
                *s = (amplitude * (step * (first + i as u64) as f64).sin()).convert_to();
            }
        })
    }
}

impl<T, F> AudioStream for Generator<T, F>
where
    T: StandardSample + 'static,
    F: FnMut(u64, usize, &mut [T]),
{
    type Sample = T;
    type Error = StreamingError;

    fn format(&self) -> AudioFormat {
        self.format
    }

    fn fill_chunk(
        &mut self,
        buffer: &mut AudioSamples<'static, T>,
    ) -> StreamingResult<Option<usize>> {
        if AudioFormat::of(buffer) != self.format {
            return Err(StreamingError::FormatMismatch(format!(
                "the source is {}, the buffer is {}",
                self.format,
                AudioFormat::of(buffer)
            )));
        }
        let frames = buffer.samples_per_channel().get();
        let samples = buffer
            .as_slice_mut()
            .ok_or_else(|| StreamingError::Parameter("buffer not contiguous".into()))?;
        for (channel, samples) in samples.chunks_exact_mut(frames).enumerate() {
            (self.function)(self.next_frame, channel, samples);
        }
        self.next_frame += frames as u64;
        Ok(Some(frames))
    }
}
