//! `pipeline::Run`: stop handles, time limits and progress reports.
#![allow(
    clippy::unwrap_used,
    clippy::expect_used,
    clippy::panic,
    clippy::unreachable,
    clippy::todo,
    clippy::unimplemented,
    reason = "tests may unwrap and panic"
)]

use std::cell::RefCell;
use std::rc::Rc;
use std::time::Duration;

use audio_samples::{AudioSamples, nzu};
use audio_samples_streaming::pipeline::{self, Run, RunEnd};
use audio_samples_streaming::{
    AudioFormat, AudioSink, AudioStream, Generator, MemoryStream, StopHandle, StreamingError,
    StreamingResult,
};

#[derive(Clone, Default)]
struct Count {
    frames: Rc<RefCell<usize>>,
    finalized: Rc<RefCell<bool>>,
    /// Refuse writes with `Stopped` once this handle is stopped, as a device does.
    stop: Option<StopHandle>,
}

impl AudioSink for Count {
    type Sample = f32;
    type Error = StreamingError;

    fn write_chunk(&mut self, chunk: &AudioSamples<'static, f32>) -> StreamingResult<()> {
        if self.stop.as_ref().is_some_and(StopHandle::is_stopped) {
            return Err(StreamingError::Stopped);
        }
        *self.frames.borrow_mut() += chunk.samples_per_channel().get();
        Ok(())
    }

    fn stop_handle(&self) -> Option<StopHandle> {
        self.stop.clone()
    }

    fn flush(&mut self) -> StreamingResult<()> {
        if self.stop.as_ref().is_some_and(StopHandle::is_stopped) {
            return Err(StreamingError::Stopped);
        }
        Ok(())
    }

    fn finalize(self) -> StreamingResult<()> {
        *self.finalized.borrow_mut() = true;
        Ok(())
    }
}

fn format() -> AudioFormat {
    AudioFormat::new(8_000, 2).unwrap()
}

fn endless() -> impl AudioStream<Sample = f32> {
    Generator::<f32, _>::sine(format(), 440.0, 0.5)
}

#[test]
fn with_no_options_it_matches_run() {
    let audio = Generator::<f32, _>::sine(format(), 440.0, 0.5)
        .take(Duration::from_millis(125))
        .read_to_end()
        .unwrap();
    let mut sink = Count::default();
    let mut buffer = format().buffer(nzu!(300));
    let summary = Run::new()
        .run(
            &mut MemoryStream::new(audio.clone()),
            &mut sink,
            &mut buffer,
        )
        .unwrap();
    assert_eq!((summary.frames, summary.end), (1_000, RunEnd::Finished));

    let mut plain = Count::default();
    let frames = pipeline::run(&mut MemoryStream::new(audio), &mut plain, &mut buffer).unwrap();
    assert_eq!(frames, *sink.frames.borrow());
}

#[test]
fn progress_sees_every_chunk_and_can_stop_the_run() {
    let stop = StopHandle::new();
    let mut seen = Vec::new();
    let mut sink = Count::default();
    let mut buffer = format().buffer(nzu!(100));
    let summary = Run::new()
        .stop(stop.clone())
        .progress(|frames| {
            seen.push(frames);
            if frames >= 500 {
                stop.stop();
            }
        })
        .run(&mut endless(), &mut sink, &mut buffer)
        .unwrap();
    assert_eq!(summary.end, RunEnd::Stopped);
    assert_eq!(summary.frames, 500);
    assert_eq!(seen, vec![100, 200, 300, 400, 500]);
    assert_eq!(*sink.frames.borrow(), 500);
}

#[test]
fn a_handle_stopped_before_the_start_moves_nothing() {
    let stop = StopHandle::new();
    stop.stop();
    let mut buffer = format().buffer(nzu!(100));
    let summary = Run::new()
        .stop(stop)
        .run(&mut endless(), &mut Count::default(), &mut buffer)
        .unwrap();
    assert_eq!((summary.frames, summary.end), (0, RunEnd::Stopped));
}

#[test]
fn a_time_limit_ends_an_endless_source() {
    let mut buffer = format().buffer(nzu!(100));
    let summary = Run::new()
        .timeout(Duration::from_millis(20))
        .run(&mut endless(), &mut Count::default(), &mut buffer)
        .unwrap();
    assert_eq!(summary.end, RunEnd::TimedOut);
}

#[test]
fn a_sink_stopped_through_its_own_handle_ends_the_run_and_is_finalized() {
    let stop = StopHandle::new();
    let sink = Count {
        stop: Some(stop.clone()),
        ..Count::default()
    };
    let mut buffer = format().buffer(nzu!(100));
    let mut chunks = 0;
    let summary = Run::new()
        .stop(sink.stop_handle().unwrap())
        .progress(|_| {
            chunks += 1;
            if chunks == 3 {
                // Another thread would do this while the sink waits.
                stop.stop();
            }
        })
        .run_finalized(&mut endless(), sink.clone(), &mut buffer)
        .unwrap();
    assert_eq!((summary.frames, summary.end), (300, RunEnd::Stopped));
    assert!(*sink.finalized.borrow());
}

#[test]
fn a_stop_the_run_did_not_ask_for_is_an_error() {
    let stop = StopHandle::new();
    stop.stop();
    let mut sink = Count {
        stop: Some(stop),
        ..Count::default()
    };
    let mut buffer = format().buffer(nzu!(100));
    let result = Run::new().run(&mut endless(), &mut sink, &mut buffer);
    assert!(matches!(result, Err(StreamingError::Stopped)));
}
