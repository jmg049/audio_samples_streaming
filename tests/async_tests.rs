//! The async adapters never block the polling thread and lose nothing. A source or sink that
//! waits at a gate takes the place of a slow device.
#![allow(
    clippy::unwrap_used,
    clippy::expect_used,
    clippy::panic,
    clippy::unreachable,
    clippy::todo,
    clippy::unimplemented,
    reason = "tests may unwrap and panic"
)]
#![cfg(all(feature = "async", feature = "wav"))]

use std::io::Cursor;
use std::num::NonZeroUsize;
use std::pin::Pin;
use std::sync::atomic::{AtomicUsize, Ordering};
use std::sync::mpsc::{Receiver, Sender, channel};
use std::sync::{Arc, Mutex};
use std::task::{Context, Poll, Wake, Waker};
use std::thread::ThreadId;
use std::time::Duration;

use audio_samples::{AudioSamples, nzu};
use audio_samples_streaming::{
    AsyncAudioSink, AsyncAudioStream, AudioChunk, AudioFormat, AudioSink, AudioStream, StopHandle,
    StreamingError, StreamingResult, WavFileSink, WavFileStream, pipeline,
};
use futures_core::Stream;
use futures_executor::block_on;
use futures_util::{SinkExt, StreamExt};

type Chunk = AudioSamples<'static, f32>;

/// Fail instead of hanging.
fn within<R: Send + 'static>(work: impl FnOnce() -> R + Send + 'static) -> R {
    let (tx, rx) = channel();
    let thread = std::thread::spawn(move || tx.send(work()).ok());
    match rx.recv_timeout(Duration::from_secs(20)) {
        Ok(result) => result,
        Err(_) if thread.is_finished() => panic!("the work panicked"),
        Err(_) => panic!("the work hung"),
    }
}

fn format() -> AudioFormat {
    AudioFormat::new(48_000, 2).unwrap()
}

/// What a fake source or sink did.
#[derive(Default)]
struct Log {
    calls: AtomicUsize,
    flushes: AtomicUsize,
    finalized: AtomicUsize,
    dropped: AtomicUsize,
    threads: Mutex<Vec<ThreadId>>,
}

impl Log {
    fn here(&self) {
        self.threads
            .lock()
            .unwrap()
            .push(std::thread::current().id());
    }
    fn count(counter: &AtomicUsize) -> usize {
        counter.load(Ordering::SeqCst)
    }
}

#[derive(Clone, Copy, PartialEq)]
enum End {
    Ok,
    Error,
    Panic,
}

/// Each chunk is filled with its number. Waits for the gate, if it has one, before each.
struct Source {
    left: usize,
    end: End,
    gate: Option<Receiver<()>>,
    log: Arc<Log>,
    stop: StopHandle,
}

impl Source {
    fn new(left: usize, end: End) -> (Self, Arc<Log>) {
        let log = Arc::<Log>::default();
        let source = Self {
            left,
            end,
            gate: None,
            log: Arc::clone(&log),
            stop: StopHandle::new(),
        };
        (source, log)
    }
    fn gated(left: usize) -> (Self, Arc<Log>, Sender<()>) {
        let (tx, rx) = channel();
        let (mut source, log) = Self::new(left, End::Ok);
        source.gate = Some(rx);
        (source, log, tx)
    }
}

impl AudioStream for Source {
    type Sample = f32;
    type Error = StreamingError;
    fn format(&self) -> AudioFormat {
        format()
    }
    fn stop_handle(&self) -> Option<StopHandle> {
        Some(self.stop.clone())
    }
    fn fill_chunk(&mut self, buffer: &mut Chunk) -> StreamingResult<Option<usize>> {
        self.log.here();
        if let Some(gate) = &self.gate {
            loop {
                match gate.recv_timeout(Duration::from_millis(1)) {
                    Ok(()) => break,
                    Err(_) if self.stop.is_stopped() => return Err(StreamingError::Stopped),
                    Err(_) => {}
                }
            }
        }
        if self.left == 0 {
            return match self.end {
                End::Ok => Ok(None),
                End::Error => Err(StreamingError::Unsupported("scripted".into())),
                End::Panic => panic!("scripted panic"),
            };
        }
        self.left -= 1;
        let number = self.log.calls.fetch_add(1, Ordering::SeqCst) as f32;
        buffer.apply(|_| number);
        Ok(Some(buffer.samples_per_channel().get()))
    }
}

impl Drop for Source {
    fn drop(&mut self) {
        self.log.here();
        self.log.dropped.fetch_add(1, Ordering::SeqCst);
    }
}

struct Target {
    gate: Option<Receiver<()>>,
    fail: End,
    log: Arc<Log>,
}

impl Target {
    fn new(fail: End) -> (Self, Arc<Log>) {
        let log = Arc::<Log>::default();
        (
            Self {
                gate: None,
                fail,
                log: Arc::clone(&log),
            },
            log,
        )
    }
    fn pass(&self) {
        self.log.here();
        if let Some(gate) = &self.gate {
            gate.recv().ok();
        }
    }
}

impl AudioSink for Target {
    type Sample = f32;
    type Error = StreamingError;
    fn write_chunk(&mut self, _: &Chunk) -> StreamingResult<()> {
        self.pass();
        self.log.calls.fetch_add(1, Ordering::SeqCst);
        match self.fail {
            End::Ok => Ok(()),
            End::Error => Err(StreamingError::Unsupported("scripted".into())),
            End::Panic => panic!("scripted panic"),
        }
    }
    fn flush(&mut self) -> StreamingResult<()> {
        self.pass();
        self.log.flushes.fetch_add(1, Ordering::SeqCst);
        Ok(())
    }
    fn finalize(self) -> StreamingResult<()> {
        self.pass();
        self.log.finalized.fetch_add(1, Ordering::SeqCst);
        Ok(())
    }
}

impl Drop for Target {
    fn drop(&mut self) {
        self.log.dropped.fetch_add(1, Ordering::SeqCst);
    }
}

fn blank() -> Chunk {
    format().buffer(nzu!(8))
}

fn wait_for(what: impl Fn() -> bool) {
    while !what() {
        std::thread::sleep(Duration::from_millis(1));
    }
}

#[test]
fn a_waiting_source_does_not_block_the_runtime() {
    within(|| {
        let (source, log, gate) = Source::gated(3);
        let me = std::thread::current().id();
        let runtime = tokio::runtime::Builder::new_current_thread()
            .build()
            .unwrap();
        let chunks = runtime.block_on(async {
            let mut stream = AsyncAudioStream::new(source, blank()).unwrap();
            // The only thread has to run this while the stream waits.
            let opener = tokio::spawn(async move {
                for _ in 0..4 {
                    tokio::task::yield_now().await;
                    gate.send(()).unwrap();
                }
                gate
            });
            let mut chunks = 0;
            while let Some(chunk) = stream.next().await {
                chunk.unwrap();
                chunks += 1;
            }
            opener.await.unwrap();
            stream.stop().await;
            chunks
        });
        assert_eq!(chunks, 3);
        assert!(!log.threads.lock().unwrap().contains(&me));
        assert_eq!(Log::count(&log.dropped), 1);
    });
}

#[test]
fn a_waiting_sink_does_not_block_the_runtime() {
    within(|| {
        let (tx, rx) = channel();
        let (mut target, log) = Target::new(End::Ok);
        target.gate = Some(rx);
        let me = std::thread::current().id();
        let runtime = tokio::runtime::Builder::new_current_thread()
            .build()
            .unwrap();
        runtime.block_on(async {
            let mut sink = AsyncAudioSink::new(target).unwrap();
            let opener = tokio::spawn(async move {
                for _ in 0..7 {
                    tokio::task::yield_now().await;
                    tx.send(()).unwrap();
                }
                tx
            });
            for _ in 0..5 {
                sink.write_chunk(blank()).await.unwrap();
            }
            sink.drain().await.unwrap();
            assert_eq!(Log::count(&log.calls), 5);
            sink.finalize().await.unwrap();
            opener.await.unwrap();
        });
        assert!(!log.threads.lock().unwrap().contains(&me));
        assert_eq!(
            (Log::count(&log.flushes), Log::count(&log.finalized)),
            (1, 1)
        );
    });
}

#[test]
fn chunks_arrive_whole_and_in_order() {
    within(|| {
        let (source, _) = Source::new(200, End::Ok);
        let stream = AsyncAudioStream::new(source, blank()).unwrap();
        // Holds every chunk at once, more than the queue does.
        let chunks: Vec<_> = block_on(stream.collect());
        assert_eq!(chunks.len(), 200);
        for (i, chunk) in chunks.into_iter().enumerate() {
            let chunk = chunk.unwrap();
            assert!(
                chunk.to_interleaved_vec().iter().all(|&s| s == i as f32),
                "chunk {i}"
            );
        }
    });
}

#[test]
fn forwarding_equals_the_blocking_pipeline() {
    within(|| {
        for (channels, chunk) in [(1u32, 256usize), (2, 256), (2, 1000), (3, 7)] {
            let mut audio = AudioFormat::new(44_100, channels)
                .unwrap()
                .buffer::<f32>(nzu!(5003));
            let flat = audio
                .as_multi_channel_mut()
                .unwrap()
                .as_slice_mut()
                .unwrap();
            for (i, s) in flat.iter_mut().enumerate() {
                *s = i as f32 * 1e-5;
            }
            let mut input = Cursor::new(vec![]);
            let mut sink =
                WavFileSink::<_, f32>::new_f32(&mut input, channels as u16, 44_100).unwrap();
            sink.write_chunk(&audio).unwrap();
            sink.finalize().unwrap();
            let bytes = input.into_inner();
            let frames = NonZeroUsize::new(chunk).unwrap();
            let open = || WavFileStream::<_, f32>::new(Cursor::new(bytes.clone())).unwrap();

            let mut blocking = Cursor::new(vec![]);
            let mut buffer = open().buffer(frames);
            let sink = WavFileSink::<_, f32>::new_f32(&mut blocking, channels as u16, 44_100);
            pipeline::run_finalized(&mut open(), sink.unwrap(), &mut buffer).unwrap();

            let path = std::env::temp_dir().join(format!(
                "ass_async_{}_{channels}_{chunk}.wav",
                std::process::id()
            ));
            let sink = WavFileSink::<_, f32>::create(&path, channels as u16, 44_100).unwrap();
            let stream = AsyncAudioStream::with_chunk(open(), frames).unwrap();
            block_on(stream.forward(AsyncAudioSink::new(sink).unwrap())).unwrap();
            let written = std::fs::read(&path).unwrap();
            std::fs::remove_file(&path).ok();
            assert!(
                written == blocking.into_inner(),
                "{channels} channels, {chunk} frames"
            );
        }
    });
}

#[test]
fn changed_chunks_are_not_reused_wrongly() {
    within(|| {
        let (source, _) = Source::new(40, End::Ok);
        let mut stream = AsyncAudioStream::new(source, blank()).unwrap();
        block_on(async {
            let mut total = 0;
            while let Some(chunk) = stream.next().await {
                let mut chunk = chunk.unwrap();
                assert_eq!(chunk.samples_per_channel().get(), 8);
                *chunk = AudioFormat::new(8_000, 1).unwrap().buffer(nzu!(3));
                total += 1;
            }
            assert_eq!(total, 40);
        });
    });
}

#[test]
fn it_reads_no_further_ahead_than_the_queue() {
    within(|| {
        let (source, log) = Source::new(100, End::Ok);
        let stream = AsyncAudioStream::with_queue(source, blank(), nzu!(3)).unwrap();
        wait_for(|| Log::count(&log.calls) == 3);
        std::thread::sleep(Duration::from_millis(30));
        assert_eq!(Log::count(&log.calls), 3);
        drop(stream);
    });
}

#[test]
fn an_error_or_panic_follows_the_good_chunks() {
    within(|| {
        for end in [End::Error, End::Panic] {
            let (source, log) = Source::new(5, end);
            let mut stream = AsyncAudioStream::new(source, blank()).unwrap();
            block_on(async {
                for _ in 0..5 {
                    assert!(stream.next().await.unwrap().is_ok());
                }
                match stream.next().await.unwrap() {
                    Err(StreamingError::Unsupported(_)) => assert!(end == End::Error),
                    Err(StreamingError::WorkerPanicked(text)) => {
                        assert!(end == End::Panic && text.contains("scripted"));
                    }
                    _ => panic!("wrong item"),
                }
                assert!(stream.next().await.is_none());
                assert!(stream.next().await.is_none());
            });
            wait_for(|| Log::count(&log.dropped) == 1);
        }
    });
}

#[test]
fn dropping_a_waiting_stream_returns_and_stops_it() {
    within(|| {
        let (source, log, _gate) = Source::gated(1);
        let stream = AsyncAudioStream::new(source, blank()).unwrap();
        drop(stream);
        wait_for(|| Log::count(&log.dropped) == 1);
        assert!(
            !log.threads
                .lock()
                .unwrap()
                .contains(&std::thread::current().id())
        );
    });
}

#[test]
fn a_sink_error_is_seen_once_and_nothing_is_finalized() {
    within(|| {
        for fail in [End::Error, End::Panic] {
            let (target, log) = Target::new(fail);
            let mut sink = AsyncAudioSink::new(target).unwrap();
            block_on(async {
                sink.write_chunk(blank()).await.unwrap();
                match sink.drain().await {
                    Err(StreamingError::Unsupported(_)) => assert!(fail == End::Error),
                    Err(StreamingError::WorkerPanicked(_)) => assert!(fail == End::Panic),
                    other => panic!("{other:?}"),
                }
                let again = sink.write_chunk(blank()).await;
                assert!(matches!(again, Err(StreamingError::Closed)));
                assert!(matches!(sink.finalize().await, Err(StreamingError::Closed)));
            });
            assert_eq!(Log::count(&log.finalized), 0);

            // An error nobody has seen comes from `finalize`.
            let mut sink = AsyncAudioSink::new(Target::new(fail).0).unwrap();
            block_on(async {
                sink.write_chunk(blank()).await.unwrap();
                let end = sink.finalize().await;
                assert!(
                    !matches!(end, Ok(()) | Err(StreamingError::Closed)),
                    "{end:?}"
                );
            });
        }
    });
}

#[test]
fn dropping_a_sink_throws_audio_away_but_finalize_does_not() {
    within(|| {
        let (tx, rx) = channel();
        let (mut target, log) = Target::new(End::Ok);
        target.gate = Some(rx);
        let mut sink = AsyncAudioSink::new(target).unwrap();
        block_on(async {
            for _ in 0..3 {
                sink.write_chunk(blank()).await.unwrap();
            }
        });
        drop(sink);
        tx.send(()).unwrap();
        wait_for(|| Log::count(&log.dropped) == 1);
        assert_eq!((Log::count(&log.calls), Log::count(&log.finalized)), (1, 0));

        // Dropping the future of `finalize` does not stop it.
        let (target, log) = Target::new(End::Ok);
        let mut sink = AsyncAudioSink::new(target).unwrap();
        block_on(sink.write_chunk(blank())).unwrap();
        drop(sink.finalize());
        wait_for(|| Log::count(&log.finalized) == 1);
        assert_eq!(Log::count(&log.calls), 1);
    });
}

#[test]
fn sending_flushes_the_queue_and_not_the_device() {
    within(|| {
        let (target, log) = Target::new(End::Ok);
        let mut sink = AsyncAudioSink::new(target).unwrap();
        block_on(async {
            for _ in 0..10 {
                sink.send(AudioChunk::from(blank())).await.unwrap();
            }
            assert_eq!((Log::count(&log.calls), Log::count(&log.flushes)), (10, 0));
            SinkExt::close(&mut sink).await.unwrap();
            SinkExt::close(&mut sink).await.unwrap();
        });
        assert_eq!(Log::count(&log.finalized), 1);
    });
}

#[test]
fn the_newest_waker_is_woken() {
    struct Count(AtomicUsize);
    impl Wake for Count {
        fn wake(self: Arc<Self>) {
            self.0.fetch_add(1, Ordering::SeqCst);
        }
    }
    within(|| {
        let (source, _, gate) = Source::gated(1);
        let mut stream = AsyncAudioStream::new(source, blank()).unwrap();
        let wakers = [0, 0].map(|n| Arc::new(Count(AtomicUsize::new(n))));
        for counter in &wakers {
            let waker = Waker::from(Arc::clone(counter));
            let poll = Pin::new(&mut stream).poll_next(&mut Context::from_waker(&waker));
            assert!(matches!(poll, Poll::Pending));
        }
        gate.send(()).unwrap();
        wait_for(|| wakers[1].0.load(Ordering::SeqCst) == 1);
        assert_eq!(wakers[0].0.load(Ordering::SeqCst), 0);
    });
}

#[test]
fn no_wake_is_lost() {
    within(|| {
        for _ in 0..200 {
            let (source, _) = Source::new(50, End::Ok);
            let (target, log) = Target::new(End::Ok);
            let stream = AsyncAudioStream::with_queue(source, blank(), nzu!(1)).unwrap();
            let sink = AsyncAudioSink::with_queue(target, nzu!(1)).unwrap();
            block_on(stream.forward(sink)).unwrap();
            assert_eq!(
                (Log::count(&log.calls), Log::count(&log.finalized)),
                (50, 1)
            );
        }
    });
}

#[test]
fn the_adapters_move_between_threads() {
    fn send<T: Send>() {}
    send::<AudioChunk<f32>>();
    send::<StreamingError>();
    send::<AsyncAudioStream<f32>>();
    send::<AsyncAudioSink<f32>>();
    #[cfg(feature = "device")]
    {
        send::<audio_samples_streaming::DeviceCapture>();
        send::<audio_samples_streaming::DevicePlayback>();
        send::<audio_samples_streaming::DeviceControl>();
    }
}
