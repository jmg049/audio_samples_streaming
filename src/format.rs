use std::num::{NonZeroU32, NonZeroUsize};

use audio_samples::AudioSamples;
use audio_samples::traits::StandardSample;

use crate::error::{StreamingError, StreamingResult};

/// A sample rate and a channel count.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct AudioFormat {
    /// Sample rate in Hz.
    pub sample_rate: NonZeroU32,
    /// Number of channels.
    pub channels: NonZeroU32,
}

impl AudioFormat {
    /// A format from plain numbers.
    ///
    /// # Errors
    /// Either number is zero.
    pub fn new(sample_rate: u32, channels: u32) -> StreamingResult<Self> {
        match (NonZeroU32::new(sample_rate), NonZeroU32::new(channels)) {
            (Some(sample_rate), Some(channels)) => Ok(Self {
                sample_rate,
                channels,
            }),
            _ => Err(StreamingError::Parameter(format!(
                "a format needs a sample rate and channels, not {sample_rate} Hz and {channels}"
            ))),
        }
    }

    /// The format of some audio.
    pub fn of<T: StandardSample>(audio: &AudioSamples<'_, T>) -> Self {
        Self {
            sample_rate: audio.sample_rate(),
            channels: audio.num_channels(),
        }
    }

    /// A silent buffer of `frames` frames.
    pub fn buffer<T: StandardSample>(&self, frames: NonZeroUsize) -> AudioSamples<'static, T> {
        AudioSamples::zeros_multi_channel(self.channels, frames, self.sample_rate)
    }

    /// The channel count as file writers take it.
    #[cfg(any(feature = "wav", feature = "flac", feature = "opus"))]
    pub(crate) fn channels_u16(&self) -> StreamingResult<u16> {
        u16::try_from(self.channels.get())
            .map_err(|_| StreamingError::Unsupported(format!("{} channels", self.channels)))
    }
}

impl std::fmt::Display for AudioFormat {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        write!(f, "{} Hz, {} channels", self.sample_rate, self.channels)
    }
}
