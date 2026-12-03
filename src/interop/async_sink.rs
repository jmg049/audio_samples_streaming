use std::collections::VecDeque;
use std::future::{Future, poll_fn};
use std::num::NonZeroUsize;
use std::panic::{AssertUnwindSafe, catch_unwind};
use std::pin::Pin;
use std::sync::Arc;
use std::task::{Context, Poll};

use audio_samples::traits::StandardSample;
use futures_sink::Sink;

use super::chunk::AudioChunk;
use super::worker::{Shared, panicked};
use crate::error::{StreamingError, StreamingResult};
use crate::stop::StopHandle;
use crate::traits::AudioSink;

const QUEUE: NonZeroUsize = NonZeroUsize::MIN.saturating_add(1);

struct State<T: StandardSample + 'static> {
    queue: VecDeque<AudioChunk<T>>,
    /// The worker is writing a chunk.
    writing: bool,
    drains_wanted: u64,
    drains_done: u64,
    close: bool,
    stopped: bool,
    /// The sink was finalized without error.
    finalized: bool,
    /// An error nobody has seen.
    error: Option<StreamingError>,
    /// The worker has dropped the sink.
    gone: bool,
}

impl<T: StandardSample + 'static> State<T> {
    /// The error for using the sink, if it can no longer be used.
    fn check(&mut self) -> StreamingResult<()> {
        match self.error.take() {
            Some(e) => Err(e),
            None if self.close || self.stopped || self.gone => Err(StreamingError::Closed),
            None => Ok(()),
        }
    }

    fn closed(&mut self) -> Poll<StreamingResult<()>> {
        if let Some(e) = self.error.take() {
            Poll::Ready(Err(e))
        } else if self.finalized {
            Poll::Ready(Ok(()))
        } else if self.gone {
            Poll::Ready(Err(StreamingError::Closed))
        } else {
            Poll::Pending
        }
    }
}

enum Job<T: StandardSample + 'static> {
    Write(AudioChunk<T>),
    Drain(u64),
    Finalize,
    Stop,
}

/// A sink that does not block the async runtime.
///
/// A thread writes the chunks given to it. It works on any async runtime, and as a
/// [`futures_sink::Sink`], so an [`AsyncAudioStream`](crate::AsyncAudioStream) can be forwarded
/// to it.
///
/// Call [`finalize`](Self::finalize), or close it, when done. Dropping it without doing so throws
/// away the audio not yet written and does not finalize the sink, which leaves a WAV file
/// unreadable. A future of [`write_chunk`](Self::write_chunk) that is dropped before it finishes
/// loses its chunk.
///
/// The first error is returned by the next call, and later calls return
/// [`StreamingError::Closed`]. After an error the sink is dropped without being finalized.
///
/// Flushing it as a `Sink` waits until the chunks have been written to the sink. It does not wait
/// until a device has played them; [`drain`](Self::drain) does.
#[must_use = "a sink that is dropped without `finalize` throws audio away"]
pub struct AsyncAudioSink<T: StandardSample + 'static> {
    shared: Arc<Shared<State<T>>>,
    stop: Option<StopHandle>,
    depth: usize,
}

impl<T: StandardSample + 'static> AsyncAudioSink<T> {
    /// Write to `sink`.
    ///
    /// # Errors
    /// A thread cannot be started.
    pub fn new<K>(sink: K) -> StreamingResult<Self>
    where
        K: AudioSink<Sample = T> + Send + 'static,
    {
        Self::with_queue(sink, QUEUE)
    }

    /// Write to `sink`, with room for `chunks` chunks to wait.
    ///
    /// # Errors
    /// A thread cannot be started.
    pub fn with_queue<K>(sink: K, chunks: NonZeroUsize) -> StreamingResult<Self>
    where
        K: AudioSink<Sample = T> + Send + 'static,
    {
        let shared = Arc::new(Shared::new(State {
            queue: VecDeque::new(),
            writing: false,
            drains_wanted: 0,
            drains_done: 0,
            close: false,
            stopped: false,
            finalized: false,
            error: None,
            gone: false,
        }));
        let stop = sink.stop_handle();
        let worker = Arc::clone(&shared);
        std::thread::Builder::new()
            .name("audio-write".into())
            .spawn(move || work(sink, &worker))?;
        Ok(Self {
            shared,
            stop,
            depth: chunks.get(),
        })
    }

    /// Queue a chunk, waiting for room.
    ///
    /// # Errors
    /// An earlier chunk could not be written, or the sink is closed.
    pub async fn write_chunk(&mut self, chunk: impl Into<AudioChunk<T>>) -> StreamingResult<()> {
        let chunk = chunk.into();
        poll_fn(|cx| self.poll_room(cx)).await?;
        self.send(chunk)
    }

    /// Wait until everything queued is written and the sink is flushed. For a device, that is
    /// when it has been heard.
    ///
    /// # Errors
    /// Writing or flushing failed, or the sink is closed.
    pub async fn drain(&mut self) -> StreamingResult<()> {
        let ticket = self.shared.tell_worker(|s| {
            s.check()?;
            s.drains_wanted += 1;
            Ok::<_, StreamingError>(s.drains_wanted)
        })?;
        poll_fn(|cx| {
            self.shared.poll(cx, |s| {
                if s.drains_done >= ticket {
                    return Poll::Ready(Ok(()));
                }
                match s.check() {
                    Ok(()) => Poll::Pending,
                    Err(e) => Poll::Ready(Err(e)),
                }
            })
        })
        .await
    }

    /// Write everything queued and finalize the sink.
    ///
    /// This starts at the call. Dropping the future does not stop it, but hides its error.
    ///
    /// # Errors
    /// Writing or finalizing failed.
    pub fn finalize(self) -> impl Future<Output = StreamingResult<()>> + Send + use<T> {
        let shared = Arc::clone(&self.shared);
        shared.tell_worker(|s| s.close = true);
        async move { poll_fn(|cx| shared.poll(cx, State::closed)).await }
    }

    /// Throw away what is queued, and wait until the sink has been dropped without being
    /// finalized.
    pub async fn stop(self) {
        self.cancel();
        poll_fn(|cx| {
            self.shared.poll(cx, |s| {
                if s.gone {
                    Poll::Ready(())
                } else {
                    Poll::Pending
                }
            })
        })
        .await;
    }

    fn cancel(&self) {
        let queued = self.shared.tell_worker(|s| {
            s.stopped = true;
            std::mem::take(&mut s.queue)
        });
        drop(queued);
        if let Some(stop) = &self.stop {
            stop.stop();
        }
    }

    fn poll_room(&self, cx: &mut Context<'_>) -> Poll<StreamingResult<()>> {
        self.shared.poll(cx, |s| match s.check() {
            Err(e) => Poll::Ready(Err(e)),
            Ok(()) if s.queue.len() < self.depth => Poll::Ready(Ok(())),
            Ok(()) => Poll::Pending,
        })
    }

    fn send(&self, chunk: AudioChunk<T>) -> StreamingResult<()> {
        let mut chunk = Some(chunk);
        // A chunk that is refused is dropped after the lock is released.
        self.shared.tell_worker(|s| {
            s.check()?;
            if s.queue.len() >= self.depth {
                return Err(StreamingError::Parameter(
                    "the sink has no room; wait until it is ready".into(),
                ));
            }
            s.queue.extend(chunk.take());
            Ok(())
        })
    }
}

impl<T: StandardSample + 'static> Drop for AsyncAudioSink<T> {
    fn drop(&mut self) {
        let closing = self.shared.tell_worker(|s| s.close);
        if !closing {
            self.cancel();
        }
    }
}

impl<T: StandardSample + 'static> Sink<AudioChunk<T>> for AsyncAudioSink<T> {
    type Error = StreamingError;

    fn poll_ready(self: Pin<&mut Self>, cx: &mut Context<'_>) -> Poll<StreamingResult<()>> {
        self.poll_room(cx)
    }

    fn start_send(self: Pin<&mut Self>, chunk: AudioChunk<T>) -> StreamingResult<()> {
        self.send(chunk)
    }

    fn poll_flush(self: Pin<&mut Self>, cx: &mut Context<'_>) -> Poll<StreamingResult<()>> {
        self.shared.poll(cx, |s| match s.check() {
            Err(e) => Poll::Ready(Err(e)),
            Ok(()) if s.queue.is_empty() && !s.writing => Poll::Ready(Ok(())),
            Ok(()) => Poll::Pending,
        })
    }

    fn poll_close(self: Pin<&mut Self>, cx: &mut Context<'_>) -> Poll<StreamingResult<()>> {
        self.shared.tell_worker(|s| s.close = true);
        self.shared.poll(cx, State::closed)
    }
}

fn work<K, T>(sink: K, shared: &Shared<State<T>>)
where
    K: AudioSink<Sample = T>,
    T: StandardSample + 'static,
{
    let mut sink = Some(sink);
    let result = catch_unwind(AssertUnwindSafe(|| write(&mut sink, shared)));
    let result = result.unwrap_or_else(|p| Err(panicked(p)));
    let queued = shared.tell_task(|s| {
        match result {
            Ok(finalized) => s.finalized = finalized,
            Err(e) if !s.stopped => s.error = Some(e),
            Err(_) => {}
        }
        s.writing = false;
        // Seen by `check` from here on.
        s.close = true;
        std::mem::take(&mut s.queue)
    });
    drop(queued);
    // Dropping a device waits for its callback, so it happens on this thread.
    let _ = catch_unwind(AssertUnwindSafe(|| drop(sink))).map_err(panicked);
    shared.tell_task(|s| s.gone = true);
}

/// Do the jobs given until the end. Returns whether the sink was finalized.
fn write<K, T>(sink: &mut Option<K>, shared: &Shared<State<T>>) -> StreamingResult<bool>
where
    K: AudioSink<Sample = T>,
    T: StandardSample + 'static,
{
    loop {
        let job = shared.wait(|s| {
            if s.stopped {
                Some(Job::Stop)
            } else if let Some(chunk) = s.queue.pop_front() {
                s.writing = true;
                Some(Job::Write(chunk))
            } else if s.drains_wanted > s.drains_done {
                Some(Job::Drain(s.drains_wanted))
            } else if s.close {
                Some(Job::Finalize)
            } else {
                None
            }
        });
        let Some(target) = sink.as_mut() else {
            return Ok(false);
        };
        match job {
            Job::Write(chunk) => {
                // There is room in the queue now.
                shared.tell_task(|_| ());
                target.write_chunk(&chunk).map_err(Into::into)?;
                drop(chunk);
                shared.tell_task(|s| s.writing = false);
            }
            Job::Drain(ticket) => {
                target.flush().map_err(Into::into)?;
                shared.tell_task(|s| s.drains_done = ticket);
            }
            Job::Finalize => {
                if let Some(sink) = sink.take() {
                    sink.finalize().map_err(Into::into)?;
                }
                return Ok(true);
            }
            Job::Stop => return Ok(false),
        }
    }
}
