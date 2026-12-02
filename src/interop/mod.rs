#[cfg(feature = "async")]
/// Async streams.
pub mod async_stream;
#[cfg(feature = "rodio")]
/// rodio.
pub mod rodio;

#[cfg(feature = "async")]
pub use async_stream::AsyncAudioStream;
#[cfg(feature = "rodio")]
pub use rodio::{RodioErrors, RodioSource};
