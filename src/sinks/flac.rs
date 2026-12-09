use std::fs::File;
use std::io::BufWriter;
use std::marker::PhantomData;
use std::path::Path;

use audio_samples::AudioSamples;
use audio_samples::traits::StandardSample;
use audio_samples_io::ValidatedSampleType;
use audio_samples_io::WriteSeek;
use audio_samples_io::error::AudioIOError;
use audio_samples_io::flac::{CompressionLevel, StreamedFlacWriter};
use audio_samples_io::traits::AudioWriter;

use crate::traits::AudioSink;

/// The highest sample rate a FLAC header can hold, in Hz.
const MAX_RATE: u32 = 655_350;

/// An [`AudioSink`] that encodes frames into a FLAC file one block at a time.
///
/// The bit depth follows `T`: 16 bits for `i16`, 24 bits for every other type. FLAC stores
/// integers, so `f32` and `f64` audio is rounded and `i32` audio loses its lowest 8 bits.
///
/// Call [`finalize`](AudioSink::finalize) to write the last block and the header.
pub struct FlacFileSink<W: WriteSeek, T: StandardSample> {
    inner: StreamedFlacWriter<W>,
    sample_rate: u32,
    _marker: PhantomData<T>,
}

impl<W: WriteSeek, T: StandardSample + 'static> FlacFileSink<W, T> {
    /// Create a sink that writes to any `Write + Seek` destination.
    ///
    /// # Errors
    /// FLAC cannot hold the channel count (1 to 8) or the sample rate (up to 655,350 Hz), or
    /// writing fails.
    pub fn new(writer: W, channels: u16, sample_rate: u32) -> Result<Self, AudioIOError> {
        check_format(channels, sample_rate)?;
        let sample_type = ValidatedSampleType::try_from(T::SAMPLE_TYPE)
            .map_err(|_| AudioIOError::unsupported_format("this sample type in FLAC"))?;
        Ok(Self {
            inner: StreamedFlacWriter::new(
                writer,
                channels,
                sample_rate,
                sample_type,
                CompressionLevel::default(),
            )?,
            sample_rate,
            _marker: PhantomData,
        })
    }

    /// Total frames written so far.
    pub fn frames_written(&self) -> usize {
        usize::try_from(AudioWriter::frames_written(&self.inner)).unwrap_or(usize::MAX)
    }
}

impl<T: StandardSample + 'static> FlacFileSink<BufWriter<File>, T> {
    /// Create a FLAC file at the given path.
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

impl<W: WriteSeek, T: StandardSample + 'static> AudioSink for FlacFileSink<W, T> {
    type Sample = T;
    type Error = AudioIOError;

    fn write_chunk(&mut self, chunk: &AudioSamples<'static, T>) -> Result<(), AudioIOError> {
        let rate = self.sample_rate;
        if chunk.sample_rate().get() != rate {
            return Err(AudioIOError::corrupted_data_simple(
                "Sample rate mismatch",
                format!("sink is {rate} Hz, chunk is {} Hz", chunk.sample_rate()),
            ));
        }
        AudioWriter::write(&mut self.inner, chunk)?;
        Ok(())
    }

    /// Flushes the encoded blocks. Frames that do not fill a block wait for more or for
    /// [`finalize`](AudioSink::finalize).
    fn flush(&mut self) -> Result<(), AudioIOError> {
        AudioWriter::flush(&mut self.inner)
    }

    fn finalize(self) -> Result<(), AudioIOError> {
        AudioWriter::finish(self.inner).map(|_| ())
    }
}

fn check_format(channels: u16, sample_rate: u32) -> Result<(), AudioIOError> {
    if !(1..=8).contains(&channels) || !(1..=MAX_RATE).contains(&sample_rate) {
        return Err(AudioIOError::unsupported_format(format!(
            "FLAC with {channels} channels at {sample_rate} Hz"
        )));
    }
    Ok(())
}
