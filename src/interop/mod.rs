/// Async sinks.
#[cfg(feature = "async")]
pub mod async_sink;
#[cfg(feature = "async")]
/// Async streams.
pub mod async_stream;
/// Chunks of an async stream.
#[cfg(feature = "async")]
pub mod chunk;
#[cfg(feature = "rodio")]
/// rodio.
pub mod rodio;
#[cfg(feature = "async")]
mod worker;

#[cfg(feature = "async")]
pub use async_sink::AsyncAudioSink;
#[cfg(feature = "async")]
pub use async_stream::AsyncAudioStream;
#[cfg(feature = "async")]
pub use chunk::AudioChunk;
#[cfg(feature = "rodio")]
pub use rodio::{RodioErrors, RodioSource};
