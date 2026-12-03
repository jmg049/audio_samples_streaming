#[cfg(feature = "device")]
/// Audio devices.
pub mod device;
/// FLAC.
#[cfg(feature = "flac")]
pub mod flac;
/// One sink that writes to several.
pub mod tee;
#[cfg(feature = "wav")]
/// WAV.
pub mod wav;

#[cfg(feature = "device")]
pub use device::DevicePlayback;
#[cfg(feature = "flac")]
pub use flac::FlacFileSink;
pub use tee::Tee;
#[cfg(feature = "wav")]
pub use wav::{WavFileSink, WavPipeSink};
