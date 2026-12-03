use std::fs::File;
use std::io::BufReader;
use std::marker::PhantomData;
use std::num::NonZeroU32;
use std::path::Path;

use audio_samples::AudioSamples;
use audio_samples::traits::StandardSample;
use audio_samples_io::ReadSeek;
use audio_samples_io::error::AudioIOError;
use audio_samples_io::traits::AudioStreamReader;
use audio_samples_io::wav::StreamedWavFile;

use crate::format::AudioFormat;
use crate::sources::full_read::FullRead;
use crate::traits::AudioStream;

/// An [`AudioStream`] that reads frames from a WAV file on demand.
///
/// Wraps [`StreamedWavFile`] from `audio_samples_io`. The file is parsed on construction;
/// audio data is read one chunk at a time via [`fill_chunk`](AudioStream::fill_chunk).
pub struct WavFileStream<R: ReadSeek, T: StandardSample> {
    inner: StreamedWavFile<FullRead<R>>,
    format: AudioFormat,
    _marker: PhantomData<T>,
}

impl<R: ReadSeek, T: StandardSample> WavFileStream<R, T> {
    /// Create a stream from any `Read + Seek` source.
    pub fn new(reader: R) -> Result<Self, AudioIOError> {
        let inner = StreamedWavFile::new(FullRead(reader))?;
        let (rate, channels) = (
            AudioStreamReader::sample_rate(&inner),
            AudioStreamReader::num_channels(&inner),
        );
        let format = AudioFormat::new(rate, u32::from(channels)).map_err(|e| {
            AudioIOError::corrupted_data_simple("Invalid audio format", e.to_string())
        })?;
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

    /// Seek to a specific frame position within the file.
    pub fn seek_to_frame(&mut self, frame: usize) -> Result<(), AudioIOError> {
        self.inner.seek_to_frame(frame)
    }

    /// Reset to the beginning of the audio data.
    pub fn reset(&mut self) -> Result<(), AudioIOError> {
        self.inner.reset()
    }

    /// Total frames in the file.
    pub fn total_frames(&self) -> usize {
        self.inner.total_frames()
    }

    /// Remaining frames from the current position.
    pub fn remaining_frames(&self) -> usize {
        self.inner.remaining_frames()
    }
}

impl<T: StandardSample + 'static> WavFileStream<BufReader<File>, T> {
    /// Open a WAV file by path.
    pub fn open<P: AsRef<Path>>(path: P) -> Result<Self, AudioIOError> {
        let reader = BufReader::new(File::open(path)?);
        Self::new(reader)
    }
}

impl<R: ReadSeek, T: StandardSample + 'static> AudioStream for WavFileStream<R, T> {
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
