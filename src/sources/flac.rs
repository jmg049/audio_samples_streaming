use std::fs::File;
use std::io::{BufReader, Read};
use std::marker::PhantomData;
use std::num::NonZeroU32;
use std::path::Path;

use audio_samples::AudioSamples;
use audio_samples::traits::StandardSample;
use audio_samples_io::ReadSeek;
use audio_samples_io::error::AudioIOError;
use audio_samples_io::flac::StreamedFlacFile;
use audio_samples_io::traits::AudioStreamReader;

use crate::format::AudioFormat;
use crate::sources::file_format;
use crate::traits::AudioStream;

/// An [`AudioStream`] that decodes frames from a FLAC file on demand.
///
/// Wraps [`StreamedFlacFile`] from `audio_samples_io`: the stream info is parsed at
/// construction and FLAC frames are decoded incrementally as
/// [`fill_chunk`](AudioStream::fill_chunk) consumes them, so memory stays bounded by
/// one FLAC block regardless of file length.
pub struct FlacFileStream<R: Read, T: StandardSample> {
    inner: StreamedFlacFile<R>,
    format: AudioFormat,
    _marker: PhantomData<T>,
}

impl<R: ReadSeek, T: StandardSample> FlacFileStream<R, T> {
    /// Create a stream from any `Read + Seek` source.
    ///
    /// # Errors
    /// The data is not FLAC, or its STREAMINFO gives no total length.
    pub fn new(reader: R) -> Result<Self, AudioIOError> {
        Self::from_reader(reader)
    }

    /// Seek to a specific frame position (0-indexed).
    pub fn seek_to_frame(&mut self, frame: usize) -> Result<(), AudioIOError> {
        AudioStreamReader::seek_to_frame(&mut self.inner, frame)
    }

    /// Reset to the beginning of the audio data.
    pub fn reset(&mut self) -> Result<(), AudioIOError> {
        AudioStreamReader::reset(&mut self.inner)
    }
}

impl<R: Read, T: StandardSample> FlacFileStream<R, T> {
    /// Create a stream from a source that cannot seek, such as a pipe, standard input or a
    /// socket. There is no `seek_to_frame` or `reset`.
    ///
    /// # Errors
    /// The data is not FLAC, or its STREAMINFO gives no total length, as a FLAC written to a
    /// pipe may.
    pub fn new_forward_only(reader: R) -> Result<Self, AudioIOError> {
        Self::from_reader(reader)
    }

    fn from_reader(reader: R) -> Result<Self, AudioIOError> {
        let inner = StreamedFlacFile::new(reader)?;
        // `StreamedFlacFile` stops reading at the length STREAMINFO gives. With none it would
        // read nothing, so say so instead of reporting an empty file.
        if inner.total_frames() == 0 {
            return Err(AudioIOError::UnsupportedFormat(
                "the FLAC STREAMINFO gives a total length of 0 (unknown); \
                 reading FLAC without a known length is not supported"
                    .into(),
            ));
        }
        let format = file_format(inner.sample_rate(), inner.num_channels())?;
        Ok(Self {
            inner,
            format,
            _marker: PhantomData,
        })
    }

    /// Sample rate of the file in Hz. The same as `format().sample_rate`.
    pub fn sample_rate(&self) -> NonZeroU32 {
        self.format.sample_rate
    }

    /// Number of channels in the file. The same as `format().channels`.
    pub fn num_channels(&self) -> NonZeroU32 {
        self.format.channels
    }

    /// Total frames in the file.
    pub fn total_frames(&self) -> usize {
        self.inner.total_frames()
    }

    /// Frames remaining from the current position.
    pub fn remaining_frames(&self) -> usize {
        self.inner.remaining_frames()
    }
}

impl<T: StandardSample + 'static> FlacFileStream<BufReader<File>, T> {
    /// Open a FLAC file by path for incremental decoding.
    pub fn open<P: AsRef<Path>>(path: P) -> Result<Self, AudioIOError> {
        let reader = BufReader::new(File::open(path)?);
        Self::new(reader)
    }
}

impl<R: Read, T: StandardSample + 'static> AudioStream for FlacFileStream<R, T> {
    type Sample = T;
    type Error = AudioIOError;

    fn format(&self) -> AudioFormat {
        self.format
    }

    fn fill_chunk(
        &mut self,
        buffer: &mut AudioSamples<'static, T>,
    ) -> Result<Option<usize>, Self::Error> {
        if self.inner.remaining_frames() == 0 {
            return Ok(None);
        }

        let frame_count = buffer.samples_per_channel();
        let n = self.inner.read_frames_into(buffer, frame_count)?;

        if n == 0 { Ok(None) } else { Ok(Some(n)) }
    }
}
