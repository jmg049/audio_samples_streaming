use std::time::Duration;

use cpal::traits::{DeviceTrait, HostTrait};
use cpal::{SampleFormat, SupportedStreamConfig, SupportedStreamConfigRange};

use crate::error::StreamingError;

/// A sound device.
#[derive(Clone)]
pub struct AudioDevice(pub(crate) cpal::Device);

/// A range of formats a device supports.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
#[non_exhaustive]
pub struct DeviceFormat {
    /// Number of channels.
    pub channels: u16,
    /// Lowest sample rate in Hz.
    pub min_sample_rate: u32,
    /// Highest sample rate in Hz.
    pub max_sample_rate: u32,
}

/// The format to open a device with. Anything left out is the device's default.
///
/// ```
/// use audio_samples_streaming::DeviceOptions;
///
/// let options = DeviceOptions::new().sample_rate(48_000).channels(2);
/// ```
#[derive(Debug, Clone, Copy, Default)]
pub struct DeviceOptions {
    pub(crate) sample_rate: Option<u32>,
    pub(crate) channels: Option<u16>,
    pub(crate) latency: Option<Duration>,
}

impl DeviceOptions {
    /// The device's defaults.
    pub fn new() -> Self {
        Self::default()
    }

    /// Open the device at this sample rate in Hz.
    pub fn sample_rate(mut self, rate: u32) -> Self {
        self.sample_rate = Some(rate);
        self
    }

    /// Open the device with this many channels.
    pub fn channels(mut self, channels: u16) -> Self {
        self.channels = Some(channels);
        self
    }

    /// Ask for this time between device callbacks, from one frame to one second.
    pub fn latency(mut self, latency: Duration) -> Self {
        self.latency = Some(latency);
        self
    }
}

impl AudioDevice {
    /// Every input device.
    ///
    /// # Errors
    /// The system's devices cannot be listed.
    pub fn inputs() -> Result<Vec<Self>, StreamingError> {
        Ok(cpal::default_host().input_devices()?.map(Self).collect())
    }

    /// Every output device.
    ///
    /// # Errors
    /// The system's devices cannot be listed.
    pub fn outputs() -> Result<Vec<Self>, StreamingError> {
        Ok(cpal::default_host().output_devices()?.map(Self).collect())
    }

    /// The default input device, if there is one.
    pub fn default_input() -> Option<Self> {
        cpal::default_host().default_input_device().map(Self)
    }

    /// The default output device, if there is one.
    pub fn default_output() -> Option<Self> {
        cpal::default_host().default_output_device().map(Self)
    }

    /// Find a device from the text [`id`](Self::id) returned.
    ///
    /// # Errors
    /// The text is not a device ID, or the device is not connected.
    pub fn from_id(id: &str) -> Result<Self, StreamingError> {
        let id: cpal::DeviceId = id.parse()?;
        cpal::host_from_id(id.host())?
            .device_by_id(&id)
            .map(Self)
            .ok_or_else(|| cpal::Error::new(cpal::ErrorKind::DeviceNotAvailable).into())
    }

    /// Text that identifies the device, for saving a choice. It stays the same between runs
    /// where the system allows.
    ///
    /// # Errors
    /// The device is not available.
    pub fn id(&self) -> Result<String, StreamingError> {
        Ok(self.0.id()?.to_string())
    }

    /// The device's name, for showing to a person. Two devices can share a name.
    ///
    /// # Errors
    /// The device is not available.
    pub fn name(&self) -> Result<String, StreamingError> {
        Ok(self.0.description()?.name().to_owned())
    }

    /// The formats the device records in.
    ///
    /// # Errors
    /// The device is not available or has no input.
    pub fn input_formats(&self) -> Result<Vec<DeviceFormat>, StreamingError> {
        Ok(formats(self.0.supported_input_configs()?))
    }

    /// The formats the device plays.
    ///
    /// # Errors
    /// The device is not available or has no output.
    pub fn output_formats(&self) -> Result<Vec<DeviceFormat>, StreamingError> {
        Ok(formats(self.0.supported_output_configs()?))
    }
}

impl From<cpal::Device> for AudioDevice {
    fn from(device: cpal::Device) -> Self {
        Self(device)
    }
}

/// The distinct formats with a sample type this crate converts.
fn formats(ranges: impl Iterator<Item = SupportedStreamConfigRange>) -> Vec<DeviceFormat> {
    let mut found = Vec::new();
    for range in ranges.filter(|r| is_pcm(r.sample_format())) {
        let format = DeviceFormat {
            channels: range.channels(),
            min_sample_rate: range.min_sample_rate(),
            max_sample_rate: range.max_sample_rate(),
        };
        if !found.contains(&format) {
            found.push(format);
        }
    }
    found
}

fn is_pcm(format: SampleFormat) -> bool {
    !matches!(
        format,
        SampleFormat::DsdU8 | SampleFormat::DsdU16 | SampleFormat::DsdU32
    )
}

/// The device configuration that matches `options`.
pub(crate) fn choose(
    device: &cpal::Device,
    input: bool,
    options: &DeviceOptions,
) -> Result<SupportedStreamConfig, StreamingError> {
    let default = if input {
        device.default_input_config()?
    } else {
        device.default_output_config()?
    };
    let ranges: Vec<_> = if options.sample_rate.is_none() && options.channels.is_none() {
        Vec::new()
    } else if input {
        device.supported_input_configs()?.collect()
    } else {
        device.supported_output_configs()?.collect()
    };
    choose_from(default, ranges, options)
}

fn choose_from(
    default: SupportedStreamConfig,
    ranges: Vec<SupportedStreamConfigRange>,
    options: &DeviceOptions,
) -> Result<SupportedStreamConfig, StreamingError> {
    let rate = options.sample_rate.unwrap_or(default.sample_rate());
    let channels = options.channels.unwrap_or(default.channels());
    if rate == default.sample_rate() && channels == default.channels() {
        return Ok(default);
    }
    ranges
        .into_iter()
        .filter(|r| r.channels() == channels && is_pcm(r.sample_format()))
        .filter(|r| r.contains_rate(rate))
        .max_by(|a, b| a.cmp_default_heuristics(b))
        .and_then(|r| r.try_with_sample_rate(rate))
        .ok_or_else(|| {
            StreamingError::Unsupported(format!(
                "the device has no format with {channels} channels at {rate} Hz"
            ))
        })
}

#[cfg(test)]
mod tests {
    use super::*;
    use cpal::SupportedBufferSize::Unknown;

    fn pick(options: DeviceOptions) -> Result<SupportedStreamConfig, StreamingError> {
        let range = |channels, format| {
            SupportedStreamConfigRange::new(channels, 8_000, 96_000, Unknown, format)
        };
        choose_from(
            SupportedStreamConfig::new(2, 48_000, Unknown, SampleFormat::I16),
            vec![
                range(2, SampleFormat::I16),
                range(2, SampleFormat::F32),
                range(1, SampleFormat::DsdU8),
                range(6, SampleFormat::I32),
            ],
            &options,
        )
    }

    #[test]
    fn options_choose_the_format() {
        let default = pick(DeviceOptions::new()).unwrap();
        assert_eq!(default.sample_format(), SampleFormat::I16);

        let other = pick(DeviceOptions::new().sample_rate(44_100)).unwrap();
        assert_eq!((other.channels(), other.sample_rate()), (2, 44_100));
        assert_eq!(other.sample_format(), SampleFormat::F32);

        let six = pick(DeviceOptions::new().channels(6)).unwrap();
        assert_eq!((six.channels(), six.sample_rate()), (6, 48_000));

        for bad in [
            DeviceOptions::new().channels(1),
            DeviceOptions::new().channels(0),
            DeviceOptions::new().sample_rate(0),
            DeviceOptions::new().sample_rate(192_000),
        ] {
            assert!(
                matches!(pick(bad), Err(StreamingError::Unsupported(_))),
                "{bad:?}"
            );
        }
    }
}
