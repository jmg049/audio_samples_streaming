use std::sync::Arc;
use std::sync::atomic::{AtomicBool, Ordering};

/// Stops a source or sink that is waiting, from another thread. A stop is permanent.
#[derive(Debug, Clone, Default)]
pub struct StopHandle(Arc<AtomicBool>);

impl StopHandle {
    /// A handle that has not been stopped.
    pub fn new() -> Self {
        Self::default()
    }

    /// Ask the source or sink to stop. Its waiting call returns
    /// [`StreamingError::Stopped`](crate::StreamingError::Stopped).
    pub fn stop(&self) {
        self.0.store(true, Ordering::Release);
    }

    /// Whether [`stop`](Self::stop) has been called.
    pub fn is_stopped(&self) -> bool {
        self.0.load(Ordering::Acquire)
    }
}
