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
//! | [`MemoryStream`] | source | |
//! | [`Generator`] | source | |
//! | [`Tee`] | sink to several sinks | |
#![cfg_attr(
    any(feature = "wav", feature = "flac", feature = "aiff", feature = "opus"),
    doc = "| [`FileStream`] | source | `wav`, `flac`, `aiff` or `opus` |"
)]
#![cfg_attr(
    not(any(feature = "wav", feature = "flac", feature = "aiff", feature = "opus")),
    doc = "| `FileStream` | source | `wav`, `flac`, `aiff` or `opus` |"
)]
#![cfg_attr(
    any(feature = "wav", feature = "flac", feature = "opus"),
    doc = "| [`FileSink`] | sink | `wav`, `flac` or `opus` |"
)]
#![cfg_attr(
    not(any(feature = "wav", feature = "flac", feature = "opus")),
    doc = "| `FileSink` | sink | `wav`, `flac` or `opus` |"
)]
#![cfg_attr(feature = "wav", doc = "| [`WavFileStream`] | source | `wav` |")]
#![cfg_attr(not(feature = "wav"), doc = "| `WavFileStream` | source | `wav` |")]
#![cfg_attr(feature = "wav", doc = "| [`WavFileSink`] | sink | `wav` |")]
#![cfg_attr(not(feature = "wav"), doc = "| `WavFileSink` | sink | `wav` |")]
#![cfg_attr(
    feature = "wav",
    doc = "| [`WavPipeSink`] | sink that does not seek | `wav` |"
)]
#![cfg_attr(
    not(feature = "wav"),
    doc = "| `WavPipeSink` | sink that does not seek | `wav` |"
)]
#![cfg_attr(feature = "flac", doc = "| [`FlacFileStream`] | source | `flac` |")]
#![cfg_attr(not(feature = "flac"), doc = "| `FlacFileStream` | source | `flac` |")]
#![cfg_attr(feature = "flac", doc = "| [`FlacFileSink`] | sink | `flac` |")]
#![cfg_attr(not(feature = "flac"), doc = "| `FlacFileSink` | sink | `flac` |")]
#![cfg_attr(feature = "opus", doc = "| [`OpusFileStream`] | source | `opus` |")]
#![cfg_attr(not(feature = "opus"), doc = "| `OpusFileStream` | source | `opus` |")]
#![cfg_attr(feature = "opus", doc = "| [`OpusFileSink`] | sink | `opus` |")]
#![cfg_attr(not(feature = "opus"), doc = "| `OpusFileSink` | sink | `opus` |")]
#![cfg_attr(
    feature = "resampling",
    doc = "| [`ResampledStream`] | source adapter | `resampling` |"
)]
#![cfg_attr(
    not(feature = "resampling"),
    doc = "| `ResampledStream` | source adapter | `resampling` |"
)]
#![cfg_attr(
    feature = "filter",
    doc = "| [`Filtered`] | source adapter | `filter` |"
)]
#![cfg_attr(
    not(feature = "filter"),
    doc = "| `Filtered` | source adapter | `filter` |"
)]
#![cfg_attr(feature = "aiff", doc = "| [`AiffFileStream`] | source | `aiff` |")]
#![cfg_attr(not(feature = "aiff"), doc = "| `AiffFileStream` | source | `aiff` |")]
#![cfg_attr(feature = "device", doc = "| [`DeviceCapture`] | source | `device` |")]
#![cfg_attr(
    not(feature = "device"),
    doc = "| `DeviceCapture` | source | `device` |"
)]
#![cfg_attr(feature = "device", doc = "| [`DevicePlayback`] | sink | `device` |")]
#![cfg_attr(
    not(feature = "device"),
    doc = "| `DevicePlayback` | sink | `device` |"
)]
#![cfg_attr(
    feature = "rodio",
    doc = "| [`RodioSource`] | source adapter | `rodio` |"
)]
#![cfg_attr(
    not(feature = "rodio"),
    doc = "| `RodioSource` | source adapter | `rodio` |"
)]
#![cfg_attr(
    feature = "async",
    doc = "| [`AsyncAudioStream`] | stream adapter | `async` |"
)]
#![cfg_attr(
    not(feature = "async"),
    doc = "| `AsyncAudioStream` | stream adapter | `async` |"
)]
#![cfg_attr(
    feature = "async",
    doc = "| [`AsyncAudioSink`] | sink adapter | `async` |"
)]
#![cfg_attr(
    not(feature = "async"),
    doc = "| `AsyncAudioSink` | sink adapter | `async` |"
)]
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
#[cfg(any(feature = "wav", feature = "flac", feature = "aiff", feature = "opus"))]
pub mod file;
/// IIR filters that keep their state between chunks.
#[cfg(feature = "filter")]
pub mod filter;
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
#[cfg(any(feature = "wav", feature = "flac", feature = "opus"))]
pub use file::FileSink;
#[cfg(any(feature = "wav", feature = "flac", feature = "aiff", feature = "opus"))]
pub use file::{FileStream, open};
pub use format::AudioFormat;
pub use sinks::Tee;
pub use sources::{Generator, MemoryStream};
pub use stop::StopHandle;
pub use traits::{AudioSink, AudioStream};

#[cfg(feature = "resampling")]
pub use audio_samples::operations::types::ResamplingQuality;
#[cfg(feature = "filter")]
pub use filter::{ChunkFilter, Filtered};
#[cfg(feature = "resampling")]
pub use resample::ResampledStream;
#[cfg(feature = "flac")]
pub use sinks::FlacFileSink;
#[cfg(feature = "opus")]
pub use sinks::OpusFileSink;
#[cfg(feature = "wav")]
pub use sinks::{WavFileSink, WavPipeSink};
#[cfg(feature = "aiff")]
pub use sources::AiffFileStream;
#[cfg(feature = "flac")]
pub use sources::FlacFileStream;
#[cfg(feature = "opus")]
pub use sources::OpusFileStream;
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
    feature = "async",
    feature = "filter"
))]
#[doc = include_str!("../README.md")]
struct Readme;
