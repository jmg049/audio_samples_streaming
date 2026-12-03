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
#[cfg(feature = "opus")]
/// Ogg Opus.
pub mod opus;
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
#[cfg(feature = "opus")]
pub use opus::OpusFileStream;
#[cfg(feature = "wav")]
pub use wav::WavFileStream;

/// The format a file's header gives, or an error if it gives a rate or channel count of zero.
#[cfg(any(feature = "wav", feature = "flac", feature = "aiff", feature = "opus"))]
fn file_format(
    sample_rate: u32,
    channels: u16,
) -> Result<crate::AudioFormat, audio_samples_io::error::AudioIOError> {
    crate::AudioFormat::new(sample_rate, u32::from(channels)).map_err(|e| {
        audio_samples_io::error::AudioIOError::corrupted_data_simple(
            "Invalid audio format",
            e.to_string(),
        )
    })
}
