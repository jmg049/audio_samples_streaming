//! A buffer that a source fills short, or that an adapter shortens, keeps its allocation
//! while the pipeline runs.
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
use std::num::NonZeroUsize;
use std::rc::Rc;
use std::time::Duration;

use audio_samples::AudioSamples;
use audio_samples_streaming::{AudioFormat, AudioSink, AudioStream, StreamingError, pipeline};

type Log = Rc<RefCell<Vec<(*const f32, usize)>>>;

/// Fills each chunk with the next entry of `lengths`, which may be shorter than the buffer.
struct Scripted {
    lengths: std::vec::IntoIter<usize>,
    format: AudioFormat,
}

impl AudioStream for Scripted {
    type Sample = f32;
    type Error = StreamingError;

    fn format(&self) -> AudioFormat {
        self.format
    }

    fn fill_chunk(
        &mut self,
        buffer: &mut AudioSamples<'static, f32>,
    ) -> Result<Option<usize>, StreamingError> {
        Ok(self
            .lengths
            .next()
            .map(|n| n.min(buffer.samples_per_channel().get())))
    }
}

/// Records the data pointer and length of every chunk it is given.
struct Recorder(Log);

impl AudioSink for Recorder {
    type Sample = f32;
    type Error = StreamingError;

    fn write_chunk(&mut self, chunk: &AudioSamples<'_, f32>) -> Result<(), StreamingError> {
        let ptr = chunk.as_slice().expect("contiguous").as_ptr();
        self.0
            .borrow_mut()
            .push((ptr, chunk.samples_per_channel().get()));
        Ok(())
    }

    fn flush(&mut self) -> Result<(), StreamingError> {
        Ok(())
    }

    fn finalize(self) -> Result<(), StreamingError> {
        Ok(())
    }
}

fn scripted(lengths: &[usize]) -> Scripted {
    Scripted {
        lengths: Vec::from(lengths).into_iter(),
        format: AudioFormat::new(1000, 2).unwrap(),
    }
}

fn buffer(source: &Scripted) -> AudioSamples<'static, f32> {
    source.buffer(NonZeroUsize::new(8).unwrap())
}

fn assert_one_allocation(log: &Log, lengths: &[usize]) {
    let log = log.borrow();
    assert_eq!(log.iter().map(|c| c.1).collect::<Vec<_>>(), lengths);
    assert!(
        log.iter().all(|c| c.0 == log[0].0),
        "data pointer changed: {log:?}"
    );
}

#[test]
fn run_keeps_the_buffer_across_full_short_full() {
    let log = Log::default();
    let mut source = scripted(&[8, 3, 8]);
    let mut buffer = buffer(&source);
    pipeline::run(&mut source, &mut Recorder(log.clone()), &mut buffer).unwrap();
    assert_one_allocation(&log, &[8, 3, 8]);
    assert_eq!(buffer.samples_per_channel().get(), 8);
}

#[test]
fn run_builder_keeps_the_buffer_across_full_short_full() {
    let log = Log::default();
    let mut source = scripted(&[8, 3, 8]);
    let mut buffer = buffer(&source);
    pipeline::Run::new()
        .run(&mut source, &mut Recorder(log.clone()), &mut buffer)
        .unwrap();
    assert_one_allocation(&log, &[8, 3, 8]);
    assert_eq!(buffer.samples_per_channel().get(), 8);
}

#[test]
fn take_keeps_the_buffer_when_it_shortens_it() {
    let log = Log::default();
    let mut source = scripted(&[8, 8, 8]).take(Duration::from_millis(12));
    let mut buffer = source.buffer(NonZeroUsize::new(8).unwrap());
    pipeline::run(&mut source, &mut Recorder(log.clone()), &mut buffer).unwrap();
    assert_one_allocation(&log, &[8, 4]);
}

#[test]
fn an_adapter_shortens_a_short_chunk_in_place() {
    let log = Log::default();
    let mut source = scripted(&[8, 5, 8]).process(|_| Ok(()));
    let mut buffer = source.buffer(NonZeroUsize::new(8).unwrap());
    pipeline::run(&mut source, &mut Recorder(log.clone()), &mut buffer).unwrap();
    assert_one_allocation(&log, &[8, 5, 8]);
}

#[test]
fn the_data_keeps_its_place_after_a_short_chunk() {
    let mut source = scripted(&[8, 3, 8]);
    let mut buffer = buffer(&source);
    let before = buffer.as_slice().unwrap().as_ptr();
    pipeline::run(&mut source, &mut Recorder(Log::default()), &mut buffer).unwrap();
    assert_eq!(buffer.as_slice().unwrap().as_ptr(), before);
}

#[test]
fn for_each_chunk_keeps_the_buffer_across_full_short_full() {
    let mut seen = Vec::new();
    scripted(&[8, 3, 8])
        .for_each_chunk(NonZeroUsize::new(8).unwrap(), |chunk| {
            seen.push((
                chunk.as_slice().unwrap().as_ptr(),
                chunk.samples_per_channel().get(),
            ));
            Ok(())
        })
        .unwrap();
    assert_eq!(seen.iter().map(|c| c.1).collect::<Vec<_>>(), [8, 3, 8]);
    assert!(
        seen.iter().all(|c| c.0 == seen[0].0),
        "data pointer changed: {seen:?}"
    );
}
