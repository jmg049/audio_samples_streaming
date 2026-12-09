use std::fs::File;
use std::io::{BufWriter, Write};
use std::marker::PhantomData;
use std::path::Path;

use audio_samples::AudioSamples;
use audio_samples::traits::StandardSample;
use audio_samples_io::ValidatedSampleType;
use audio_samples_io::WriteSeek;
use audio_samples_io::error::AudioIOError;
use audio_samples_io::traits::AudioWriter;
use audio_samples_io::wav::{StreamedWavWriter, WavMetadata, WavSink};

use crate::error::{StreamingError, StreamingResult};
use crate::format::AudioFormat;
use crate::traits::AudioSink;

/// An [`AudioSink`] that encodes frames into a WAV file incrementally.
///
/// Wraps [`StreamedWavWriter`] from `audio_samples_io`. Headers are written on
/// construction and finalised when [`finalize`](AudioSink::finalize) is called.
/// Always call `finalize` — the WAV header size fields are only correct after it runs.
pub struct WavFileSink<W: WriteSeek, T: StandardSample> {
    inner: StreamedWavWriter<W>,
    sample_rate: u32,
    _marker: PhantomData<T>,
}

impl<W: WriteSeek, T: StandardSample> WavFileSink<W, T> {
    /// Create a sink that encodes to 8-bit PCM WAV.
    pub fn new_u8(writer: W, channels: u16, sample_rate: u32) -> Result<Self, AudioIOError> {
        check_rate(sample_rate)?;
        Ok(Self {
            inner: StreamedWavWriter::new_u8(writer, channels, sample_rate)?,
            sample_rate,
            _marker: PhantomData,
        })
    }

    /// Create a sink that encodes to 16-bit PCM WAV (CD quality, lossless, widest compatibility).
    pub fn new_i16(writer: W, channels: u16, sample_rate: u32) -> Result<Self, AudioIOError> {
        check_rate(sample_rate)?;
        Ok(Self {
            inner: StreamedWavWriter::new_i16(writer, channels, sample_rate)?,
            sample_rate,
            _marker: PhantomData,
        })
    }

    /// Create a sink that encodes to 24-bit PCM WAV (studio standard, 144 dB dynamic range).
    pub fn new_i24(writer: W, channels: u16, sample_rate: u32) -> Result<Self, AudioIOError> {
        check_rate(sample_rate)?;
        Ok(Self {
            inner: StreamedWavWriter::new_i24(writer, channels, sample_rate)?,
            sample_rate,
            _marker: PhantomData,
        })
    }

    /// Create a sink that encodes to 32-bit integer PCM WAV.
    pub fn new_i32(writer: W, channels: u16, sample_rate: u32) -> Result<Self, AudioIOError> {
        check_rate(sample_rate)?;
        Ok(Self {
            inner: StreamedWavWriter::new_i32(writer, channels, sample_rate)?,
            sample_rate,
            _marker: PhantomData,
        })
    }

    /// Create a sink that encodes to 32-bit float WAV (IEEE 754, native internal format).
    pub fn new_f32(writer: W, channels: u16, sample_rate: u32) -> Result<Self, AudioIOError> {
        check_rate(sample_rate)?;
        Ok(Self {
            inner: StreamedWavWriter::new_f32(writer, channels, sample_rate)?,
            sample_rate,
            _marker: PhantomData,
        })
    }

    /// Create a sink that encodes to 64-bit float WAV (maximum precision, larger files).
    pub fn new_f64(writer: W, channels: u16, sample_rate: u32) -> Result<Self, AudioIOError> {
        check_rate(sample_rate)?;
        Ok(Self {
            inner: StreamedWavWriter::new_f64(writer, channels, sample_rate)?,
            sample_rate,
            _marker: PhantomData,
        })
    }

    /// Total frames written so far.
    pub fn frames_written(&self) -> usize {
        usize::try_from(AudioWriter::frames_written(&self.inner)).unwrap_or(usize::MAX)
    }

    /// Set the LIST/INFO tags and cue points that [`finalize`](AudioSink::finalize) writes
    /// after the audio. Call it at any time before `finalize`; it replaces metadata set before.
    /// An empty [`WavMetadata`] writes nothing.
    ///
    /// ```
    /// use audio_samples_io::wav::WavMetadata;
    /// use audio_samples_io::wav::list_info::InfoMetadata;
    /// use audio_samples_streaming::{AudioFormat, AudioStream, Generator, WavFileSink};
    /// use std::io::Cursor;
    /// use std::time::Duration;
    ///
    /// let tone = Generator::<f32, _>::sine(AudioFormat::new(8_000, 1)?, 440.0, 0.5)
    ///     .take(Duration::from_millis(100));
    /// let mut sink = WavFileSink::<_, f32>::new_f32(Cursor::new(Vec::new()), 1, 8_000)?;
    /// sink.set_metadata(&WavMetadata {
    ///     info: Some(InfoMetadata { title: Some("Tone".into()), ..Default::default() }),
    ///     ..Default::default()
    /// })?;
    /// tone.write_to(sink)?;
    /// # Ok::<(), audio_samples_streaming::StreamingError>(())
    /// ```
    ///
    /// # Errors
    /// The sink is already finalized.
    pub fn set_metadata(&mut self, metadata: &WavMetadata) -> Result<(), AudioIOError> {
        self.inner.set_metadata(metadata)
    }
}

impl<T: StandardSample + 'static> WavFileSink<BufWriter<File>, T> {
    /// Create a 32-bit float WAV file at the given path.
    ///
    /// Convenience wrapper around [`new_f32`](Self::new_f32). The output file always uses
    /// f32 encoding; the source sample type `T` must implement `ConvertTo<f32>`.
    pub fn create<P: AsRef<Path>>(
        path: P,
        channels: u16,
        sample_rate: u32,
    ) -> Result<Self, AudioIOError>
    where
        T: audio_samples::ConvertTo<f32>,
    {
        check_rate(sample_rate)?;
        let writer = BufWriter::new(File::create(path)?);
        Self::new_f32(writer, channels, sample_rate)
    }

    /// Create a WAV file at the given path with an explicit output bit depth.
    ///
    /// Use this when you need a specific encoding (e.g. 24-bit for studio delivery):
    ///
    /// ```no_run
    /// use audio_samples_streaming::WavFileSink;
    /// use audio_samples_io::ValidatedSampleType;
    ///
    /// let sink = WavFileSink::<_, f32>::create_typed("out.wav", 2, 48000, ValidatedSampleType::I24)?;
    /// # Ok::<(), audio_samples_io::error::AudioIOError>(())
    /// ```
    pub fn create_typed<P: AsRef<Path>>(
        path: P,
        channels: u16,
        sample_rate: u32,
        sample_type: audio_samples_io::ValidatedSampleType,
    ) -> Result<Self, AudioIOError> {
        use audio_samples_io::ValidatedSampleType;

        check_rate(sample_rate)?;
        let writer = BufWriter::new(File::create(path)?);
        match sample_type {
            ValidatedSampleType::U8 => Self::new_u8(writer, channels, sample_rate),
            ValidatedSampleType::I16 => Self::new_i16(writer, channels, sample_rate),
            ValidatedSampleType::I24 => Self::new_i24(writer, channels, sample_rate),
            ValidatedSampleType::I32 => Self::new_i32(writer, channels, sample_rate),
            ValidatedSampleType::F32 => Self::new_f32(writer, channels, sample_rate),
            ValidatedSampleType::F64 => Self::new_f64(writer, channels, sample_rate),
        }
    }
}

impl<W: WriteSeek, T: StandardSample + 'static> AudioSink for WavFileSink<W, T> {
    type Sample = T;
    type Error = AudioIOError;

    fn write_chunk(
        &mut self,
        chunk: &AudioSamples<'static, Self::Sample>,
    ) -> Result<(), Self::Error> {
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

    fn flush(&mut self) -> Result<(), Self::Error> {
        AudioWriter::flush(&mut self.inner)
    }

    fn finalize(self) -> Result<(), Self::Error> {
        AudioWriter::finish(self.inner).map(|_| ())
    }
}

/// Checked before the file is created, so an existing one is not emptied.
fn check_rate(sample_rate: u32) -> Result<(), AudioIOError> {
    if sample_rate == 0 {
        return Err(AudioIOError::unsupported_format("a sample rate of 0 Hz"));
    }
    Ok(())
}

/// An [`AudioSink`] that writes WAV to a destination that cannot seek, such as standard
/// output, a pipe or a socket.
///
/// [`WavFileSink`] goes back to the header at the end to write the sizes. This sink cannot,
/// so it writes the header first:
///
/// - With a known length, the header holds the exact sizes, and
///   [`finalize`](AudioSink::finalize) returns an error unless exactly that many frames were
///   written. More frames than that are refused.
/// - Without one, the header gives the sizes as `0xFFFFFFFF`, which means "until the end of
///   the data". Most readers accept this, including
///   [`WavFileStream::new_forward_only`](crate::sources::wav::WavFileStream::new_forward_only),
///   but it is not standard WAV.
///
/// The file holds the sample type `T`.
///
/// ```
/// use audio_samples::nzu;
/// use audio_samples_streaming::sinks::wav::WavPipeSink;
/// use audio_samples_streaming::{AudioFormat, AudioSink, AudioStream, Generator};
/// use std::time::Duration;
///
/// // Write a tone to a `Vec`, which stands in for standard output here.
/// let tone = Generator::<i16, _>::sine(AudioFormat::new(8_000, 1)?, 440.0, 0.5)
///     .take(Duration::from_millis(100));
/// let sink = WavPipeSink::new(Vec::new(), tone.format(), None)?;
/// tone.write_to(sink)?;
/// # Ok::<(), audio_samples_streaming::StreamingError>(())
/// ```
pub struct WavPipeSink<W: Write, T: StandardSample> {
    inner: WavSink<W>,
    sample_rate: u32,
    _marker: PhantomData<T>,
}

impl<W: Write, T: StandardSample + 'static> WavPipeSink<W, T> {
    /// A sink that writes WAV of `format` and sample type `T` to `writer`. Pass the number of
    /// frames to come if you know it, or `None`.
    ///
    /// # Errors
    /// WAV cannot hold `T` or the channel count, or writing the header fails.
    pub fn new(writer: W, format: AudioFormat, frames: Option<usize>) -> StreamingResult<Self> {
        Self::with_metadata(writer, format, frames, &WavMetadata::default())
    }

    /// Like [`new`](Self::new), and [`finalize`](AudioSink::finalize) writes `metadata`
    /// (LIST/INFO tags, cue points) after the audio. Metadata needs a known length: without
    /// one, readers would take the metadata for more audio. An empty [`WavMetadata`] is the
    /// same as `new`.
    ///
    /// # Errors
    /// As for `new`, and `metadata` is not empty while `frames` is `None`.
    pub fn with_metadata(
        writer: W,
        format: AudioFormat,
        frames: Option<usize>,
        metadata: &WavMetadata,
    ) -> StreamingResult<Self> {
        let sample_type = ValidatedSampleType::try_from(T::SAMPLE_TYPE)
            .map_err(|_| StreamingError::Unsupported("sample type in WAV".into()))?;
        let sample_rate = format.sample_rate.get();
        let inner = WavSink::with_metadata(
            writer,
            format.channels_u16()?,
            sample_rate,
            sample_type,
            frames,
            metadata,
        )?;
        Ok(Self {
            inner,
            sample_rate,
            _marker: PhantomData,
        })
    }

    /// Total frames written so far.
    pub fn frames_written(&self) -> usize {
        usize::try_from(AudioWriter::frames_written(&self.inner)).unwrap_or(usize::MAX)
    }
}

impl<W: Write, T: StandardSample + 'static> AudioSink for WavPipeSink<W, T> {
    type Sample = T;
    type Error = AudioIOError;

    fn write_chunk(&mut self, chunk: &AudioSamples<'static, T>) -> Result<(), AudioIOError> {
        if chunk.sample_rate().get() != self.sample_rate {
            return Err(AudioIOError::corrupted_data_simple(
                "Sample rate mismatch",
                format!(
                    "sink is {} Hz, chunk is {} Hz",
                    self.sample_rate,
                    chunk.sample_rate()
                ),
            ));
        }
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
