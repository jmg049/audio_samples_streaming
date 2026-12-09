//! What this crate's layers cost, each beside the plainest way to do the same work.
//!
//! cargo bench --bench streaming --features wav,flac,resampling,async

use std::error::Error;
use std::hint::black_box;
use std::io::Cursor;
use std::num::{NonZeroU32, NonZeroUsize};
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
use criterion::measurement::WallTime;
use criterion::{
    BenchmarkGroup, BenchmarkId, Criterion, Throughput, criterion_group, criterion_main,
};
use futures_core::Stream;
use futures_executor::block_on;
use futures_util::StreamExt;

const RATE: u32 = 44_100;
/// Ten seconds.
const FRAMES: usize = 441_000;
const SIZES: [NonZeroUsize; 4] = [nzu!(64), nzu!(256), nzu!(1024), nzu!(4096)];

type BenchResult = Result<(), Box<dyn Error>>;

fn format() -> AudioFormat {
    AudioFormat {
        sample_rate: NonZeroU32::MIN.saturating_add(RATE - 1),
        channels: NonZeroU32::MIN.saturating_add(1),
    }
}

/// Times `work`, after running it once outside the timing so that a failure is reported
/// before any number is.
fn time<T, E: Into<Box<dyn Error>>>(
    group: &mut BenchmarkGroup<'_, WallTime>,
    id: BenchmarkId,
    mut work: impl FnMut() -> Result<T, E>,
) -> BenchResult {
    work().map_err(Into::into)?;
    group.bench_function(id, |b| b.iter(&mut work));
    Ok(())
}

/// Prints the error of a benchmark that could not run.
fn report(name: &str, result: BenchResult) {
    if let Err(error) = result {
        eprintln!("benchmark {name} skipped: {error}");
    }
}

fn signal() -> Result<AudioSamples<'static, f32>, Box<dyn Error>> {
    let mut audio = format().buffer::<f32>(nzu!(FRAMES));
    let flat = audio
        .as_multi_channel_mut()
        .and_then(|multi| multi.as_slice_mut())
        .ok_or("the signal buffer is not contiguous")?;
    for (i, s) in flat.iter_mut().enumerate() {
        *s = 0.4 * (i as f32 * 0.05).sin() + 0.1 * (i as f32 * 0.37).sin();
    }
    Ok(audio)
}

fn wav() -> Result<Arc<[u8]>, Box<dyn Error>> {
    let mut out = Cursor::new(vec![]);
    let mut sink = WavFileSink::<_, f32>::new_f32(&mut out, 2, RATE)?;
    sink.write_chunk(&signal()?)?;
    sink.finalize()?;
    Ok(out.into_inner().into())
}

fn open(bytes: &Arc<[u8]>) -> StreamingResult<WavFileStream<Cursor<Arc<[u8]>>, f32>> {
    Ok(WavFileStream::new(Cursor::new(Arc::clone(bytes)))?)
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
fn read_inner(c: &mut Criterion) -> BenchResult {
    let bytes = wav()?;
    let mut group = c.benchmark_group("read_wav");
    group.throughput(Throughput::Elements(FRAMES as u64));
    for size in SIZES {
        time(
            &mut group,
            BenchmarkId::new("audio_samples_io", size),
            || {
                let mut file = StreamedWavFile::new(Cursor::new(Arc::clone(&bytes)))?;
                let mut buffer = format().buffer::<f32>(size);
                while file.read_frames_into(&mut buffer, size)? > 0 {
                    black_box(&buffer);
                }
                Ok::<_, Box<dyn Error>>(())
            },
        )?;
        time(&mut group, BenchmarkId::new("fill_chunk", size), || {
            let mut source = open(&bytes)?;
            let mut buffer = source.buffer(size);
            while source.fill_chunk(&mut buffer)?.is_some() {
                black_box(&buffer);
            }
            Ok::<_, StreamingError>(())
        })?;
        time(&mut group, BenchmarkId::new("process", size), || {
            let source = open(&bytes)?.process(|chunk| {
                black_box(chunk);
                Ok(())
            });
            source.for_each_chunk(size, |_| Ok(()))
        })?;
        time(
            &mut group,
            BenchmarkId::new("async_inline_old", size),
            || {
                let source = open(&bytes)?;
                let buffer = source.buffer(size);
                block_on(async {
                    let mut stream = Inline(source, buffer);
                    while let Some(n) = stream.next().await {
                        black_box(n?);
                    }
                    Ok::<_, StreamingError>(())
                })
            },
        )?;
        time(&mut group, BenchmarkId::new("async", size), || {
            let mut stream = AsyncAudioStream::with_chunk(open(&bytes)?, size)?;
            block_on(async {
                while let Some(chunk) = stream.next().await {
                    black_box(&*chunk?);
                }
                Ok::<_, StreamingError>(())
            })
        })?;
    }
    group.finish();
    Ok(())
}

fn read(c: &mut Criterion) {
    report("read_wav", read_inner(c));
}

/// The cost of handing over one chunk, with a source that does no work.
fn handover_inner(c: &mut Criterion) -> BenchResult {
    const CHUNKS: usize = 1000;
    let source = || Null {
        left: CHUNKS,
        delay: Duration::ZERO,
    };
    let mut group = c.benchmark_group("handover_1000_chunks");
    group.throughput(Throughput::Elements(CHUNKS as u64));
    time(
        &mut group,
        BenchmarkId::from_parameter("inline_old"),
        || {
            let mut stream = Inline(source(), format().buffer(nzu!(1024)));
            block_on(async {
                while let Some(n) = stream.next().await {
                    n?;
                }
                Ok::<_, StreamingError>(())
            })
        },
    )?;
    for depth in [nzu!(1), nzu!(2), nzu!(4), nzu!(8)] {
        time(&mut group, BenchmarkId::new("async_queue", depth), || {
            let buffer = format().buffer(nzu!(1024));
            let mut stream = AsyncAudioStream::with_queue(source(), buffer, depth)?;
            block_on(async {
                while let Some(chunk) = stream.next().await {
                    chunk?;
                }
                Ok::<_, StreamingError>(())
            })
        })?;
    }
    time(&mut group, BenchmarkId::from_parameter("run"), || {
        let mut buffer = format().buffer(nzu!(1024));
        pipeline::run_finalized(&mut source(), Discard, &mut buffer)
    })?;
    time(
        &mut group,
        BenchmarkId::from_parameter("async_stream_to_async_sink"),
        || {
            let stream = AsyncAudioStream::with_chunk(source(), nzu!(1024))?;
            block_on(stream.forward(AsyncAudioSink::new(Discard)?))
        },
    )?;
    group.finish();
    Ok(())
}

fn handover(c: &mut Criterion) {
    report("handover", handover_inner(c));
}

/// Writing ten seconds in chunks, and all at once.
fn write_inner(c: &mut Criterion) -> BenchResult {
    let (bytes, audio) = (wav()?, signal()?);
    let mut group = c.benchmark_group("write_flac");
    group.sample_size(10);
    group.throughput(Throughput::Elements(FRAMES as u64));
    time(&mut group, BenchmarkId::from_parameter("whole"), || {
        let mut out = Cursor::new(vec![]);
        audio_samples_io::write_to(
            &mut out,
            &audio,
            &audio_samples_io::WriteOptions::default().format(audio_samples_io::Format::Flac),
        )?;
        Ok::<_, Box<dyn Error>>(out.into_inner().len())
    })?;
    time(&mut group, BenchmarkId::from_parameter("sink"), || {
        let mut out = Cursor::new(vec![]);
        let sink = FlacFileSink::<_, f32>::new(&mut out, 2, RATE)?;
        open(&bytes)?.write_to(sink)?;
        Ok::<_, StreamingError>(out.into_inner().len())
    })?;
    group.finish();
    Ok(())
}

fn write(c: &mut Criterion) {
    report("write_flac", write_inner(c));
}

/// Converting ten seconds in chunks, and all at once.
fn resample_inner(c: &mut Criterion) -> BenchResult {
    let (bytes, audio) = (wav()?, signal()?);
    let mut group = c.benchmark_group("resample");
    group.sample_size(10);
    group.throughput(Throughput::Elements(FRAMES as u64));
    for rate in [16_000, 48_000] {
        let to = NonZeroU32::new(rate).ok_or("the target rate is zero")?;
        time(&mut group, BenchmarkId::new("whole", rate), || {
            audio_samples::resample(&audio, to, ResamplingQuality::High)
        })?;
        time(
            &mut group,
            BenchmarkId::new("audio_samples_chunks", rate),
            || {
                let from = format();
                let quality = ResamplingQuality::High;
                let mut resampler =
                    StreamingResampler::new(from.sample_rate, to, from.channels, quality)?;
                open(&bytes)?.for_each_chunk(nzu!(1024), |chunk| {
                    black_box(resampler.process_chunk(chunk)?);
                    Ok(())
                })?;
                Ok::<_, Box<dyn Error>>(black_box(resampler.finish()?))
            },
        )?;
        time(&mut group, BenchmarkId::new("stream", rate), || {
            open(&bytes)?.resample(rate)?.write_to(Discard)
        })?;
    }
    group.finish();
    Ok(())
}

fn resample(c: &mut Criterion) {
    report("resample", resample_inner(c));
}

/// How long one poll holds the runtime's thread when a read takes 10 ms. Not a Criterion
/// measurement, because the longest poll is what matters.
fn longest_poll_inner() -> BenchResult {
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
    let new = longest(AsyncAudioStream::with_chunk(slow(), nzu!(1024))?);
    println!("longest poll over 50 reads of 10 ms: inline_old {old:?}, async {new:?}");
    Ok(())
}

fn longest_poll(_: &mut Criterion) {
    report("longest_poll", longest_poll_inner());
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
