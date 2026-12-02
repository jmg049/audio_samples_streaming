//! What this crate's layers cost, each beside the plainest way to do the same work.
//!
//! cargo bench --bench streaming --features wav,flac,resampling,async

use std::hint::black_box;
use std::io::Cursor;
use std::num::NonZeroUsize;
use std::pin::Pin;
use std::sync::Arc;
use std::task::{Context, Poll, Waker};
use std::time::{Duration, Instant};

use audio_samples::{AudioSamples, StreamingResampler, nzu};
use audio_samples_io::wav::StreamedWavFile;
use audio_samples_streaming::{
    AsyncAudioSink, AsyncAudioStream, AudioFormat, AudioSink, AudioStream, FlacFileSink,
    ResamplingQuality, StreamingError, StreamingResult, WavFileSink, WavFileStream, pipeline,
};
use criterion::{BenchmarkId, Criterion, Throughput, criterion_group, criterion_main};
use futures_core::Stream;
use futures_executor::block_on;
use futures_util::StreamExt;

const RATE: u32 = 44_100;
/// Ten seconds.
const FRAMES: usize = 441_000;
const SIZES: [usize; 4] = [64, 256, 1024, 4096];

fn format() -> AudioFormat {
    AudioFormat::new(RATE, 2).unwrap()
}

fn signal() -> AudioSamples<'static, f32> {
    let mut audio = format().buffer::<f32>(NonZeroUsize::new(FRAMES).unwrap());
    let flat = audio
        .as_multi_channel_mut()
        .unwrap()
        .as_slice_mut()
        .unwrap();
    for (i, s) in flat.iter_mut().enumerate() {
        *s = 0.4 * (i as f32 * 0.05).sin() + 0.1 * (i as f32 * 0.37).sin();
    }
    audio
}

fn wav() -> Arc<[u8]> {
    let mut out = Cursor::new(vec![]);
    let mut sink = WavFileSink::<_, f32>::new_f32(&mut out, 2, RATE).unwrap();
    sink.write_chunk(&signal()).unwrap();
    sink.finalize().unwrap();
    out.into_inner().into()
}

fn open(bytes: &Arc<[u8]>) -> WavFileStream<Cursor<Arc<[u8]>>, f32> {
    WavFileStream::new(Cursor::new(Arc::clone(bytes))).unwrap()
}

/// Gives `left` full buffers, and takes `delay` over each.
struct Null {
    left: usize,
    delay: Duration,
}

impl AudioStream for Null {
    type Sample = f32;
    type Error = StreamingError;
    fn format(&self) -> AudioFormat {
        format()
    }
    fn fill_chunk(
        &mut self,
        buffer: &mut AudioSamples<'static, f32>,
    ) -> StreamingResult<Option<usize>> {
        if self.left == 0 {
            return Ok(None);
        }
        self.left -= 1;
        if !self.delay.is_zero() {
            std::thread::sleep(self.delay);
        }
        Ok(Some(buffer.samples_per_channel().get()))
    }
}

struct Discard;

impl AudioSink for Discard {
    type Sample = f32;
    type Error = StreamingError;
    fn write_chunk(&mut self, chunk: &AudioSamples<'static, f32>) -> StreamingResult<()> {
        black_box(chunk);
        Ok(())
    }
    fn flush(&mut self) -> StreamingResult<()> {
        Ok(())
    }
    fn finalize(self) -> StreamingResult<()> {
        Ok(())
    }
}

/// The adapter `AsyncAudioStream` replaced: it reads on the thread that polls.
struct Inline<S: AudioStream>(S, AudioSamples<'static, S::Sample>);

impl<S: AudioStream + Unpin> Stream for Inline<S> {
    type Item = Result<usize, S::Error>;
    fn poll_next(self: Pin<&mut Self>, _: &mut Context<'_>) -> Poll<Option<Self::Item>> {
        let this = self.get_mut();
        Poll::Ready(this.0.fill_chunk(&mut this.1).transpose())
    }
}

/// Reading a whole WAV file.
fn read(c: &mut Criterion) {
    let bytes = wav();
    let mut group = c.benchmark_group("read_wav");
    group.throughput(Throughput::Elements(FRAMES as u64));
    for size in SIZES.map(|s| NonZeroUsize::new(s).unwrap()) {
        group.bench_function(BenchmarkId::new("audio_samples_io", size), |b| {
            b.iter(|| {
                let mut file = StreamedWavFile::new(Cursor::new(Arc::clone(&bytes))).unwrap();
                let mut buffer = format().buffer::<f32>(size);
                while file.read_frames_into(&mut buffer, size).unwrap() > 0 {
                    black_box(&buffer);
                }
            });
        });
        group.bench_function(BenchmarkId::new("fill_chunk", size), |b| {
            b.iter(|| {
                let mut source = open(&bytes);
                let mut buffer = source.buffer(size);
                while source.fill_chunk(&mut buffer).unwrap().is_some() {
                    black_box(&buffer);
                }
            });
        });
        group.bench_function(BenchmarkId::new("process", size), |b| {
            b.iter(|| {
                let source = open(&bytes).process(|chunk| {
                    black_box(chunk);
                    Ok(())
                });
                source.for_each_chunk(size, |_| Ok(())).unwrap()
            });
        });
        group.bench_function(BenchmarkId::new("async_inline_old", size), |b| {
            b.iter(|| {
                let source = open(&bytes);
                let buffer = source.buffer(size);
                block_on(async {
                    let mut stream = Inline(source, buffer);
                    while let Some(n) = stream.next().await {
                        black_box(n.unwrap());
                    }
                });
            });
        });
        group.bench_function(BenchmarkId::new("async", size), |b| {
            b.iter(|| {
                let mut stream = AsyncAudioStream::with_chunk(open(&bytes), size).unwrap();
                block_on(async {
                    while let Some(chunk) = stream.next().await {
                        black_box(&*chunk.unwrap());
                    }
                });
            });
        });
    }
    group.finish();
}

/// The cost of handing over one chunk, with a source that does no work.
fn handover(c: &mut Criterion) {
    const CHUNKS: usize = 1000;
    let source = || Null {
        left: CHUNKS,
        delay: Duration::ZERO,
    };
    let mut group = c.benchmark_group("handover_1000_chunks");
    group.throughput(Throughput::Elements(CHUNKS as u64));
    group.bench_function("inline_old", |b| {
        b.iter(|| {
            let mut stream = Inline(source(), format().buffer(nzu!(1024)));
            block_on(async { while stream.next().await.is_some() {} });
        });
    });
    for depth in [1, 2, 4, 8].map(|d| NonZeroUsize::new(d).unwrap()) {
        group.bench_function(BenchmarkId::new("async_queue", depth), |b| {
            b.iter(|| {
                let buffer = format().buffer(nzu!(1024));
                let mut stream = AsyncAudioStream::with_queue(source(), buffer, depth).unwrap();
                block_on(async { while stream.next().await.is_some() {} });
            });
        });
    }
    group.bench_function("run", |b| {
        b.iter(|| {
            let mut buffer = format().buffer(nzu!(1024));
            pipeline::run_finalized(&mut source(), Discard, &mut buffer).unwrap()
        });
    });
    group.bench_function("async_stream_to_async_sink", |b| {
        b.iter(|| {
            let stream = AsyncAudioStream::with_chunk(source(), nzu!(1024)).unwrap();
            block_on(stream.forward(AsyncAudioSink::new(Discard).unwrap())).unwrap();
        });
    });
    group.finish();
}

/// Writing ten seconds in chunks, and all at once.
fn write(c: &mut Criterion) {
    let (bytes, audio) = (wav(), signal());
    let mut group = c.benchmark_group("write_flac");
    group.sample_size(10);
    group.throughput(Throughput::Elements(FRAMES as u64));
    group.bench_function("whole", |b| {
        b.iter(|| {
            let mut out = Cursor::new(vec![]);
            audio_samples_io::write_with(&mut out, &audio, audio_samples_io::types::FileType::FLAC)
                .unwrap();
            out.into_inner().len()
        });
    });
    group.bench_function("sink", |b| {
        b.iter(|| {
            let mut out = Cursor::new(vec![]);
            let sink = FlacFileSink::<_, f32>::new(&mut out, 2, RATE).unwrap();
            open(&bytes).write_to(sink).unwrap();
            out.into_inner().len()
        });
    });
    group.finish();
}

/// Converting ten seconds in chunks, and all at once.
fn resample(c: &mut Criterion) {
    let (bytes, audio) = (wav(), signal());
    let mut group = c.benchmark_group("resample");
    group.sample_size(10);
    group.throughput(Throughput::Elements(FRAMES as u64));
    for rate in [16_000, 48_000] {
        let to = std::num::NonZeroU32::new(rate).unwrap();
        group.bench_function(BenchmarkId::new("whole", rate), |b| {
            b.iter(|| audio_samples::resample(&audio, to, ResamplingQuality::High).unwrap());
        });
        group.bench_function(BenchmarkId::new("audio_samples_chunks", rate), |b| {
            b.iter(|| {
                let from = format();
                let quality = ResamplingQuality::High;
                let mut resampler =
                    StreamingResampler::new(from.sample_rate, to, from.channels, quality).unwrap();
                open(&bytes)
                    .for_each_chunk(nzu!(1024), |chunk| {
                        black_box(resampler.process_chunk(chunk)?);
                        Ok(())
                    })
                    .unwrap();
                black_box(resampler.finish().unwrap());
            });
        });
        group.bench_function(BenchmarkId::new("stream", rate), |b| {
            b.iter(|| {
                open(&bytes)
                    .resample(rate)
                    .unwrap()
                    .write_to(Discard)
                    .unwrap()
            });
        });
    }
    group.finish();
}

/// How long one poll holds the runtime's thread when a read takes 10 ms. Not a Criterion
/// measurement, because the longest poll is what matters.
fn longest_poll(_: &mut Criterion) {
    fn longest<S: Stream + Unpin>(mut stream: S) -> Duration {
        let mut cx = Context::from_waker(Waker::noop());
        let mut longest = Duration::ZERO;
        loop {
            let start = Instant::now();
            let poll = Pin::new(&mut stream).poll_next(&mut cx);
            longest = longest.max(start.elapsed());
            match poll {
                Poll::Ready(None) => return longest,
                Poll::Ready(Some(_)) => {}
                Poll::Pending => std::thread::sleep(Duration::from_millis(1)),
            }
        }
    }
    let slow = || Null {
        left: 50,
        delay: Duration::from_millis(10),
    };
    let old = longest(Inline(slow(), format().buffer(nzu!(1024))));
    let new = longest(AsyncAudioStream::with_chunk(slow(), nzu!(1024)).unwrap());
    println!("longest poll over 50 reads of 10 ms: inline_old {old:?}, async {new:?}");
}

criterion_group! {
    name = benches;
    config = Criterion::default()
        .warm_up_time(Duration::from_millis(300))
        .measurement_time(Duration::from_millis(1500))
        .sample_size(20);
    targets = read, handover, write, resample, longest_poll
}
criterion_main!(benches);
