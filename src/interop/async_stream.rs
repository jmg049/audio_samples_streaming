use std::collections::VecDeque;
use std::future::poll_fn;
use std::num::NonZeroUsize;
use std::panic::{AssertUnwindSafe, catch_unwind};
use std::pin::Pin;
use std::sync::Arc;
use std::task::{Context, Poll};

use audio_samples::AudioSamples;
use audio_samples::traits::StandardSample;
use futures_core::Stream;

use super::chunk::{AudioChunk, Pool};
use super::worker::{Shared, panicked};
use crate::adapters::fill_exact;
use crate::error::{StreamingError, StreamingResult};
use crate::format::AudioFormat;
use crate::stop::StopHandle;
use crate::traits::AudioStream;

/// Chunks read ahead, unless the caller says. Fewer thread switches than with a short queue, and
/// no delay: a live source is read ahead only by what has already arrived.
const QUEUE: NonZeroUsize = NonZeroUsize::MIN.saturating_add(7);

struct State<T: StandardSample + 'static> {
    queue: VecDeque<StreamingResult<AudioChunk<T>>>,
    /// Nothing more will be queued.
    ended: bool,
    stopped: bool,
    /// The source has been dropped.
    gone: bool,
}

/// A source as a [`futures_core::Stream`] that does not block the async runtime.
///
/// A thread reads the source ahead of the stream, a few chunks at a time, and waits when the
/// queue is full. It works on any async runtime.
///
/// The stream yields each chunk, then ends. An error is yielded after the chunks read before it,
/// and ends the stream. A panic in the source is an error too, unless the program aborts on panic.
///
/// Dropping the stream stops a device at once. Any other source finishes the read it is in, on its
/// own thread. Dropping the future of one `next` call loses nothing.
#[must_use = "a stream reads nothing for you until it is polled"]
pub struct AsyncAudioStream<T: StandardSample + 'static> {
    shared: Arc<Shared<State<T>>>,
    stop: Option<StopHandle>,
}

impl<T: StandardSample + 'static> AsyncAudioStream<T> {
    /// Read `stream` in chunks shaped like `buffer`.
    ///
    /// # Errors
    /// A thread cannot be started.
    pub fn new<S>(stream: S, buffer: AudioSamples<'static, T>) -> StreamingResult<Self>
    where
        S: AudioStream<Sample = T> + Send + 'static,
    {
        Self::with_queue(stream, buffer, QUEUE)
    }

    /// Read `stream` in chunks of `frames` frames.
    ///
    /// # Errors
    /// A thread cannot be started.
    pub fn with_chunk<S>(stream: S, frames: NonZeroUsize) -> StreamingResult<Self>
    where
        S: AudioStream<Sample = T> + Send + 'static,
    {
        let buffer = stream.buffer(frames);
        Self::new(stream, buffer)
    }

    /// As [`new`](Self::new), reading up to `chunks` chunks ahead.
    ///
    /// # Errors
    /// A thread cannot be started.
    pub fn with_queue<S>(
        stream: S,
        buffer: AudioSamples<'static, T>,
        chunks: NonZeroUsize,
    ) -> StreamingResult<Self>
    where
        S: AudioStream<Sample = T> + Send + 'static,
    {
        let shared = Arc::new(Shared::new(State {
            queue: VecDeque::new(),
            ended: false,
            stopped: false,
            gone: false,
        }));
        let stop = stream.stop_handle();
        let pool = Pool::new(buffer, chunks.get().saturating_add(2));
        let worker = Arc::clone(&shared);
        std::thread::Builder::new()
            .name("audio-read".into())
            .spawn(move || work(stream, &worker, &pool, chunks.get()))?;
        Ok(Self { shared, stop })
    }

    /// Stop reading, and wait until the source has been dropped.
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
}

impl<T: StandardSample + 'static> Drop for AsyncAudioStream<T> {
    fn drop(&mut self) {
        self.cancel();
    }
}

impl<T: StandardSample + 'static> Stream for AsyncAudioStream<T> {
    type Item = StreamingResult<AudioChunk<T>>;

    fn poll_next(self: Pin<&mut Self>, cx: &mut Context<'_>) -> Poll<Option<Self::Item>> {
        self.shared.poll(cx, |s| match s.queue.pop_front() {
            Some(item) => Poll::Ready(Some(item)),
            None if s.ended => Poll::Ready(None),
            None => Poll::Pending,
        })
    }
}

fn work<S, T>(mut source: S, shared: &Shared<State<T>>, pool: &Arc<Pool<T>>, depth: usize)
where
    S: AudioStream<Sample = T>,
    T: StandardSample + 'static,
{
    let result = catch_unwind(AssertUnwindSafe(|| read(&mut source, shared, pool, depth)));
    let error = result.unwrap_or_else(|p| Err(panicked(p))).err();
    shared.tell_task(|s| {
        if let Some(error) = error.filter(|_| !s.stopped) {
            s.queue.push_back(Err(error));
        }
        s.ended = true;
    });
    // Dropping a device waits for its callback, so it happens on this thread.
    let _ = catch_unwind(AssertUnwindSafe(|| drop(source))).map_err(panicked);
    shared.tell_task(|s| s.gone = true);
}

fn read<S, T>(
    source: &mut S,
    shared: &Shared<State<T>>,
    pool: &Arc<Pool<T>>,
    depth: usize,
) -> StreamingResult<()>
where
    S: AudioStream<Sample = T>,
    T: StandardSample + 'static,
{
    loop {
        let stopped = shared.wait(|s| {
            if s.stopped {
                Some(true)
            } else if s.queue.len() < depth {
                Some(false)
            } else {
                None
            }
        });
        if stopped {
            return Ok(());
        }
        let mut buffer = pool.take();
        if fill_exact(source, &mut buffer)?.is_none() {
            return Ok(());
        }
        if AudioFormat::of(&buffer) != pool.format() {
            return Err(StreamingError::FormatMismatch(
                "the source changed format part-way".into(),
            ));
        }
        let chunk = AudioChunk::pooled(buffer, pool);
        let unwanted = shared.tell_task(|s| {
            if s.stopped {
                return Some(chunk);
            }
            s.queue.push_back(Ok(chunk));
            None
        });
        drop(unwanted);
    }
}
