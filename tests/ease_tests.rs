//! The short forms: opening, chaining, saving and reading.
#![allow(
    clippy::unwrap_used,
    clippy::expect_used,
    clippy::panic,
    clippy::unreachable,
    clippy::todo,
    clippy::unimplemented,
    reason = "tests may unwrap and panic"
)]
#![cfg(all(
    feature = "wav",
    feature = "flac",
    feature = "aiff",
    feature = "resampling"
))]

use std::path::PathBuf;
use std::time::Duration;

use audio_samples::{AudioSamples, nzu};
use audio_samples_streaming::{
    AudioFormat, AudioStream, FileStream, StreamingError, StreamingResult, open,
};

struct Scratch(PathBuf);

impl Scratch {
    fn new(name: &str) -> Self {
        Self(std::env::temp_dir().join(format!("ass_ease_{}_{name}", std::process::id())))
    }
}

impl Drop for Scratch {
    fn drop(&mut self) {
        std::fs::remove_file(&self.0).ok();
    }
}

/// Ten thousand stereo frames.
fn ramp(rate: u32) -> AudioSamples<'static, f32> {
    let mut audio = AudioFormat::new(rate, 2)
        .unwrap()
        .buffer::<f32>(nzu!(10000));
    let flat = audio
        .as_multi_channel_mut()
        .unwrap()
        .as_slice_mut()
        .unwrap();
    for (i, s) in flat.iter_mut().enumerate() {
        *s = (i % 10_000) as f32 / 20_000.0 * if i < 10_000 { 1.0 } else { -1.0 };
    }
    audio
}

fn file(name: &str) -> Scratch {
    let path = Scratch::new(name);
    audio_samples_io::write(&path.0, &ramp(44_100)).unwrap();
    path
}

#[test]
fn any_file_type_opens_and_reads() {
    for ext in ["wav", "flac", "aiff"] {
        let path = file(&format!("any.{ext}"));
        let source = open(&path.0).unwrap();
        assert_eq!(source.format(), AudioFormat::new(44_100, 2).unwrap());
        assert_eq!(source.total_frames(), Some(10_000));
        let got = source.read_to_end().unwrap().to_interleaved_vec();
        for (a, b) in got.iter().zip(ramp(44_100).to_interleaved_vec()) {
            assert!((a - b).abs() < 1e-6, "{ext}");
        }
        assert_eq!(got.len().get(), 20_000);
    }
}

#[test]
fn steps_chain_and_save() {
    let (from, to) = (file("chain.wav"), Scratch::new("chain_out.flac"));
    let frames = open(&from.0)
        .unwrap()
        .take(Duration::from_millis(100))
        .process(|chunk| {
            chunk.apply(|s| s * 0.5);
            Ok(())
        })
        .resample(22_050)
        .unwrap()
        .save(&to.0)
        .unwrap();
    assert_eq!(frames, 2205);
    let back = open(&to.0).unwrap();
    assert_eq!(back.format().sample_rate.get(), 22_050);
    assert_eq!(back.total_frames(), Some(2205));
}

#[test]
fn processing_matches_the_samples() {
    let path = file("half.wav");
    let half = |chunk: &mut AudioSamples<'static, f32>| -> StreamingResult<()> {
        chunk.apply(|s| s * 0.5);
        Ok(())
    };
    let got = open(&path.0).unwrap().process(half).read_to_end().unwrap();
    for (a, b) in got
        .to_interleaved_vec()
        .iter()
        .zip(ramp(44_100).to_interleaved_vec())
    {
        assert_eq!(*a, b * 0.5);
    }
}

#[test]
fn processing_must_keep_the_shape() {
    let path = file("shape.wav");
    let result = open(&path.0)
        .unwrap()
        .process(|chunk| {
            *chunk = AudioFormat::of(chunk).buffer(nzu!(1));
            Ok(())
        })
        .read_to_end();
    assert!(matches!(result, Err(StreamingError::FormatMismatch(_))));
}

#[test]
fn saving_keeps_the_sample_type() {
    let (from, to) = (file("type.wav"), Scratch::new("type_out.wav"));
    FileStream::<i16>::open(&from.0)
        .unwrap()
        .save(&to.0)
        .unwrap();
    assert_eq!(std::fs::read(&to.0).unwrap()[34], 16);
}

#[test]
fn a_borrowed_source_carries_on() {
    let path = file("borrow.wav");
    let mut source = open(&path.0).unwrap();
    let first = (&mut source)
        .take(Duration::from_secs(1) / 10)
        .read_to_end()
        .unwrap();
    assert_eq!(first.samples_per_channel().get(), 4410);
    assert_eq!(source.remaining_frames(), Some(10_000 - 4410));
    source.seek_to_frame(9_990).unwrap();
    let mut sizes = Vec::new();
    let total = source.for_each_chunk(nzu!(4), |chunk| {
        sizes.push(chunk.samples_per_channel().get());
        Ok(())
    });
    assert_eq!((total.unwrap(), sizes), (10, vec![4, 4, 2]));
}

#[test]
fn mistakes_are_errors() {
    assert!(matches!(
        open("/no/such/file.wav"),
        Err(StreamingError::Io(_)) | Err(StreamingError::AudioIO(_))
    ));
    let path = file("mistake.wav");
    let source = || open(&path.0).unwrap();
    assert!(source().save("out.mp3").is_err());
    assert!(source().save("no_extension").is_err());
    assert!(source().resample(0).is_err());
    assert!(matches!(
        source().take(Duration::ZERO).read_to_end(),
        Err(StreamingError::Exhausted)
    ));
    assert_eq!(
        source()
            .take(Duration::MAX)
            .read_to_end()
            .unwrap()
            .samples_per_channel()
            .get(),
        10_000
    );
    assert!(AudioFormat::new(0, 2).is_err() && AudioFormat::new(8_000, 0).is_err());
}
