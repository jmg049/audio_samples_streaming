//! Sources and settings that are wrong give errors, not panics or wrong audio.

#![cfg(all(feature = "wav", feature = "rodio", feature = "async"))]

use std::io::Cursor;
use std::pin::Pin;
use std::task::{Context, Poll, Waker};

use audio_samples::{AudioSamples, channels, nzu, sample_rate};
use audio_samples_io::ValidatedSampleType;
use audio_samples_streaming::{
    AsyncAudioStream, AudioFormat, AudioSink, AudioStream, RodioSource, StreamingError,
    WavFileSink, pipeline,
};
use futures_core::Stream;
use rodio::Source;

type Chunk = AudioSamples<'static, f32>;

/// Reports the given frame counts, then an error or the end.
struct Scripted(Vec<usize>, bool);

impl AudioStream for Scripted {
    type Sample = f32;
    type Error = StreamingError;
    fn format(&self) -> AudioFormat {
        AudioFormat::new(48_000, 2).unwrap()
    }
    fn fill_chunk(&mut self, _: &mut Chunk) -> Result<Option<usize>, StreamingError> {
        match self.0.pop() {
            None if self.1 => Err(StreamingError::Unsupported("scripted".into())),
            n => Ok(n),
        }
    }
}

#[derive(Default)]
struct Count(usize);

impl AudioSink for Count {
    type Sample = f32;
    type Error = StreamingError;
    fn write_chunk(&mut self, chunk: &Chunk) -> Result<(), StreamingError> {
        self.0 += chunk.samples_per_channel().get();
        Ok(())
    }
    fn flush(&mut self) -> Result<(), StreamingError> {
        Ok(())
    }
    fn finalize(self) -> Result<(), StreamingError> {
        Ok(())
    }
}

fn stereo() -> Chunk {
    Chunk::zeros_multi_channel(channels!(2), nzu!(8), sample_rate!(48000))
}

fn one_channel() -> Chunk {
    Chunk::zeros_multi_channel(channels!(1), nzu!(8), sample_rate!(48000))
}

#[test]
fn impossible_frame_counts_are_errors() {
    for n in [0, 9, usize::MAX] {
        let run = pipeline::run(
            &mut Scripted(vec![n], false),
            &mut Count::default(),
            &mut stereo(),
        );
        assert!(matches!(run, Err(StreamingError::Parameter(_))), "{n}");

        let mut source = RodioSource::new(Scripted(vec![n], false), stereo());
        let errors = source.errors();
        assert_eq!(source.next(), None);
        assert!(
            matches!(errors.take(), Some(StreamingError::Parameter(_))),
            "{n}"
        );
    }
}

#[test]
fn a_partial_one_channel_chunk_is_written() {
    let mut sink = Count::default();
    let mut buffer = one_channel();
    pipeline::run(&mut Scripted(vec![4], false), &mut sink, &mut buffer).unwrap();
    assert_eq!(sink.0, 4);
    assert_eq!(
        RodioSource::new(Scripted(vec![4], false), one_channel()).count(),
        4
    );
}

#[test]
fn rodio_tells_an_error_from_the_end() {
    let mut ended = RodioSource::new(Scripted(vec![8], false), stereo());
    let errors = ended.errors();
    assert_eq!(ended.current_span_len(), None);
    assert_eq!(ended.by_ref().count(), 16);
    assert!(errors.take().is_none());

    let mut failed = RodioSource::new(Scripted(vec![8], true), stereo());
    let errors = failed.errors();
    assert_eq!(failed.by_ref().count(), 16);
    assert!(matches!(
        errors.take(),
        Some(StreamingError::Unsupported(_))
    ));
}

#[test]
fn an_async_stream_ends_after_an_error() {
    let mut stream = AsyncAudioStream::new(Scripted(vec![], true), stereo());
    let mut cx = Context::from_waker(Waker::noop());
    let mut poll = || Pin::new(&mut stream).poll_next(&mut cx);
    assert!(matches!(poll(), Poll::Ready(Some(Err(_)))));
    assert!(matches!(poll(), Poll::Ready(None)));
}

#[test]
fn a_wav_sink_rejects_another_sample_rate() {
    let mut sink = WavFileSink::<_, f32>::new_f32(Cursor::new(vec![]), 2, 44_100).unwrap();
    assert!(sink.write_chunk(&stereo()).is_err());
    sink.finalize().unwrap();
    assert!(WavFileSink::<_, f32>::new_f32(Cursor::new(vec![]), 2, 0).is_err());
}

#[test]
fn eight_bit_output_is_eight_bit() {
    let path = std::env::temp_dir().join(format!("ass_u8_{}.wav", std::process::id()));
    let sink = WavFileSink::<_, u8>::create_typed(&path, 1, 8_000, ValidatedSampleType::U8);
    let mut sink = sink.unwrap();
    let chunk = AudioSamples::<u8>::zeros_mono(nzu!(8), sample_rate!(8000));
    sink.write_chunk(&chunk).unwrap();
    sink.finalize().unwrap();
    let bytes = std::fs::read(&path).unwrap();
    std::fs::remove_file(&path).ok();
    assert_eq!(bytes[34], 8, "bits per sample");
}
