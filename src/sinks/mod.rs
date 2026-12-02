#[cfg(feature = "device")]
/// Audio devices.
pub mod device;
/// FLAC.
#[cfg(feature = "flac")]
pub mod flac;
#[cfg(feature = "wav")]
/// WAV.
pub mod wav;

#[cfg(feature = "device")]
pub use device::DevicePlayback;
#[cfg(feature = "flac")]
pub use flac::FlacFileSink;
#[cfg(feature = "wav")]
pub use wav::WavFileSink;
