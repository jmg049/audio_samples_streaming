#[cfg(feature = "device")]
/// Audio devices.
pub mod device;
/// FLAC.
#[cfg(feature = "flac")]
pub mod flac;
/// Ogg Opus.
#[cfg(feature = "opus")]
pub mod opus;
/// One sink that writes to several.
pub mod tee;
#[cfg(feature = "wav")]
/// WAV.
pub mod wav;

#[cfg(feature = "device")]
pub use device::DevicePlayback;
#[cfg(feature = "flac")]
pub use flac::FlacFileSink;
#[cfg(feature = "opus")]
pub use opus::OpusFileSink;
pub use tee::Tee;
#[cfg(feature = "wav")]
pub use wav::{WavFileSink, WavPipeSink};
