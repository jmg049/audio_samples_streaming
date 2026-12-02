//! Chunk-based audio streaming for Rust.
//!
//! Two traits drive the whole crate:
//!
//! - [`AudioStream`] — pull source. [`fill_chunk`](AudioStream::fill_chunk) fills a
//!   pre-allocated [`AudioSamples`](audio_samples::AudioSamples) buffer and returns the
//!   frame count, or `None` when exhausted.
//! - [`AudioSink`] — push destination. [`write_chunk`](AudioSink::write_chunk) accepts the
//!   same buffer; [`finalize`](AudioSink::finalize) must be called when writing is complete.
//!
//! # Sources and sinks
//!
//! | Type | Direction | Feature |
//! |------|-----------|---------|
//! | [`FileStream`] | source | `wav`, `flac` or `aiff` |
//! | [`FileSink`] | sink | `wav` or `flac` |
//! | [`WavFileStream`] | source | `wav` |
//! | [`WavFileSink`] | sink | `wav` |
//! | [`FlacFileStream`] | source | `flac` |
//! | [`FlacFileSink`] | sink | `flac` |
//! | [`ResampledStream`] | source adapter | `resampling` |
//! | [`AiffFileStream`] | source | `aiff` |
//! | [`DeviceCapture`] | source | `device` |
//! | [`DevicePlayback`] | sink | `device` |
//! | [`RodioSource`] | source adapter | `rodio` |
//! | [`AsyncAudioStream`] | stream adapter | `async` |
//! | [`AsyncAudioSink`] | sink adapter | `async` |
//!
//! No features are enabled by default.
//!
//! # Quick start
//!
//! ```no_run
//! # #[cfg(all(feature = "wav", feature = "flac", feature = "device", feature = "resampling"))]
//! # fn main() -> audio_samples_streaming::StreamingResult<()> {
//! use std::time::Duration;
//! use audio_samples_streaming::{AudioStream, DeviceCapture, open};
//!
//! // Convert a file.
//! open("song.flac")?.resample(16_000)?.save("song.wav")?;
//!
//! // Play one, at half the volume.
//! open("song.wav")?
//!     .process(|chunk| {
//!         chunk.apply(|s| s * 0.5);
//!         Ok(())
//!     })
//!     .play()?;
//!
//! // Record ten seconds.
//! DeviceCapture::from_default_input(None)?
//!     .take(Duration::from_secs(10))
//!     .save("recording.wav")?;
//! # Ok(())
//! # }
//! # #[cfg(not(all(feature = "wav", feature = "flac", feature = "device", feature = "resampling")))]
//! # fn main() {}
//! ```
//!
//! For full control, call [`fill_chunk`](AudioStream::fill_chunk) and
//! [`write_chunk`](AudioSink::write_chunk) in a loop of your own.
//!
//! # Device I/O
//!
//! Enable the `device` feature for real-time capture and playback. Both types use a
//! lock-free ring buffer and condvar notification — no spin-sleep, no hot-path allocation.
//! Pass a [`Duration`](std::time::Duration) to request a specific callback period; `None`
//! uses the driver default.
//!
//! ```no_run
//! # #[cfg(feature = "device")] {
//! use std::time::Duration;
//! use audio_samples_streaming::{DeviceCapture, DevicePlayback};
//!
//! let capture  = DeviceCapture::from_default_input(Some(Duration::from_millis(5))).unwrap();
//! let playback = DevicePlayback::from_default_output(Some(Duration::from_millis(5))).unwrap();
//!
//! println!("Capture:  {} Hz  {} ch", capture.sample_rate(), capture.channels());
//! println!("Playback: {} Hz  {} ch", playback.sample_rate(), playback.channels());
//! # }
//! ```

#![cfg_attr(
    not(test),
    deny(clippy::unwrap_used, clippy::expect_used, clippy::panic)
)]
#![deny(clippy::undocumented_unsafe_blocks)]
#![warn(missing_docs)]

/// Sources made from other sources.
pub mod adapters;
/// Choosing a sound device.
#[cfg(feature = "device")]
pub mod devices;
/// Error types.
pub mod error;
/// Files of any supported type.
#[cfg(any(feature = "wav", feature = "flac", feature = "aiff"))]
pub mod file;
/// Sample rate and channel count.
pub mod format;
/// Adapters for rodio and async code.
pub mod interop;
/// Moves a whole source into a sink.
pub mod pipeline;
/// Sample-rate conversion of a source.
#[cfg(feature = "resampling")]
pub mod resample;
/// Sinks.
pub mod sinks;
/// Sources.
pub mod sources;
/// Stopping a source or sink from another thread.
pub mod stop;
/// The source and sink traits.
pub mod traits;

#[cfg(feature = "device")]
pub(crate) mod device;
#[cfg(feature = "device")]
pub(crate) mod ring;

pub use error::{StreamingError, StreamingResult};
#[cfg(any(feature = "wav", feature = "flac"))]
pub use file::FileSink;
#[cfg(any(feature = "wav", feature = "flac", feature = "aiff"))]
pub use file::{FileStream, open};
pub use format::AudioFormat;
pub use stop::StopHandle;
pub use traits::{AudioSink, AudioStream};

#[cfg(feature = "resampling")]
pub use audio_samples::operations::types::ResamplingQuality;
#[cfg(feature = "resampling")]
pub use resample::ResampledStream;
#[cfg(feature = "flac")]
pub use sinks::FlacFileSink;
#[cfg(feature = "wav")]
pub use sinks::WavFileSink;
#[cfg(feature = "aiff")]
pub use sources::AiffFileStream;
#[cfg(feature = "flac")]
pub use sources::FlacFileStream;
#[cfg(feature = "wav")]
pub use sources::WavFileStream;

#[cfg(feature = "device")]
pub use device::DeviceControl;
#[cfg(feature = "device")]
pub use devices::{AudioDevice, DeviceFormat, DeviceOptions};
#[cfg(feature = "device")]
pub use sinks::DevicePlayback;
#[cfg(feature = "device")]
pub use sources::DeviceCapture;

#[cfg(feature = "async")]
pub use interop::{AsyncAudioSink, AsyncAudioStream, AudioChunk};
#[cfg(feature = "rodio")]
pub use interop::{RodioErrors, RodioSource};

// Compiles the README's examples.
#[cfg(all(
    doctest,
    feature = "wav",
    feature = "flac",
    feature = "device",
    feature = "resampling",
    feature = "async"
))]
#[doc = include_str!("../README.md")]
struct Readme;
