use std::fs::File;
use std::io::{BufWriter, Write};
use std::marker::PhantomData;
use std::path::Path;

use audio_samples::AudioSamples;
use audio_samples::traits::StandardSample;
use audio_samples_io::error::AudioIOError;
use audio_samples_io::opus::{DEFAULT_BITRATE, OPUS_INPUT_RATES, StreamedOpusWriter};
use audio_samples_io::traits::AudioWriter;

use crate::traits::AudioSink;

/// An [`AudioSink`] that encodes audio to an Ogg Opus file a chunk at a time.
///
/// It takes audio at one of [`OPUS_INPUT_RATES`] (8, 12, 16, 24 or 48 kHz) with one or two
/// channels. Audio at any other rate is an error, never resampled behind your back: resample it
/// to 48 kHz first. With the `resampling` feature:
///
/// [`OPUS_INPUT_RATES`]: audio_samples_io::opus::OPUS_INPUT_RATES
///
/// ```no_run
/// # #[cfg(all(feature = "wav", feature = "resampling"))]
/// # fn main() -> audio_samples_streaming::StreamingResult<()> {
/// use audio_samples_streaming::{AudioStream, OpusFileSink, open};
///
/// let source = open("speech_44k.wav")?.resample(48_000)?;
/// let channels = source.format().channels.get() as u16;
/// source.write_to(OpusFileSink::<_, f32>::create("speech.opus", channels, 48_000)?)?;
/// # Ok(())
/// # }
/// # #[cfg(not(all(feature = "wav", feature = "resampling")))]
/// # fn main() {}
/// ```
///
/// Opus is lossy: the audio that comes back is close to the input, not equal to it. The
/// writer needs no `Seek`, so it can write to a pipe or a socket.
/// [`flush`](AudioSink::flush) does nothing; [`finalize`](AudioSink::finalize) writes the last
/// page and flushes the writer.
pub struct OpusFileSink<W: Write, T: StandardSample> {
    inner: StreamedOpusWriter<W>,
    _marker: PhantomData<T>,
}

impl<W: Write, T: StandardSample + 'static> OpusFileSink<W, T> {
    /// Create a sink at 64 kb/s that writes to any `Write` destination.
    ///
    /// # Errors
    /// `sample_rate` is not one of `OPUS_INPUT_RATES` (resample first), `channels` is not 1 or 2, or writing the
    /// headers fails.
    pub fn new(writer: W, channels: u16, sample_rate: u32) -> Result<Self, AudioIOError> {
        Self::with_bitrate(writer, channels, sample_rate, DEFAULT_BITRATE)
    }

    /// As [`new`](Self::new), at `bitrate` bits per second.
    ///
    /// # Errors
    /// As [`new`](Self::new).
    pub fn with_bitrate(
        writer: W,
        channels: u16,
        sample_rate: u32,
        bitrate: u32,
    ) -> Result<Self, AudioIOError> {
        check_format(channels, sample_rate)?;
        Ok(Self {
            inner: StreamedOpusWriter::with_bitrate(writer, channels, sample_rate, bitrate)?,
            _marker: PhantomData,
        })
    }

    /// Total frames written so far.
    pub fn frames_written(&self) -> usize {
        usize::try_from(AudioWriter::frames_written(&self.inner)).unwrap_or(usize::MAX)
    }
}

impl<T: StandardSample + 'static> OpusFileSink<BufWriter<File>, T> {
    /// Create an Ogg Opus file at the given path, at 64 kb/s.
    ///
    /// # Errors
    /// As [`new`](Self::new), or the file cannot be created.
    pub fn create<P: AsRef<Path>>(
        path: P,
        channels: u16,
        sample_rate: u32,
    ) -> Result<Self, AudioIOError> {
        // Checked before the file is created, so an existing one is not emptied.
        check_format(channels, sample_rate)?;
        Self::new(BufWriter::new(File::create(path)?), channels, sample_rate)
    }
}

impl<W: Write, T: StandardSample + 'static> AudioSink for OpusFileSink<W, T> {
    type Sample = T;
    type Error = AudioIOError;

    /// # Errors
    /// The chunk's rate is not one of `OPUS_INPUT_RATES` or it has another channel count, or encoding fails.
    fn write_chunk(&mut self, chunk: &AudioSamples<'static, T>) -> Result<(), AudioIOError> {
        check_rate(chunk.sample_rate().get())?;
        AudioWriter::write(&mut self.inner, chunk)?;
        Ok(())
    }

    fn flush(&mut self) -> Result<(), AudioIOError> {
        AudioWriter::flush(&mut self.inner)
    }

    fn finalize(self) -> Result<(), AudioIOError> {
        AudioWriter::finish(self.inner).map(|_| ())
    }
}

fn check_rate(sample_rate: u32) -> Result<(), AudioIOError> {
    if !OPUS_INPUT_RATES.contains(&sample_rate) {
        return Err(AudioIOError::unsupported_format(format!(
            "Opus takes audio at {OPUS_INPUT_RATES:?} Hz and this is {sample_rate} Hz; resample \
             it first, for example with `AudioStream::resample` (`resampling` feature)"
        )));
    }
    Ok(())
}

fn check_format(channels: u16, sample_rate: u32) -> Result<(), AudioIOError> {
    check_rate(sample_rate)?;
    if !(1..=2).contains(&channels) {
        return Err(AudioIOError::unsupported_format(format!(
            "Opus writing with {channels} channels; it takes 1 or 2"
        )));
    }
    Ok(())
}
