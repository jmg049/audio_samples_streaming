//! In-memory and generated sources, the tee sink and overlapping windows.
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

use audio_samples::{AudioSamples, nzu};
use audio_samples_streaming::{
    AudioFormat, AudioSink, AudioStream, Generator, MemoryStream, StopHandle, StreamingError,
    StreamingResult, Tee,
};
use non_empty_slice::NonEmptyVec;

fn format(channels: u32) -> AudioFormat {
    AudioFormat::new(8_000, channels).unwrap()
}

/// Channel `c`, frame `i` holds `c * 10_000 + i`.
fn numbered(channels: u32, frames: usize) -> AudioSamples<'static, f32> {
    let mut interleaved = Vec::new();
    for i in 0..frames {
        for c in 0..channels {
            interleaved.push((c * 10_000) as f32 + i as f32);
        }
    }
    let f = format(channels);
    AudioSamples::from_interleaved_vec(
        NonEmptyVec::new(interleaved).unwrap(),
        f.channels,
        f.sample_rate,
    )
    .unwrap()
}

/// Keeps every chunk, interleaved, and records calls.
#[derive(Clone, Default)]
struct Collect {
    samples: Rc<RefCell<Vec<f32>>>,
    finalized: Rc<RefCell<bool>>,
    fail_writes: bool,
    stop: Option<StopHandle>,
}

impl AudioSink for Collect {
    type Sample = f32;
    type Error = StreamingError;

    fn write_chunk(&mut self, chunk: &AudioSamples<'static, f32>) -> StreamingResult<()> {
        if self.fail_writes {
            return Err(StreamingError::Parameter("refused".into()));
        }
        self.samples.borrow_mut().extend(chunk.to_interleaved_vec());
        Ok(())
    }

    fn stop_handle(&self) -> Option<StopHandle> {
        self.stop.clone()
    }

    fn flush(&mut self) -> StreamingResult<()> {
        Ok(())
    }

    fn finalize(self) -> StreamingResult<()> {
        *self.finalized.borrow_mut() = true;
        Ok(())
    }
}

#[test]
fn memory_reads_everything_in_order() {
    for channels in [1, 2, 5] {
        let audio = numbered(channels, 1_000);
        let expected: Vec<f32> = audio.to_interleaved_vec().into_iter().collect();
        for chunk in [1, 7, 256, 1_000, 4_096] {
            let mut got = Vec::new();
            let frames = MemoryStream::new(audio.clone())
                .for_each_chunk(NonZeroUsize::new(chunk).unwrap(), |c| {
                    got.extend(c.to_interleaved_vec());
                    Ok(())
                })
                .unwrap();
            assert_eq!(frames, 1_000);
            assert_eq!(got, expected, "{channels} channels, chunks of {chunk}");
        }
    }
}

#[test]
fn memory_fills_a_one_channel_buffer_made_with_zeros_multi_channel() {
    let mut source = MemoryStream::new(numbered(1, 10));
    let mut buffer = source.buffer(nzu!(4));
    assert_eq!(source.fill_chunk(&mut buffer).unwrap(), Some(4));
    assert_eq!(
        buffer.to_interleaved_vec().to_vec(),
        vec![0.0, 1.0, 2.0, 3.0]
    );
}

#[test]
fn memory_seeks_and_rejects_another_format() {
    let mut source = MemoryStream::new(numbered(2, 10));
    source.seek_to_frame(8).unwrap();
    assert_eq!(source.remaining_frames(), 2);
    assert!(source.seek_to_frame(11).is_err());
    let mut buffer = format(2).buffer(nzu!(4));
    assert_eq!(source.fill_chunk(&mut buffer).unwrap(), Some(2));
    assert_eq!(source.fill_chunk(&mut buffer).unwrap(), None);
    source.reset();
    let mut wrong = format(1).buffer::<f32>(nzu!(4));
    assert!(matches!(
        source.fill_chunk(&mut wrong),
        Err(StreamingError::FormatMismatch(_))
    ));
}

#[test]
fn a_generator_numbers_frames_across_chunks() {
    let mut got = Vec::new();
    Generator::new(format(2), |first, channel, samples: &mut [f32]| {
        for (i, s) in samples.iter_mut().enumerate() {
            *s = (channel * 10_000) as f32 + (first + i as u64) as f32;
        }
    })
    .take(Duration::from_millis(125))
    .for_each_chunk(nzu!(300), |c| {
        got.extend(c.to_interleaved_vec());
        Ok(())
    })
    .unwrap();
    let expected: Vec<f32> = numbered(2, 1_000)
        .to_interleaved_vec()
        .into_iter()
        .collect();
    assert_eq!(got, expected);
}

#[test]
fn a_sine_matches_the_formula_and_silence_is_silent() {
    let tone = Generator::<f64, _>::sine(format(1), 1_000.0, 0.5)
        .take(Duration::from_millis(10))
        .read_to_end()
        .unwrap();
    for (i, s) in tone.to_interleaved_vec().iter().enumerate() {
        let want = 0.5 * (std::f64::consts::TAU * 1_000.0 * i as f64 / 8_000.0).sin();
        assert!((s - want).abs() < 1e-12);
    }
    let quiet = Generator::<i16, _>::silence(format(2))
        .take(Duration::from_millis(10))
        .read_to_end()
        .unwrap();
    assert!(quiet.to_interleaved_vec().iter().all(|&s| s == 0));
}

#[test]
fn a_tee_writes_to_every_sink_and_finalizes_them() {
    let (a, b, c) = (Collect::default(), Collect::default(), Collect::default());
    let frames = MemoryStream::new(numbered(2, 1_000))
        .write_to(Tee::new(a.clone(), b.clone()).and(c.clone()))
        .unwrap();
    assert_eq!(frames, 1_000);
    let expected: Vec<f32> = numbered(2, 1_000)
        .to_interleaved_vec()
        .into_iter()
        .collect();
    for sink in [&a, &b, &c] {
        assert_eq!(*sink.samples.borrow(), expected);
        assert!(*sink.finalized.borrow());
    }
}

#[test]
fn a_tee_reports_a_failed_write_and_still_finalizes_both() {
    let good = Collect::default();
    let bad = Collect {
        fail_writes: true,
        ..Collect::default()
    };
    let mut tee = Tee::new(good.clone(), bad.clone());
    let chunk = numbered(1, 4);
    assert!(tee.write_chunk(&chunk).is_err());
    tee.finalize().unwrap();
    assert!(*good.finalized.borrow() && *bad.finalized.borrow());
}

#[test]
fn a_tee_stop_handle_stops_every_sink_that_has_one() {
    let with_stop = || Collect {
        stop: Some(StopHandle::new()),
        ..Collect::default()
    };
    let (a, b, c) = (with_stop(), Collect::default(), with_stop());
    assert!(
        Tee::new(b.clone(), Collect::default())
            .stop_handle()
            .is_none()
    );

    let tee = Tee::new(a.clone(), b.clone()).and(c.clone());
    let handle = tee.stop_handle().unwrap();
    handle.stop();
    assert!(a.stop.unwrap().is_stopped());
    assert!(c.stop.unwrap().is_stopped());
    assert!(handle.is_stopped());
}

/// Windows taken straight from the whole signal, padded with zeros.
fn expected_windows(audio: &AudioSamples<'static, f32>, size: usize, hop: usize) -> Vec<Vec<f32>> {
    let channels = audio.num_channels().get() as usize;
    let total = audio.samples_per_channel().get();
    let planar = audio.as_slice().unwrap();
    let mut out = Vec::new();
    let mut start = 0;
    loop {
        let mut window = Vec::new();
        for c in 0..channels {
            for i in start..start + size {
                window.push(if i < total {
                    planar[c * total + i]
                } else {
                    0.0
                });
            }
        }
        out.push(window);
        if start + size >= total {
            return out;
        }
        start += hop;
    }
}

#[test]
fn windows_overlap_as_asked() {
    for channels in [1, 3] {
        let audio = numbered(channels, 1_000);
        for (size, hop) in [
            (400, 200),
            (256, 256),
            (256, 100),
            (7, 1),
            (2_000, 500),
            (1_000, 1),
        ] {
            let mut got = Vec::new();
            let count = MemoryStream::new(audio.clone())
                .for_each_window(
                    NonZeroUsize::new(size).unwrap(),
                    NonZeroUsize::new(hop).unwrap(),
                    |w| {
                        got.push(w.as_slice().unwrap().to_vec());
                        Ok(())
                    },
                )
                .unwrap();
            let expected = expected_windows(&audio, size, hop);
            assert_eq!(count, expected.len(), "{size}/{hop}");
            assert_eq!(got, expected, "{size}/{hop}");
        }
    }
}

#[test]
fn a_hop_longer_than_the_window_is_an_error() {
    let result = MemoryStream::new(numbered(1, 10)).for_each_window(nzu!(4), nzu!(5), |_| Ok(()));
    assert!(matches!(result, Err(StreamingError::Parameter(_))));
}
