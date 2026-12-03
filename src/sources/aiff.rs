use std::fs::File;
use std::io::{BufReader, Read};
use std::marker::PhantomData;
use std::num::NonZeroU32;
use std::path::Path;

use audio_samples::AudioSamples;
use audio_samples::traits::StandardSample;
use audio_samples_io::ReadSeek;
use audio_samples_io::aiff::StreamedAiffFile;
use audio_samples_io::error::AudioIOError;

use crate::format::AudioFormat;
use crate::sources::{file_format, known_length};
use crate::traits::AudioStream;

/// An [`AudioStream`] that reads frames from an AIFF/AIFF-C file on demand.
///
/// Wraps [`StreamedAiffFile`] from `audio_samples_io`. The `COMM`/`SSND` headers are
/// parsed on construction; audio data is read one chunk at a time via
/// [`fill_chunk`](AudioStream::fill_chunk).
pub struct AiffFileStream<R: Read, T: StandardSample> {
    inner: StreamedAiffFile<R>,
    format: AudioFormat,
    _marker: PhantomData<T>,
}

impl<R: ReadSeek, T: StandardSample> AiffFileStream<R, T> {
    /// Create a stream from any `Read + Seek` source.
    pub fn new(reader: R) -> Result<Self, AudioIOError> {
        let inner = StreamedAiffFile::new(reader)?;
        let format = file_format(inner.sample_rate(), inner.num_channels())?;
        Ok(Self {
            inner,
            format,
            _marker: PhantomData,
        })
    }

    /// Seek to a specific frame position within the file.
    pub fn seek_to_frame(&mut self, frame: usize) -> Result<(), AudioIOError> {
        self.inner.seek_to_frame(frame)
    }

    /// Reset to the beginning of the audio data.
    pub fn reset(&mut self) -> Result<(), AudioIOError> {
        self.inner.reset()
    }
}

impl<R: Read, T: StandardSample> AiffFileStream<R, T> {
    /// Create a stream from a source that cannot seek, such as a pipe, standard input or a
    /// socket. Reading stops at the end the header gives, or at the end of the data if the
    /// header gives none. In that case `total_frames` is `None`. There is no `seek_to_frame` or `reset`.
    pub fn new_forward_only(reader: R) -> Result<Self, AudioIOError> {
        let inner = StreamedAiffFile::new_forward_only(reader)?;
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

    /// Total frames in the file, or `None` while it is not known: a file whose header gives no
    /// length, read without seeking, until the end is reached.
    pub fn total_frames(&self) -> Option<usize> {
        known_length(self.inner.total_frames(), self.format.channels)
    }

    /// Frames remaining from the current position, or `None` while the length is not known.
    pub fn remaining_frames(&self) -> Option<usize> {
        known_length(self.inner.total_frames(), self.format.channels)
            .map(|_| self.inner.remaining_frames())
    }
}

impl<T: StandardSample + 'static> AiffFileStream<BufReader<File>, T> {
    /// Open an AIFF/AIFF-C file by path.
    pub fn open<P: AsRef<Path>>(path: P) -> Result<Self, AudioIOError> {
        let reader = BufReader::new(File::open(path)?);
        Self::new(reader)
    }
}

impl<R: Read, T: StandardSample + 'static> AudioStream for AiffFileStream<R, T> {
    type Sample = T;
    type Error = AudioIOError;

    fn format(&self) -> AudioFormat {
        self.format
    }

    fn fill_chunk(
        &mut self,
        buffer: &mut AudioSamples<'static, Self::Sample>,
    ) -> Result<Option<usize>, Self::Error> {
        if self.inner.remaining_frames() == 0 {
            return Ok(None);
        }

        let frame_count = buffer.samples_per_channel();
        let n = self.inner.read_frames_into(buffer, frame_count)?;

        if n == 0 { Ok(None) } else { Ok(Some(n)) }
    }
}
