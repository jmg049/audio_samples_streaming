use std::sync::Arc;
use std::sync::atomic::{AtomicBool, Ordering};

/// Stops a source or sink that is waiting, from another thread. A stop is permanent.
///
/// [`all`](Self::all) makes one handle that stops several sources or sinks at once.
#[derive(Debug, Clone, Default)]
pub struct StopHandle(Inner);

#[derive(Debug, Clone)]
enum Inner {
    One(Arc<AtomicBool>),
    Many(Arc<[StopHandle]>),
}

impl Default for Inner {
    fn default() -> Self {
        Self::One(Arc::default())
    }
}

impl StopHandle {
    /// A handle that has not been stopped.
    pub fn new() -> Self {
        Self::default()
    }

    /// One handle that stops every source or sink that `handles` stop.
    ///
    /// ```
    /// use audio_samples_streaming::StopHandle;
    ///
    /// let (a, b) = (StopHandle::new(), StopHandle::new());
    /// let both = StopHandle::all([a.clone(), b.clone()]);
    /// both.stop();
    /// assert!(a.is_stopped() && b.is_stopped() && both.is_stopped());
    /// ```
    pub fn all(handles: impl IntoIterator<Item = StopHandle>) -> Self {
        Self(Inner::Many(handles.into_iter().collect()))
    }

    /// Ask the source or sink to stop. Its waiting call returns
    /// [`StreamingError::Stopped`](crate::StreamingError::Stopped).
    pub fn stop(&self) {
        match &self.0 {
            Inner::One(flag) => flag.store(true, Ordering::Release),
            Inner::Many(handles) => handles.iter().for_each(StopHandle::stop),
        }
    }

    /// Whether [`stop`](Self::stop) has been called. For a handle made by
    /// [`all`](Self::all), whether every handle in it is stopped.
    pub fn is_stopped(&self) -> bool {
        match &self.0 {
            Inner::One(flag) => flag.load(Ordering::Acquire),
            Inner::Many(handles) => handles.iter().all(StopHandle::is_stopped),
        }
    }
}
