//! Sources that cannot seek and WAV output that does not seek.
#![allow(
    clippy::unwrap_used,
    clippy::expect_used,
    clippy::panic,
    clippy::unreachable,
    clippy::todo,
    clippy::unimplemented,
    reason = "tests may unwrap and panic"
)]
#![cfg(all(feature = "wav", feature = "flac", feature = "aiff"))]

use std::io::{Read, Write};
use std::time::Duration;

use audio_samples::{AudioSamples, nzu};
use audio_samples_streaming::sinks::wav::WavPipeSink;
use audio_samples_streaming::{
    AiffFileStream, AudioFormat, AudioSink, AudioStream, FlacFileStream, Generator, MemoryStream,
    WavFileStream,
};

/// A reader with no `Seek` that returns at most 7 bytes a read.
struct Pipe<'a>(&'a [u8]);

impl Read for Pipe<'_> {
    fn read(&mut self, buf: &mut [u8]) -> std::io::Result<usize> {
        let n = buf.len().min(self.0.len()).min(7);
        buf[..n].copy_from_slice(&self.0[..n]);
        self.0 = &self.0[n..];
        Ok(n)
    }
}

/// A reader that can seek and returns at most 7 bytes a read.
struct Trickle(std::io::Cursor<Vec<u8>>);

impl Read for Trickle {
    fn read(&mut self, buf: &mut [u8]) -> std::io::Result<usize> {
        let n = buf.len().min(7);
        self.0.read(&mut buf[..n])
    }
}

impl std::io::Seek for Trickle {
    fn seek(&mut self, pos: std::io::SeekFrom) -> std::io::Result<u64> {
        self.0.seek(pos)
    }
}

/// A writer with no `Seek`.
#[derive(Default)]
struct Out(Vec<u8>);

impl Write for Out {
    fn write(&mut self, buf: &[u8]) -> std::io::Result<usize> {
        self.0.extend_from_slice(buf);
        Ok(buf.len())
    }
    fn flush(&mut self) -> std::io::Result<()> {
        Ok(())
    }
}

fn tone() -> AudioSamples<'static, i16> {
    let format = AudioFormat::new(8_000, 2).unwrap();
    Generator::<i16, _>::sine(format, 440.0, 0.5)
        .take(Duration::from_millis(125))
        .read_to_end()
        .unwrap()
}

fn read_all<S: AudioStream<Sample = i16>>(source: S) -> Vec<i16>
where
    S::Sample: 'static,
{
    source.read_to_end().unwrap().to_interleaved_vec().to_vec()
}

#[test]
fn wav_through_a_pipe_both_ways() {
    let audio = tone();
    let expected = audio.to_interleaved_vec().to_vec();
    for frames in [None, Some(1_000)] {
        let mut out = Out::default();
        let mut sink =
            WavPipeSink::<_, i16>::new(&mut out, AudioFormat::of(&audio), frames).unwrap();
        // Two chunks of 400 and 600 frames.
        let mut source = MemoryStream::new(audio.clone());
        let mut buffer = source.buffer(nzu!(400));
        source.fill_chunk(&mut buffer).unwrap();
        sink.write_chunk(&buffer).unwrap();
        let mut buffer = source.buffer(nzu!(600));
        source.fill_chunk(&mut buffer).unwrap();
        sink.write_chunk(&buffer).unwrap();
        assert_eq!(sink.frames_written(), 1_000);
        sink.finalize().unwrap();

        let source = WavFileStream::<_, i16>::new_forward_only(Pipe(&out.0)).unwrap();
        assert_eq!(source.format(), AudioFormat::of(&audio));
        assert_eq!(source.total_frames(), frames);
        assert_eq!(read_all(source), expected, "length {frames:?}");
    }
}

#[test]
fn a_known_length_is_kept() {
    let audio = tone();
    let format = AudioFormat::of(&audio);
    let mut short = WavPipeSink::<_, i16>::new(Out::default(), format, Some(2_000)).unwrap();
    short.write_chunk(&audio).unwrap();
    assert!(short.finalize().is_err());

    let mut long = WavPipeSink::<_, i16>::new(Out::default(), format, Some(999)).unwrap();
    assert!(long.write_chunk(&audio).is_err());
}

#[test]
fn another_sample_rate_is_refused() {
    let audio = tone();
    let format = AudioFormat::new(16_000, 2).unwrap();
    let mut sink = WavPipeSink::<_, i16>::new(Out::default(), format, None).unwrap();
    assert!(sink.write_chunk(&audio).is_err());
}

#[test]
fn flac_and_aiff_read_forward_only() {
    let audio = tone();
    let expected = audio.to_interleaved_vec().to_vec();
    let dir = std::env::temp_dir();
    for name in ["ass_forward.flac", "ass_forward.aiff"] {
        let path = dir.join(name);
        audio_samples_io::write(&path, &audio).unwrap();
        let bytes = std::fs::read(&path).unwrap();
        let got = if name.ends_with("flac") {
            read_all(FlacFileStream::<_, i16>::new_forward_only(Pipe(&bytes)).unwrap())
        } else {
            read_all(AiffFileStream::<_, i16>::new_forward_only(Pipe(&bytes)).unwrap())
        };
        assert_eq!(got, expected, "{name}");
    }
}

#[test]
fn pipeline_into_a_pipe() {
    let audio = tone();
    let mut out = Out::default();
    let sink = WavPipeSink::<_, i16>::new(&mut out, AudioFormat::of(&audio), Some(1_000)).unwrap();
    assert_eq!(
        MemoryStream::new(audio.clone()).write_to(sink).unwrap(),
        1_000
    );
    let source = WavFileStream::<_, i16>::new_forward_only(Pipe(&out.0)).unwrap();
    assert_eq!(read_all(source), audio.to_interleaved_vec().to_vec());
}

#[test]
fn short_reads_from_a_seekable_source() {
    let audio = tone();
    let expected = audio.to_interleaved_vec().to_vec();
    let dir = std::env::temp_dir();
    for name in ["ass_trickle.wav", "ass_trickle.aiff"] {
        let path = dir.join(name);
        audio_samples_io::write(&path, &audio).unwrap();
        let reader = Trickle(std::io::Cursor::new(std::fs::read(&path).unwrap()));
        let got = if name.ends_with("wav") {
            read_all(WavFileStream::<_, i16>::new(reader).unwrap())
        } else {
            read_all(AiffFileStream::<_, i16>::new(reader).unwrap())
        };
        assert_eq!(got, expected, "{name}");
    }
}

/// FLAC bytes whose STREAMINFO gives no total length, which the format allows for streams.
fn flac_without_length(audio: &AudioSamples<'static, i16>) -> Vec<u8> {
    let path = std::env::temp_dir().join("ass_no_length.flac");
    audio_samples_io::write(&path, audio).unwrap();
    let mut bytes = std::fs::read(&path).unwrap();
    // "fLaC", a 4-byte block header, then STREAMINFO. The total sample count is the low
    // 4 bits of STREAMINFO byte 13 and all of bytes 14 to 17.
    assert_eq!(&bytes[..4], b"fLaC");
    assert_eq!(bytes[4] & 0x7f, 0, "the first block is STREAMINFO");
    bytes[8 + 13] &= 0xf0;
    bytes[8 + 14..8 + 18].fill(0);
    bytes
}

/// Every sample of `source`, read in chunks of 300 frames.
fn read_chunks<S: AudioStream<Sample = i16>>(source: S) -> Vec<i16>
where
    S::Sample: 'static,
{
    let mut all = Vec::new();
    source
        .for_each_chunk(nzu!(300), |chunk| {
            all.extend(chunk.to_interleaved_vec().iter().copied());
            Ok(())
        })
        .unwrap();
    all
}

#[test]
fn flac_without_a_length_reads_in_full() {
    let audio = tone();
    let expected = audio.to_interleaved_vec().to_vec();
    let bytes = flac_without_length(&audio);

    let forward = FlacFileStream::<_, i16>::new_forward_only(Pipe(&bytes)).unwrap();
    assert_eq!(forward.format(), AudioFormat::of(&audio));
    assert_eq!(forward.total_frames(), None);
    assert_eq!(forward.remaining_frames(), None);
    assert_eq!(read_chunks(forward), expected);

    let seekable = FlacFileStream::<_, i16>::new(Trickle(std::io::Cursor::new(bytes))).unwrap();
    assert_eq!(seekable.total_frames(), None);
    assert_eq!(read_chunks(seekable), expected);
}

#[test]
fn flac_without_a_length_matches_one_with_a_length() {
    let audio = tone();
    let path = std::env::temp_dir().join("ass_known_length.flac");
    audio_samples_io::write(&path, &audio).unwrap();
    let known = std::fs::read(&path).unwrap();
    let unknown = flac_without_length(&audio);

    let with = FlacFileStream::<_, i16>::new_forward_only(Pipe(&known)).unwrap();
    assert_eq!(with.total_frames(), Some(1_000));
    assert_eq!(with.remaining_frames(), Some(1_000));
    let without = FlacFileStream::<_, i16>::new_forward_only(Pipe(&unknown)).unwrap();
    assert_eq!(read_chunks(with), read_chunks(without));
}

#[test]
fn flac_without_a_length_learns_it_at_the_end() {
    let bytes = flac_without_length(&tone());
    let mut source = FlacFileStream::<_, i16>::new_forward_only(Pipe(&bytes)).unwrap();
    let mut buffer = source.buffer(nzu!(300));
    while source.fill_chunk(&mut buffer).unwrap().is_some() {}
    assert_eq!(source.total_frames(), Some(1_000));
    assert_eq!(source.remaining_frames(), Some(0));
}

#[test]
fn flac_without_a_length_seeks() {
    let audio = tone();
    let expected = audio.to_interleaved_vec().to_vec();
    let bytes = flac_without_length(&audio);
    let mut source = FlacFileStream::<_, i16>::new(std::io::Cursor::new(bytes)).unwrap();

    source.seek_to_frame(400).unwrap();
    let mut got = Vec::new();
    let mut buffer = source.buffer(nzu!(300));
    while let Some(n) = source.fill_chunk(&mut buffer).unwrap() {
        got.extend(buffer.to_interleaved_vec().iter().take(n * 2).copied());
        buffer = source.buffer(nzu!(300));
    }
    assert_eq!(got, expected[800..]);

    source.reset().unwrap();
    assert!(source.seek_to_frame(5_000).is_err());
}
