//! Device tests that run where ALSA's `null` device is present, and pass elsewhere.
#![allow(
    clippy::unwrap_used,
    clippy::expect_used,
    clippy::panic,
    clippy::unreachable,
    clippy::todo,
    clippy::unimplemented,
    reason = "tests may unwrap and panic"
)]
#![cfg(all(feature = "device", target_os = "linux"))]

use std::num::{NonZeroU32, NonZeroUsize};
use std::time::Duration;

use audio_samples::AudioSamples;
use audio_samples_streaming::{
    AudioDevice, AudioSink, AudioStream, DeviceCapture, DeviceOptions, DevicePlayback,
    StreamingError,
};

fn null() -> Option<AudioDevice> {
    AudioDevice::from_id("alsa:null").ok()
}

fn chunk(channels: u32, rate: u32) -> AudioSamples<'static, f32> {
    AudioSamples::zeros_multi_channel(
        NonZeroU32::new(channels).unwrap(),
        NonZeroUsize::new(512).unwrap(),
        NonZeroU32::new(rate).unwrap(),
    )
}

#[test]
fn a_device_opens_in_the_chosen_format() {
    let Some(device) = null() else { return };
    assert_eq!(device.id().unwrap(), "alsa:null");
    let options = DeviceOptions::new().sample_rate(22_050).channels(1);
    if let Ok(mut out) = DevicePlayback::open(&device, &options) {
        assert_eq!((out.sample_rate(), out.channels()), (22_050, 1));
        out.write_chunk(&chunk(1, 22_050)).unwrap();
    }
    if let Ok(mut input) = DeviceCapture::open(&device, &options) {
        assert_eq!((input.sample_rate(), input.channels()), (22_050, 1));
        input.fill_chunk(&mut chunk(1, 22_050)).unwrap();
    }
}

#[test]
fn an_absurd_rate_is_an_error() {
    let Some(device) = null() else { return };
    let options = DeviceOptions::new()
        .sample_rate(u32::MAX)
        .latency(Duration::from_secs(1));
    assert!(DevicePlayback::open(&device, &options).is_err());
    assert!(DeviceCapture::open(&device, &options).is_err());
}

#[test]
fn unknown_ids_are_errors() {
    for id in ["", "alsa", "nowhere:thing", "alsa:no such device"] {
        assert!(
            matches!(AudioDevice::from_id(id), Err(StreamingError::Device(_))),
            "{id:?}"
        );
    }
}
