//! Files of any supported type.

use std::fs::File;
use std::io::BufReader;
#[cfg(any(feature = "wav", feature = "flac", feature = "opus"))]
use std::io::BufWriter;
use std::num::NonZeroU32;
use std::path::Path;

use audio_samples::AudioSamples;
use audio_samples::traits::StandardSample;
use audio_samples_io::Format;
use audio_samples_io::error::AudioIOError;

use crate::error::{StreamingError, StreamingResult};
use crate::format::AudioFormat;
#[cfg(any(feature = "wav", feature = "flac", feature = "opus"))]
use crate::traits::AudioSink;
use crate::traits::AudioStream;

/// Open a WAV, FLAC, AIFF or Ogg Opus file as `f32` audio. For another sample type use
/// [`FileStream::open`], as in `FileStream::<i16>::open`.
///
/// The type comes from the file's contents, and from its name if those do not say. Each type
/// needs its feature.
///
/// # Errors
/// The file cannot be read, or its type is not supported or not enabled.
pub fn open<P: AsRef<Path>>(path: P) -> StreamingResult<FileStream<f32>> {
    FileStream::open(path)
}

enum Reader<T: StandardSample> {
    #[cfg(feature = "wav")]
    Wav(crate::WavFileStream<BufReader<File>, T>),
    #[cfg(feature = "flac")]
    Flac(crate::FlacFileStream<BufReader<File>, T>),
    #[cfg(feature = "aiff")]
    Aiff(crate::AiffFileStream<BufReader<File>, T>),
    #[cfg(feature = "opus")]
    Opus(crate::OpusFileStream<BufReader<File>, T>),
}

/// An [`AudioStream`] that reads a file of any enabled type.
pub struct FileStream<T: StandardSample>(Reader<T>);

/// A frame count that a source either always knows or may not.
struct Length(Option<usize>);

impl From<usize> for Length {
    fn from(frames: usize) -> Self {
        Self(Some(frames))
    }
}

impl From<Option<usize>> for Length {
    fn from(frames: Option<usize>) -> Self {
        Self(frames)
    }
}

macro_rules! each {
    ($on:expr, $inner:ident => $do:expr) => {
        match $on {
            #[cfg(feature = "wav")]
            Reader::Wav($inner) => $do,
            #[cfg(feature = "flac")]
            Reader::Flac($inner) => $do,
            #[cfg(feature = "aiff")]
            Reader::Aiff($inner) => $do,
            #[cfg(feature = "opus")]
            Reader::Opus($inner) => $do,
        }
    };
}

impl<T: StandardSample + 'static> FileStream<T> {
    /// Open a file by path. See [`open`].
    ///
    /// # Errors
    /// The file cannot be read, or its type is not supported or not enabled.
    pub fn open<P: AsRef<Path>>(path: P) -> StreamingResult<Self> {
        let path = path.as_ref();
        let reader = match detect(path) {
            #[cfg(feature = "wav")]
            Some(Format::Wav) => Reader::Wav(crate::WavFileStream::open(path)?),
            #[cfg(feature = "flac")]
            Some(Format::Flac) => Reader::Flac(crate::FlacFileStream::open(path)?),
            #[cfg(feature = "aiff")]
            Some(Format::Aiff) => Reader::Aiff(crate::AiffFileStream::open(path)?),
            #[cfg(feature = "opus")]
            Some(Format::Ogg) => Reader::Opus(crate::OpusFileStream::open(path)?),
            other => {
                // A missing file is reported as such.
                File::open(path)?;
                return Err(not_supported(other));
            }
        };
        Ok(Self(reader))
    }

    /// Sample rate of the file in Hz. The same as `format().sample_rate`.
    pub fn sample_rate(&self) -> NonZeroU32 {
        self.format().sample_rate
    }

    /// Number of channels in the file. The same as `format().channels`.
    pub fn num_channels(&self) -> NonZeroU32 {
        self.format().channels
    }

    /// Total frames in the file, or `None` while it is not known: a file whose header gives no
    /// length, read without seeking, until the end is reached.
    pub fn total_frames(&self) -> Option<usize> {
        each!(&self.0, s => Length::from(s.total_frames()).0)
    }

    /// Frames left from the current position, or `None` while the length is not known.
    pub fn remaining_frames(&self) -> Option<usize> {
        each!(&self.0, s => Length::from(s.remaining_frames()).0)
    }

    /// Move to a frame, counted from 0.
    ///
    /// # Errors
    /// The frame is past the end, or reading fails.
    pub fn seek_to_frame(&mut self, frame: usize) -> StreamingResult<()> {
        Ok(each!(&mut self.0, s => s.seek_to_frame(frame))?)
    }

    /// Move to the start.
    ///
    /// # Errors
    /// Reading fails.
    pub fn reset(&mut self) -> StreamingResult<()> {
        Ok(each!(&mut self.0, s => s.reset())?)
    }
}

impl<T: StandardSample + 'static> AudioStream for FileStream<T> {
    type Sample = T;
    type Error = AudioIOError;

    fn format(&self) -> AudioFormat {
        each!(&self.0, s => s.format())
    }

    fn fill_chunk(
        &mut self,
        buffer: &mut AudioSamples<'static, T>,
    ) -> Result<Option<usize>, AudioIOError> {
        each!(&mut self.0, s => s.fill_chunk(buffer))
    }
}

#[cfg(any(feature = "wav", feature = "flac", feature = "opus"))]
enum Writer<T: StandardSample> {
    #[cfg(feature = "wav")]
    Wav(crate::WavFileSink<BufWriter<File>, T>),
    #[cfg(feature = "flac")]
    Flac(crate::FlacFileSink<BufWriter<File>, T>),
    #[cfg(feature = "opus")]
    Opus(crate::OpusFileSink<BufWriter<File>, T>),
}

/// An [`AudioSink`] that writes a WAV, FLAC or Ogg Opus file, chosen by the file name's
/// extension.
///
/// WAV keeps the sample type `T`. FLAC holds 16 or 24 bits; see
/// [`FlacFileSink`](crate::sinks). Opus takes only 48 kHz audio with one or two channels; see
/// [`OpusFileSink`](crate::sinks).
#[cfg(any(feature = "wav", feature = "flac", feature = "opus"))]
pub struct FileSink<T: StandardSample>(Writer<T>);

#[cfg(any(feature = "wav", feature = "flac", feature = "opus"))]
impl<T: StandardSample + 'static> FileSink<T> {
    /// Create a file.
    ///
    /// # Errors
    /// The extension is not a type that can be written and is enabled, the type cannot hold the
    /// format, or the file cannot be created.
    pub fn create<P: AsRef<Path>>(path: P, format: AudioFormat) -> StreamingResult<Self> {
        let path = path.as_ref();
        let (channels, rate) = (format.channels_u16()?, format.sample_rate.get());
        Ok(Self(match Format::from_path(path) {
            #[cfg(feature = "wav")]
            Some(Format::Wav) => {
                let sample_type =
                    audio_samples_io::ValidatedSampleType::try_from(T::SAMPLE_TYPE)
                        .map_err(|_| StreamingError::Unsupported("sample type in WAV".into()))?;
                Writer::Wav(crate::WavFileSink::create_typed(
                    path,
                    channels,
                    rate,
                    sample_type,
                )?)
            }
            #[cfg(feature = "flac")]
            Some(Format::Flac) => Writer::Flac(crate::FlacFileSink::create(path, channels, rate)?),
            #[cfg(feature = "opus")]
            Some(Format::Ogg) => Writer::Opus(crate::OpusFileSink::create(path, channels, rate)?),
            other => return Err(not_supported(other)),
        }))
    }
}

#[cfg(any(feature = "wav", feature = "flac", feature = "opus"))]
impl<T: StandardSample + 'static> AudioSink for FileSink<T> {
    type Sample = T;
    type Error = AudioIOError;

    fn write_chunk(&mut self, chunk: &AudioSamples<'static, T>) -> Result<(), AudioIOError> {
        match &mut self.0 {
            #[cfg(feature = "wav")]
            Writer::Wav(s) => s.write_chunk(chunk),
            #[cfg(feature = "flac")]
            Writer::Flac(s) => s.write_chunk(chunk),
            #[cfg(feature = "opus")]
            Writer::Opus(s) => s.write_chunk(chunk),
        }
    }

    fn flush(&mut self) -> Result<(), AudioIOError> {
        match &mut self.0 {
            #[cfg(feature = "wav")]
            Writer::Wav(s) => s.flush(),
            #[cfg(feature = "flac")]
            Writer::Flac(s) => s.flush(),
            #[cfg(feature = "opus")]
            Writer::Opus(s) => s.flush(),
        }
    }

    fn finalize(self) -> Result<(), AudioIOError> {
        match self.0 {
            #[cfg(feature = "wav")]
            Writer::Wav(s) => s.finalize(),
            #[cfg(feature = "flac")]
            Writer::Flac(s) => s.finalize(),
            #[cfg(feature = "opus")]
            Writer::Opus(s) => s.finalize(),
        }
    }
}

/// The format of the file at `path` from its first bytes, or from its extension when they
/// match no known signature.
fn detect(path: &Path) -> Option<Format> {
    use std::io::Read;

    let mut head = Vec::with_capacity(Format::MAGIC_LEN);
    let sniffed = File::open(path)
        .and_then(|f| f.take(Format::MAGIC_LEN as u64).read_to_end(&mut head))
        .ok()
        .and_then(|_| Format::detect(&head));
    sniffed.or_else(|| Format::from_path(path))
}

fn not_supported(format: Option<Format>) -> StreamingError {
    let name = format.map_or_else(|| "unknown".to_string(), |f| f.to_string());
    StreamingError::Unsupported(format!(
        "{name} files (the type is unknown, or its feature is off)"
    ))
}
