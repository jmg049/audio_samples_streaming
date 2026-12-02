//! The FLAC sink and sample-rate conversion.

#![cfg(all(feature = "wav", feature = "flac", feature = "resampling"))]

use std::io::Cursor;
use std::num::{NonZeroU32, NonZeroUsize};

use audio_samples::{AudioSamples, I24, sample_rate};
use audio_samples_streaming::{
    AudioSink, AudioStream, FlacFileSink, FlacFileStream, ResampledStream, ResamplingQuality,
    WavFileSink, WavFileStream, pipeline,
};

fn nz(n: u32) -> NonZeroU32 {
    NonZeroU32::new(n).unwrap()
}

fn blank<T: audio_samples::traits::StandardSample + 'static>(
    channels: u32,
    frames: usize,
    rate: u32,
) -> AudioSamples<'static, T> {
    AudioSamples::zeros_multi_channel(nz(channels), NonZeroUsize::new(frames).unwrap(), nz(rate))
}

/// A different sine in each channel.
fn tone(channels: u32, frames: usize, rate: u32) -> AudioSamples<'static, f32> {
    let mut audio = blank::<f32>(channels, frames, rate);
    let flat = audio
        .as_multi_channel_mut()
        .unwrap()
        .as_slice_mut()
        .unwrap();
    for (i, s) in flat.iter_mut().enumerate() {
        let hz = 300.0 * (1 + i / frames) as f32;
        *s = 0.5 * (std::f32::consts::TAU * hz * (i % frames) as f32 / rate as f32).sin();
    }
    audio
}

fn wav(audio: &AudioSamples<'static, f32>) -> Cursor<Vec<u8>> {
    let mut out = Cursor::new(vec![]);
    let channels = audio.num_channels().get() as u16;
    let mut sink =
        WavFileSink::<_, f32>::new_f32(&mut out, channels, audio.sample_rate().get()).unwrap();
    sink.write_chunk(audio).unwrap();
    sink.finalize().unwrap();
    Cursor::new(out.into_inner())
}

fn collect<S: AudioStream<Sample = f32>>(
    source: &mut S,
    buffer: AudioSamples<'static, f32>,
) -> Vec<f32>
where
    S::Error: std::fmt::Debug,
{
    let mut out = Vec::new();
    let mut chunk = buffer;
    while let Some(n) = source.fill_chunk(&mut chunk).unwrap() {
        assert_eq!(n, chunk.samples_per_channel().get(), "the last buffer fits");
        out.extend(chunk.to_interleaved_vec());
    }
    assert!(source.fill_chunk(&mut chunk).unwrap().is_none());
    out
}

#[test]
fn flac_sink_round_trips_in_any_chunk_size() {
    // Ones that fill a block, cross blocks, and leave a short last block.
    for (frames, chunk) in [(10_000, 256), (4096, 4096), (9000, 5000), (3, 1)] {
        let signal = tone(2, frames, 44_100);
        let mut source = WavFileStream::<_, f32>::new(wav(&signal)).unwrap();
        let mut out = Cursor::new(vec![]);
        let sink = FlacFileSink::<_, f32>::new(&mut out, 2, 44_100).unwrap();
        let written =
            pipeline::run_finalized(&mut source, sink, &mut blank(2, chunk, 44_100)).unwrap();
        assert_eq!(written, frames);

        out.set_position(0);
        let mut back = FlacFileStream::<_, f32>::new(out).unwrap();
        assert_eq!(back.total_frames(), frames);
        let back = collect(&mut back, blank(2, chunk, 44_100));
        let want = signal.to_interleaved_vec();
        assert_eq!(back.len(), frames * 2);
        for (a, b) in back.iter().zip(want) {
            assert!((a - b).abs() <= 1.0 / 8_388_608.0, "{a} {b}");
        }
    }
}

#[test]
fn flac_integers_are_exact() {
    let mut chunk = blank::<i16>(1, 5000, 8_000);
    let flat = chunk
        .as_multi_channel_mut()
        .unwrap()
        .as_slice_mut()
        .unwrap();
    for (i, s) in flat.iter_mut().enumerate() {
        *s = (i as i16).wrapping_mul(7919);
    }
    let mut out = Cursor::new(vec![]);
    let mut sink = FlacFileSink::<_, i16>::new(&mut out, 1, 8_000).unwrap();
    sink.write_chunk(&chunk).unwrap();
    assert_eq!(sink.frames_written(), 5000);
    sink.finalize().unwrap();
    out.set_position(0);
    let mut source = FlacFileStream::<_, i16>::new(out).unwrap();
    let mut back = blank::<i16>(1, 5000, 8_000);
    assert_eq!(source.fill_chunk(&mut back).unwrap(), Some(5000));
    assert_eq!(back.to_interleaved_vec(), chunk.to_interleaved_vec());
}

#[test]
fn flac_sink_rejects_what_it_cannot_hold() {
    for (channels, rate) in [(0, 48_000), (9, 48_000), (2, 0), (2, 1_048_576)] {
        assert!(FlacFileSink::<_, f32>::new(Cursor::new(vec![]), channels, rate).is_err());
    }
    let mut sink = FlacFileSink::<_, I24>::new(Cursor::new(vec![]), 2, 48_000).unwrap();
    assert!(sink.write_chunk(&blank(2, 8, 44_100)).is_err());
    assert!(sink.write_chunk(&blank(1, 8, 48_000)).is_err());
    sink.finalize().unwrap();
}

#[test]
fn a_bad_format_leaves_an_existing_file_alone() {
    let path = std::env::temp_dir().join(format!("ass_keep_{}.flac", std::process::id()));
    std::fs::write(&path, b"keep").unwrap();
    assert!(FlacFileSink::<_, f32>::create(&path, 0, 48_000).is_err());
    assert_eq!(std::fs::read(&path).unwrap(), b"keep");
    std::fs::remove_file(&path).ok();
}

#[test]
fn resampling_in_chunks_equals_resampling_at_once() {
    for (from, to) in [
        (44_100, 48_000),
        (48_000, 16_000),
        (22_050, 44_100),
        (8_000, 8_000),
    ] {
        for (channels, input, output) in [(1, 1024, 512), (2, 100, 777), (3, 4096, 4096)] {
            let frames = 10_007;
            let signal = tone(channels, frames, from);
            let quality = ResamplingQuality::High;
            let whole = audio_samples::resample(&signal, nz(to), quality).unwrap();
            let source = WavFileStream::<_, f32>::new(wav(&signal)).unwrap();
            let mut source =
                ResampledStream::new(source, blank(channels, input, from), nz(to), quality)
                    .unwrap();
            let got = collect(&mut source, blank(channels, output, to));
            let want = whole.to_interleaved_vec();
            let frames_out = (frames as u64 * u64::from(to)).div_ceil(u64::from(from));
            assert_eq!(
                got.len() as u64,
                frames_out * u64::from(channels),
                "{from}->{to}"
            );
            for (a, b) in got.iter().zip(want) {
                assert!((a - b).abs() < 1e-5, "{from}->{to}: {a} {b}");
            }
        }
    }
}

#[test]
fn resampling_restarts_after_a_seek() {
    let signal = tone(2, 5000, 44_100);
    let source = WavFileStream::<_, f32>::new(wav(&signal)).unwrap();
    let mut source = ResampledStream::new(
        source,
        blank(2, 256, 44_100),
        nz(48_000),
        ResamplingQuality::Medium,
    )
    .unwrap();
    let first = collect(&mut source, blank(2, 300, 48_000));
    source.restart_with(|s| s.reset()).unwrap();
    assert_eq!(collect(&mut source, blank(2, 300, 48_000)), first);
}

#[test]
fn resampling_checks_the_buffer() {
    let source = WavFileStream::<_, f32>::new(wav(&tone(2, 100, 44_100))).unwrap();
    let mut source = ResampledStream::new(
        source,
        blank(2, 64, 44_100),
        sample_rate!(48000),
        ResamplingQuality::Fast,
    )
    .unwrap();
    assert!(source.fill_chunk(&mut blank(2, 64, 44_100)).is_err());
    assert!(source.fill_chunk(&mut blank(1, 64, 48_000)).is_err());
    assert_eq!(
        source.fill_chunk(&mut blank(2, 64, 48_000)).unwrap(),
        Some(64)
    );
}
