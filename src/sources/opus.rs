use std::fs::File;
use std::io::BufReader;
use std::marker::PhantomData;
use std::num::NonZeroU32;
use std::path::Path;

use audio_samples::AudioSamples;
use audio_samples::traits::StandardSample;
use audio_samples_io::ReadSeek;
use audio_samples_io::error::AudioIOError;
use audio_samples_io::opus::{OpusFileInfo, OpusReadOptions, StreamedOpusFile};
use audio_samples_io::traits::AudioReader;

use crate::format::AudioFormat;
use crate::traits::AudioStream;

/// An [`AudioStream`] that decodes an Ogg Opus file a chunk at a time.
///
/// Wraps [`StreamedOpusFile`] from `audio_samples_io`. The stream is at the rate the audio
/// was written at when that is 8, 12, 16, 24 or 48 kHz, and at 48 kHz for any other header
/// rate. [`new_with_options`](Self::new_with_options) and
/// [`open_with_options`](Self::open_with_options) choose the decode rate instead;
/// [`opus_info`](Self::opus_info) reports the rate in the header. Frame counts, positions and
/// seeks count frames at the stream's rate. Opus decodes to `f32`, and other sample types are
/// converted from it.
///
/// Finding the length reads the last page of the file, so the source must be able to seek.
pub struct OpusFileStream<R: ReadSeek, T: StandardSample> {
    inner: StreamedOpusFile<R>,
    format: AudioFormat,
    _marker: PhantomData<T>,
}

impl<R: ReadSeek, T: StandardSample> OpusFileStream<R, T> {
    /// Create a stream from any `Read + Seek` source.
    ///
    /// # Errors
    /// The data is not Ogg Opus, or reading fails.
    pub fn new(reader: R) -> Result<Self, AudioIOError> {
        Self::new_with_options(reader, OpusReadOptions::default())
    }

    /// Create a stream that decodes at the rate `options` picks. The stream's frames, lengths
    /// and seeks are counted at that rate.
    ///
    /// # Errors
    /// `options` names a rate Opus cannot decode to, the data is not Ogg Opus, or reading
    /// fails.
    pub fn new_with_options(reader: R, options: OpusReadOptions) -> Result<Self, AudioIOError> {
        let inner = StreamedOpusFile::with_options(reader, std::path::PathBuf::new(), options)?;
        let info = AudioReader::info(&inner);
        let format =
            AudioFormat::new(info.sample_rate.get(), info.channels.get()).map_err(|e| {
                AudioIOError::corrupted_data_simple("Invalid audio format", e.to_string())
            })?;
        Ok(Self {
            inner,
            format,
            _marker: PhantomData,
        })
    }

    /// Move to a frame, counted from 0. The first samples after a seek can differ very
    /// slightly from those of a read from the start; see [`StreamedOpusFile`].
    ///
    /// # Errors
    /// The frame is past the end, or reading fails.
    pub fn seek_to_frame(&mut self, frame: usize) -> Result<(), AudioIOError> {
        self.inner.seek_to_frame(frame)
    }

    /// Move to the start.
    ///
    /// # Errors
    /// Reading fails.
    pub fn reset(&mut self) -> Result<(), AudioIOError> {
        self.inner.seek_to_frame(0)
    }

    /// Sample rate in Hz: the decode rate. The same as `format().sample_rate`.
    pub fn sample_rate(&self) -> NonZeroU32 {
        self.format.sample_rate
    }

    /// Number of channels. The same as `format().channels`.
    pub fn num_channels(&self) -> NonZeroU32 {
        self.format.channels
    }

    /// Total frames in the file.
    pub fn total_frames(&self) -> usize {
        self.inner.current_frame() + self.inner.remaining_frames()
    }

    /// Frames remaining from the current position.
    pub fn remaining_frames(&self) -> usize {
        self.inner.remaining_frames()
    }

    /// The Opus header: the sample rate before encoding, the pre-skip, the output gain and
    /// the channel mapping.
    pub fn opus_info(&self) -> &OpusFileInfo {
        self.inner.opus_info()
    }
}

impl<T: StandardSample + 'static> OpusFileStream<BufReader<File>, T> {
    /// Open an Ogg Opus file by path.
    ///
    /// # Errors
    /// The file cannot be read or is not Ogg Opus.
    pub fn open<P: AsRef<Path>>(path: P) -> Result<Self, AudioIOError> {
        Self::new(BufReader::new(File::open(path)?))
    }

    /// Open an Ogg Opus file by path, decoding at the rate `options` picks.
    ///
    /// # Errors
    /// As [`new_with_options`](Self::new_with_options), or the file cannot be read.
    pub fn open_with_options<P: AsRef<Path>>(
        path: P,
        options: OpusReadOptions,
    ) -> Result<Self, AudioIOError> {
        Self::new_with_options(BufReader::new(File::open(path)?), options)
    }
}

impl<R: ReadSeek, T: StandardSample + 'static> AudioStream for OpusFileStream<R, T> {
    type Sample = T;
    type Error = AudioIOError;

    fn format(&self) -> AudioFormat {
        self.format
    }

    fn fill_chunk(
        &mut self,
        buffer: &mut AudioSamples<'static, T>,
    ) -> Result<Option<usize>, Self::Error> {
        let frame_count = buffer.samples_per_channel();
        match self.inner.read_frames_into(buffer, frame_count)? {
            0 => Ok(None),
            n => Ok(Some(n)),
        }
    }
}
