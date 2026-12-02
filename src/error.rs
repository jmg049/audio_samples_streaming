use thiserror::Error;

/// All errors that can be produced by streaming operations.
#[derive(Debug, Error)]
#[non_exhaustive]
pub enum StreamingError {
    /// An underlying I/O error from the OS or file system.
    #[error(transparent)]
    Io(#[from] std::io::Error),

    /// An error from the `audio_samples` crate (e.g. shape mismatch, SIMD conversion failure).
    #[error(transparent)]
    AudioSamples(#[from] audio_samples::AudioSampleError),

    /// An error from the `audio_samples_io` crate (e.g. malformed WAV header, unsupported codec).
    #[error(transparent)]
    AudioIO(#[from] audio_samples_io::AudioIOError),

    /// There was no audio to read. A source at its end returns `Ok(None)` instead.
    #[error("stream exhausted")]
    Exhausted,

    /// The source and sink disagree on sample rate, channel count, or bit depth.
    #[error("format mismatch: {0}")]
    FormatMismatch(String),

    /// A requested feature or sample format is not supported by this implementation.
    ///
    /// Common cause: a cpal device reports a native format (e.g. `F64`) that has no
    /// conversion path in this crate.
    #[error("unsupported: {0}")]
    Unsupported(String),

    /// A construction or configuration parameter was invalid.
    ///
    /// Common causes: no default input/output device, device open failure, ring buffer
    /// size of zero, a source reporting a frame count its buffer cannot hold.
    #[error("parameter error: {0}")]
    Parameter(String),

    /// The source or sink was told to stop.
    #[error("stopped")]
    Stopped,

    /// The async sink was closed, stopped or failed earlier.
    #[cfg(feature = "async")]
    #[error("the sink is closed")]
    Closed,

    /// The source or sink panicked on its worker thread.
    #[cfg(feature = "async")]
    #[error("panic on the worker thread: {0}")]
    WorkerPanicked(String),

    /// An error from the audio device.
    #[cfg(feature = "device")]
    #[error("device error: {0}")]
    Device(#[from] cpal::Error),

    /// The device stopped moving audio for this long.
    #[cfg(feature = "device")]
    #[error("device moved no audio for {0:?}")]
    DeviceStalled(std::time::Duration),

    /// The call would wait for audio to move, but the device is paused.
    #[cfg(feature = "device")]
    #[error("device is paused")]
    DevicePaused,
}

/// A result with [`StreamingError`].
pub type StreamingResult<T> = Result<T, StreamingError>;
