//! State shared by an async adapter and the thread that does its blocking work.

use std::any::Any;
use std::sync::{Condvar, Mutex, MutexGuard};
use std::task::{Context, Poll, Waker};

use crate::error::StreamingError;

/// The lock is held only to move values, never during I/O, a wake or a drop of user values.
pub(crate) struct Shared<S> {
    inner: Mutex<Inner<S>>,
    work: Condvar,
}

struct Inner<S> {
    state: S,
    /// The task that waits.
    waker: Option<Waker>,
    /// The worker waits, so it needs a notification.
    idle: bool,
}

impl<S> Shared<S> {
    pub(crate) fn new(state: S) -> Self {
        Self {
            inner: Mutex::new(Inner {
                state,
                waker: None,
                idle: false,
            }),
            work: Condvar::new(),
        }
    }

    fn lock(&self) -> MutexGuard<'_, Inner<S>> {
        self.inner.lock().unwrap_or_else(|e| e.into_inner())
    }

    /// From the async side: change the state and wake the worker.
    pub(crate) fn tell_worker<R>(&self, change: impl FnOnce(&mut S) -> R) -> R {
        let mut inner = self.lock();
        let result = change(&mut inner.state);
        let idle = inner.idle;
        drop(inner);
        if idle {
            self.work.notify_one();
        }
        result
    }

    /// From the async side: look at the state, and have the task woken if it is not ready.
    pub(crate) fn poll<R>(
        &self,
        cx: &mut Context<'_>,
        check: impl FnOnce(&mut S) -> Poll<R>,
    ) -> Poll<R> {
        let mut waker = Some(cx.waker().clone());
        let mut inner = self.lock();
        let result = check(&mut inner.state);
        if result.is_pending() {
            std::mem::swap(&mut inner.waker, &mut waker);
        }
        let idle = inner.idle;
        drop(inner);
        // The replaced waker is dropped here, outside the lock.
        drop(waker);
        if result.is_ready() && idle {
            self.work.notify_one();
        }
        result
    }

    /// From the worker: change the state and wake the task.
    pub(crate) fn tell_task<R>(&self, change: impl FnOnce(&mut S) -> R) -> R {
        let mut inner = self.lock();
        let result = change(&mut inner.state);
        let waker = inner.waker.take();
        drop(inner);
        if let Some(waker) = waker {
            waker.wake();
        }
        result
    }

    /// From the worker: wait until `next` gives something to do.
    pub(crate) fn wait<R>(&self, mut next: impl FnMut(&mut S) -> Option<R>) -> R {
        let mut inner = self.lock();
        loop {
            if let Some(result) = next(&mut inner.state) {
                return result;
            }
            inner.idle = true;
            inner = self.work.wait(inner).unwrap_or_else(|e| e.into_inner());
            inner.idle = false;
        }
    }
}

/// The error for a panic caught on the worker.
pub(crate) fn panicked(payload: Box<dyn Any + Send>) -> StreamingError {
    let text = payload
        .downcast_ref::<&str>()
        .map(|s| (*s).to_owned())
        .or_else(|| payload.downcast_ref::<String>().cloned())
        .unwrap_or_else(|| "unknown panic".to_owned());
    // Dropping a payload can itself panic.
    std::mem::forget(payload);
    StreamingError::WorkerPanicked(text)
}
