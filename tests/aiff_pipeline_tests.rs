//! AIFF source integration tests, mirroring `pipeline_tests.rs`'s FLAC coverage.
#![allow(
    clippy::unwrap_used,
    clippy::expect_used,
    clippy::panic,
    clippy::unreachable,
    clippy::todo,
    clippy::unimplemented,
    reason = "tests may unwrap and panic"
)]
#![cfg(all(feature = "aiff", feature = "wav"))]

use std::num::{NonZeroU32, NonZeroUsize};
use std::path::PathBuf;

use audio_samples::AudioSamples;
use audio_samples_streaming::{AiffFileStream, AudioStream, WavFileSink, pipeline};

const FRAMES: usize = 1000; // 1000 % 256 != 0 → final chunk is partial
const CHUNK: usize = 256;
const SAMPLE_RATE: u32 = 44_100;

fn tmp(name: &str) -> PathBuf {
    std::env::temp_dir().join(name)
}

fn stereo_signal() -> AudioSamples<'static, f32> {
    let mut audio = AudioSamples::<f32>::zeros_multi_channel(
        NonZeroU32::new(2).unwrap(),
        NonZeroUsize::new(FRAMES).unwrap(),
        NonZeroU32::new(SAMPLE_RATE).unwrap(),
    );
    let flat = audio
        .as_multi_channel_mut()
        .expect("multi")
        .as_slice_mut()
        .expect("contiguous");
    for i in 0..FRAMES {
        flat[i] = i as f32 / FRAMES as f32; // ch 0
        flat[FRAMES + i] = -(i as f32) / FRAMES as f32; // ch 1
    }
    audio
}

fn chunk_buffer(channels: u32) -> AudioSamples<'static, f32> {
    AudioSamples::<f32>::zeros_multi_channel(
        NonZeroU32::new(channels).unwrap(),
        NonZeroUsize::new(CHUNK).unwrap(),
        NonZeroU32::new(SAMPLE_RATE).unwrap(),
    )
}

fn flat_samples(audio: &AudioSamples<'static, f32>) -> Vec<f32> {
    audio.to_interleaved_vec().into_iter().collect()
}

#[test]
fn aiff_source_streams_incrementally_and_matches_full_decode() {
    let input = tmp("ass_aiff_src.aiff");
    let signal = stereo_signal();
    audio_samples_io::write(&input, &signal).expect("write aiff");

    let expected = audio_samples_io::read::<_, f32>(&input).expect("full decode");

    let mut source = AiffFileStream::<_, f32>::open(&input).expect("open aiff stream");
    assert_eq!(source.sample_rate().get(), SAMPLE_RATE);
    assert_eq!(source.num_channels().get(), 2);
    assert_eq!(source.total_frames(), Some(FRAMES));

    let mut got: Vec<Vec<f32>> = vec![Vec::new(); 2];
    let mut buffer = chunk_buffer(2);
    while let Some(n) = source.fill_chunk(&mut buffer).expect("fill_chunk") {
        let stride = buffer.samples_per_channel().get();
        let flat = buffer
            .as_multi_channel()
            .expect("multi")
            .as_slice()
            .expect("contiguous");
        for (ch, sink) in got.iter_mut().enumerate() {
            sink.extend_from_slice(&flat[ch * stride..ch * stride + n]);
        }
    }

    let expected_flat = flat_samples(&expected);
    let expected_ch =
        |c: usize| -> Vec<f32> { expected_flat.iter().copied().skip(c).step_by(2).collect() };
    assert_eq!(got[0], expected_ch(0), "channel 0 mismatch");
    assert_eq!(got[1], expected_ch(1), "channel 1 mismatch");

    std::fs::remove_file(&input).ok();
}

#[test]
fn aiff_source_seek_and_reset() {
    let input = tmp("ass_aiff_seek.aiff");
    let signal = stereo_signal();
    audio_samples_io::write(&input, &signal).expect("write aiff");

    let mut source = AiffFileStream::<_, f32>::open(&input).expect("open");
    assert_eq!(source.remaining_frames(), Some(FRAMES));

    source.seek_to_frame(FRAMES - 10).expect("seek");
    assert_eq!(source.remaining_frames(), Some(10));
    let mut buffer = chunk_buffer(2);
    let n = source
        .fill_chunk(&mut buffer)
        .expect("fill")
        .expect("frames");
    assert_eq!(n, 10, "only the remaining frames should be produced");
    assert!(
        source.fill_chunk(&mut buffer).expect("fill").is_none(),
        "exhausted"
    );

    source.reset().expect("reset");
    assert_eq!(source.remaining_frames(), Some(FRAMES));
    let mut buffer = chunk_buffer(2);
    let n = source
        .fill_chunk(&mut buffer)
        .expect("fill")
        .expect("frames");
    assert_eq!(n, CHUNK);

    std::fs::remove_file(&input).ok();
}

#[test]
fn aiff_to_wav_pipeline_round_trips() {
    let input = tmp("ass_aiff2wav_in.aiff");
    let output = tmp("ass_aiff2wav_out.wav");
    let signal = stereo_signal();
    audio_samples_io::write(&input, &signal).expect("write aiff");
    let expected = audio_samples_io::read::<_, f32>(&input).expect("decode input");

    let mut source = AiffFileStream::<_, f32>::open(&input).expect("open aiff");
    let sink = WavFileSink::<_, f32>::new_f32(
        std::io::BufWriter::new(std::fs::File::create(&output).expect("create")),
        2,
        SAMPLE_RATE,
    )
    .expect("create sink");

    let mut buffer = chunk_buffer(2);
    let frames = pipeline::run_finalized(&mut source, sink, &mut buffer).expect("pipeline");
    assert_eq!(frames, FRAMES);

    let back = audio_samples_io::read::<_, f32>(&output).expect("read output");
    assert_eq!(back.samples_per_channel().get(), FRAMES);
    assert_eq!(flat_samples(&back), flat_samples(&expected));

    std::fs::remove_file(&input).ok();
    std::fs::remove_file(&output).ok();
}
