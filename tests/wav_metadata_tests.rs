//! LIST/INFO tags and cue points written by the WAV sinks.
#![allow(
    clippy::unwrap_used,
    clippy::expect_used,
    clippy::panic,
    clippy::unreachable,
    clippy::todo,
    clippy::unimplemented,
    reason = "tests may unwrap and panic"
)]
#![cfg(feature = "wav")]

use std::io::Cursor;
use std::time::Duration;

use audio_samples::AudioSamples;
use audio_samples_io::OpenOptions;
use audio_samples_io::traits::{AudioFile, AudioFileRead};
use audio_samples_io::wav::chunks::ChunkID;
use audio_samples_io::wav::list_info::InfoMetadata;
use audio_samples_io::wav::{CuePoint, WavFile, WavMetadata};
use audio_samples_streaming::sinks::wav::WavPipeSink;
use audio_samples_streaming::{
    AudioFormat, AudioSink, AudioStream, Generator, MemoryStream, WavFileSink,
};

fn metadata() -> WavMetadata {
    WavMetadata {
        info: Some(InfoMetadata {
            title: Some("Tone".to_string()),
            artist: Some("Generator".to_string()),
            ..Default::default()
        }),
        cue_points: vec![CuePoint {
            id: 1,
            position: 0,
            data_chunk_id: ChunkID::new(b"data"),
            chunk_start: 0,
            block_start: 0,
            sample_offset: 100,
        }],
    }
}

/// 1001 frames of mono `i16`, so the data is not a whole number of 4-byte words.
fn tone() -> AudioSamples<'static, i16> {
    let format = AudioFormat::new(8_000, 1).unwrap();
    Generator::<i16, _>::sine(format, 440.0, 0.5)
        .take(Duration::from_micros(125_125))
        .read_to_end()
        .unwrap()
}

/// Write all of `audio` to `sink` and finalize it.
fn write(audio: AudioSamples<'static, i16>, sink: impl AudioSink<Sample = i16>) {
    MemoryStream::new(audio).write_to(sink).unwrap();
}

/// Read `bytes` back as a WAV file and check the audio and the metadata.
fn check(name: &str, bytes: &[u8]) {
    let path = std::env::temp_dir().join(name);
    std::fs::write(&path, bytes).unwrap();
    let wav = <WavFile as AudioFile>::open_with_options(&path, OpenOptions::default()).unwrap();
    let info = wav
        .list()
        .unwrap()
        .expect("a LIST chunk")
        .info_metadata()
        .expect("an INFO list")
        .unwrap();
    let cue_points = wav
        .cue()
        .unwrap()
        .expect("a cue chunk")
        .cue_points()
        .unwrap();
    let read = WavMetadata {
        info: Some(info),
        cue_points,
    };
    assert_eq!(read, metadata(), "{name}");
    let audio = <WavFile as AudioFileRead>::read::<i16>(&wav).unwrap();
    assert_eq!(audio.as_slice(), tone().as_slice(), "{name}");
}

#[test]
fn the_file_sink_writes_metadata() {
    let mut out = Cursor::new(Vec::new());
    let mut sink = WavFileSink::<_, i16>::new_i16(&mut out, 1, 8_000).unwrap();
    sink.set_metadata(&metadata()).unwrap();
    write(tone(), sink);
    check("ass_meta_file.wav", out.get_ref());
}

#[test]
fn the_pipe_sink_writes_metadata() {
    let audio = tone();
    let frames = audio.samples_per_channel().get();
    let mut out = Vec::new();
    let sink = WavPipeSink::<_, i16>::with_metadata(
        &mut out,
        AudioFormat::of(&audio),
        Some(frames),
        &metadata(),
    )
    .unwrap();
    write(audio, sink);
    check("ass_meta_pipe.wav", &out);
}

#[test]
fn the_pipe_sink_needs_a_length_for_metadata() {
    let format = AudioFormat::new(8_000, 1).unwrap();
    let sink = WavPipeSink::<_, i16>::with_metadata(Vec::new(), format, None, &metadata());
    assert!(sink.is_err());
    let empty =
        WavPipeSink::<_, i16>::with_metadata(Vec::new(), format, None, &WavMetadata::default());
    assert!(empty.is_ok());
}

#[test]
fn empty_metadata_changes_nothing() {
    let audio = tone();
    let frames = audio.samples_per_channel().get();
    let format = AudioFormat::of(&audio);
    let (mut plain, mut empty) = (Vec::new(), Vec::new());
    write(
        audio.clone(),
        WavPipeSink::<_, i16>::new(&mut plain, format, Some(frames)).unwrap(),
    );
    write(
        audio,
        WavPipeSink::<_, i16>::with_metadata(
            &mut empty,
            format,
            Some(frames),
            &WavMetadata::default(),
        )
        .unwrap(),
    );
    assert_eq!(plain, empty);
}
