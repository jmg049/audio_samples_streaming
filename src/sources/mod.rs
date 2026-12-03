#[cfg(feature = "aiff")]
/// AIFF.
pub mod aiff;
#[cfg(feature = "device")]
/// Audio devices.
pub mod device;
#[cfg(feature = "flac")]
/// FLAC.
pub mod flac;
/// Audio made by a function.
pub mod generator;
/// Audio in memory.
pub mod memory;
#[cfg(feature = "wav")]
/// WAV.
pub mod wav;

#[cfg(feature = "aiff")]
pub use aiff::AiffFileStream;
#[cfg(feature = "device")]
pub use device::DeviceCapture;
#[cfg(feature = "flac")]
pub use flac::FlacFileStream;
pub use generator::Generator;
pub use memory::MemoryStream;
#[cfg(feature = "wav")]
pub use wav::WavFileStream;

#[cfg(any(feature = "wav", feature = "aiff"))]
mod full_read;
