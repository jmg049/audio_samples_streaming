//! Ogg Opus sources and sinks.
#![allow(
    clippy::unwrap_used,
    clippy::expect_used,
    clippy::panic,
    clippy::unreachable,
    clippy::todo,
    clippy::unimplemented,
    reason = "tests may unwrap and panic"
)]
#![cfg(feature = "opus")]

use std::io::Cursor;
use std::num::NonZeroUsize;
use std::time::Duration;

use audio_samples::AudioSamples;
use audio_samples_io::opus::{OPUS_INPUT_RATES, OpusReadOptions};
use audio_samples_streaming::{
    AudioFormat, AudioSink, AudioStream, Generator, MemoryStream, OpusFileSink, OpusFileStream,
};

fn tone(sample_rate: u32, channels: u32) -> AudioSamples<'static, f32> {
    let format = AudioFormat::new(sample_rate, channels).unwrap();
    Generator::<f32, _>::sine(format, 440.0, 0.5)
        .take(Duration::from_millis(500))
        .read_to_end()
        .unwrap()
}

/// Encode `audio` to Ogg Opus bytes at its own sample rate.
fn encode(audio: &AudioSamples<'static, f32>) -> Vec<u8> {
    let mut out = Vec::new();
    let channels = audio.num_channels().get() as u16;
    let rate = audio.sample_rate().get();
    let sink = OpusFileSink::<_, f32>::new(&mut out, channels, rate).unwrap();
    MemoryStream::new(audio.clone()).write_to(sink).unwrap();
    out
}

#[test]
fn opus_round_trips_in_chunks() {
    for channels in [1, 2] {
        let audio = tone(48_000, channels);
        let bytes = encode(&audio);
        let source = OpusFileStream::<_, f32>::new(Cursor::new(bytes)).unwrap();
        assert_eq!(source.format(), AudioFormat::of(&audio));
        assert_eq!(source.total_frames(), audio.samples_per_channel().get());
        let decoded = source.read_to_end().unwrap();
        assert_eq!(decoded.samples_per_channel(), audio.samples_per_channel());

        // Opus is lossy. Past the encoder's start-up, the decoded tone stays close.
        let (want, got) = (audio.to_interleaved_vec(), decoded.to_interleaved_vec());
        let skip = 4_800 * channels as usize;
        let error: f32 = want[skip..]
            .iter()
            .zip(&got[skip..])
            .map(|(a, b)| (a - b).powi(2))
            .sum();
        let signal: f32 = want[skip..].iter().map(|a| a * a).sum();
        assert!(
            error < signal * 0.01,
            "{channels} channels: SNR below 20 dB"
        );
    }
}

#[test]
fn chunked_reads_match_the_whole_file_reader() {
    let bytes = encode(&tone(48_000, 2));
    let path = std::env::temp_dir().join("ass_chunks.opus");
    std::fs::write(&path, &bytes).unwrap();
    let whole = audio_samples_io::read::<_, f32>(&path).unwrap();
    for chunk in [1, 960, 4_096] {
        let mut got = Vec::new();
        OpusFileStream::<_, f32>::new(Cursor::new(bytes.clone()))
            .unwrap()
            .for_each_chunk(NonZeroUsize::new(chunk).unwrap(), |c| {
                got.extend(c.to_interleaved_vec());
                Ok(())
            })
            .unwrap();
        assert_eq!(
            got,
            whole.to_interleaved_vec().to_vec(),
            "chunks of {chunk}"
        );
    }
}

#[test]
fn audio_at_an_unsupported_rate_is_an_error() {
    let err = OpusFileSink::<_, f32>::new(Vec::new(), 2, 44_100)
        .err()
        .expect("44.1 kHz is refused");
    assert!(err.to_string().contains("resample"), "{err}");

    // A chunk at another rate than the sink's is refused, not resampled.
    let mut sink = OpusFileSink::<_, f32>::new(Vec::new(), 2, 48_000).unwrap();
    let err = sink.write_chunk(&tone(44_100, 2)).unwrap_err();
    assert!(err.to_string().contains("resample"), "{err}");
    assert_eq!(sink.frames_written(), 0);

    assert!(OpusFileSink::<_, f32>::new(Vec::new(), 3, 48_000).is_err());
}

#[test]
fn every_input_rate_reads_back_at_its_own_rate() {
    for rate in OPUS_INPUT_RATES {
        for channels in [1, 2] {
            let audio = tone(rate, channels);
            let frames = audio.samples_per_channel().get();
            let mut out = Vec::new();
            let sink = OpusFileSink::<_, f32>::new(&mut out, channels as u16, rate).unwrap();
            MemoryStream::new(audio).write_to(sink).unwrap();

            let decoded = OpusFileStream::<_, f32>::new(Cursor::new(out))
                .unwrap()
                .read_to_end()
                .unwrap();
            assert_eq!(decoded.sample_rate().get(), rate, "{rate} Hz");
            assert_eq!(decoded.num_channels().get(), channels, "{rate} Hz");
            assert_eq!(
                decoded.samples_per_channel().get(),
                frames,
                "{rate} Hz, {channels} channels"
            );
        }
    }
}

#[test]
fn explicit_decode_rate_scales_the_frames() {
    let audio = tone(16_000, 1);
    let frames = audio.samples_per_channel().get();
    let bytes = encode(&audio);

    let at_header = OpusFileStream::<_, f32>::new(Cursor::new(bytes.clone())).unwrap();
    assert_eq!(at_header.sample_rate().get(), 16_000);
    assert_eq!(at_header.total_frames(), frames);

    let options = OpusReadOptions {
        sample_rate: Some(48_000),
    };
    let mut at_48k =
        OpusFileStream::<_, f32>::new_with_options(Cursor::new(bytes.clone()), options).unwrap();
    assert_eq!(at_48k.sample_rate().get(), 48_000);
    assert_eq!(at_48k.format().sample_rate.get(), 48_000);
    assert_eq!(at_48k.total_frames(), frames * 3);
    at_48k.seek_to_frame(frames).unwrap();
    assert_eq!(at_48k.remaining_frames(), frames * 2);
    let decoded = at_48k.read_to_end().unwrap();
    assert_eq!(decoded.samples_per_channel().get(), frames * 2);

    let path = std::env::temp_dir().join("ass_opts_16k.opus");
    std::fs::write(&path, &bytes).unwrap();
    let opened = OpusFileStream::<_, f32>::open_with_options(&path, options).unwrap();
    assert_eq!(opened.total_frames(), frames * 3);

    let bad = OpusReadOptions {
        sample_rate: Some(44_100),
    };
    assert!(OpusFileStream::<_, f32>::new_with_options(Cursor::new(bytes), bad).is_err());
    assert!(OpusFileStream::<_, f32>::open_with_options(&path, bad).is_err());
}

#[test]
fn create_checks_the_rate_before_touching_the_file() {
    let path = std::env::temp_dir().join("ass_keep.opus");
    std::fs::write(&path, b"keep").unwrap();
    assert!(OpusFileSink::<_, f32>::create(&path, 1, 44_100).is_err());
    assert_eq!(std::fs::read(&path).unwrap(), b"keep");
}

#[test]
fn seek_and_reset() {
    let bytes = encode(&tone(48_000, 1));
    let mut source = OpusFileStream::<_, f32>::new(Cursor::new(bytes)).unwrap();
    let total = source.total_frames();
    source.seek_to_frame(10_000).unwrap();
    assert_eq!(source.remaining_frames(), total - 10_000);
    assert_eq!(
        source.read_to_end().unwrap().samples_per_channel().get(),
        total - 10_000
    );

    let mut source = OpusFileStream::<_, f32>::new(Cursor::new(encode(&tone(48_000, 1)))).unwrap();
    let mut buffer = source.buffer(NonZeroUsize::new(1_000).unwrap());
    source.fill_chunk(&mut buffer).unwrap();
    source.reset().unwrap();
    assert_eq!(source.remaining_frames(), total);
    assert!(source.seek_to_frame(total + 1).is_err());
}

#[test]
fn open_and_save_pick_opus_by_name() {
    let path = std::env::temp_dir().join("ass_by_name.opus");
    let audio = tone(48_000, 2);
    let frames = MemoryStream::new(audio.clone()).save(&path).unwrap();
    assert_eq!(frames, audio.samples_per_channel().get());
    let source = audio_samples_streaming::open(&path).unwrap();
    assert_eq!(source.format(), AudioFormat::of(&audio));
    assert_eq!(source.total_frames(), Some(frames));

    let rate_44k = std::env::temp_dir().join("ass_44k.opus");
    assert!(MemoryStream::new(tone(44_100, 2)).save(&rate_44k).is_err());
}

#[cfg(feature = "resampling")]
#[test]
fn resample_first_then_write() {
    let source = MemoryStream::new(tone(16_000, 1)).resample(48_000).unwrap();
    let mut out = Vec::new();
    let sink = OpusFileSink::<_, f32>::new(&mut out, 1, 48_000).unwrap();
    let frames = source.write_to(sink).unwrap();
    let decoded = OpusFileStream::<_, f32>::new(Cursor::new(out)).unwrap();
    assert_eq!(decoded.total_frames(), frames);
}
