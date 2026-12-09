<div align="center">

# AudioSamples Streaming

## Read, process and play audio in chunks

<img src="logo.png" title="AudioSamples Logo -- Ferrous' Mustachioed Cousin From East Berlin, Eisenhaltig" width="200"/>

[![Crates.io][crate-img]][crate] [![Docs.rs][docs-img]][docs] [![License: MIT][license-img]][license] [![DOI][doi-img]][doi]

</div>

---

## Overview

Loading a whole file before working on it is simple, but a long recording may not
fit in memory, and a microphone has no end to load. Such audio has to be handled a
chunk at a time.

`audio_samples_streaming` moves audio in chunks between files, sound devices,
[rodio](https://docs.rs/rodio) and async code. Each chunk is an
[`AudioSamples<T>`](https://docs.rs/audio_samples), so it carries its sample rate,
channel count and sample type, and the operations of `audio_samples` work on it.

Two traits cover every case:

- A source implements `AudioStream`. It can be changed, saved, played or read with one
  call each. Underneath, `fill_chunk` fills a buffer you own.
- A sink implements `AudioSink`. `write_chunk` takes a chunk, and `finalize` ends
  the output.

A frame is one sample from each channel.

---

## Installation

```bash
cargo add audio_samples_streaming --features wav,flac,device,resampling
```

No features are on by default. Enable the ones you need; see
[Features](#features). On Linux, `device` and `rodio` need the ALSA development
files (`libasound2-dev` on Debian and Ubuntu). The minimum Rust version is 1.95.

---

## Quick Start

Each example needs the features of the parts it uses.

### Convert a file

`open` reads WAV, FLAC or AIFF. `save` writes WAV or FLAC, chosen by the file name.

```rust,no_run
use audio_samples_streaming::{AudioStream, StreamingResult, open};

fn main() -> StreamingResult<()> {
    open("song.flac")?.resample(16_000)?.save("song.wav")?;
    Ok(())
}
```

### Process and play

```rust,no_run
use audio_samples_streaming::{AudioStream, StreamingResult, open};

fn main() -> StreamingResult<()> {
    open("song.wav")?
        .process(|chunk| {
            chunk.apply(|sample| sample * 0.5);
            Ok(())
        })
        .play()?;
    Ok(())
}
```

`process` gives you one chunk at a time. A filter depends on the audio before each chunk,
so use `filter` for that (the `filter` feature). It keeps each channel's state from one chunk
to the next, so the result matches filtering the whole file at once:

```rust,no_run
use audio_samples::nzu;
use audio_samples::operations::types::IirFilterDesign;
use audio_samples_streaming::{AudioStream, StreamingResult, open};

fn main() -> StreamingResult<()> {
    // Remove rumble below 80 Hz.
    let design = IirFilterDesign::butterworth_highpass(nzu!(2), 80.0);
    open("voice.wav")?.filter(&design)?.save("voice_clean.wav")?;
    Ok(())
}
```

`ChunkFilter` does the same inside `process` or a loop of your own.

### Record

```rust,no_run
use audio_samples_streaming::{AudioStream, DeviceCapture, StreamingResult};
use std::time::Duration;

fn main() -> StreamingResult<()> {
    DeviceCapture::from_default_input(None)?
        .take(Duration::from_secs(10))
        .save("recording.wav")?;
    Ok(())
}
```

### Work on each chunk

```rust,no_run
use audio_samples::nzu;
use audio_samples_streaming::{AudioStream, StreamingResult, open};

fn main() -> StreamingResult<()> {
    open("song.wav")?.for_each_chunk(nzu!(1024), |chunk| {
        println!("{} frames", chunk.samples_per_channel());
        Ok(())
    })?;
    Ok(())
}
```

### Work on overlapping windows

`for_each_window` hands out windows of a fixed length that start a fixed number of frames
apart, as spectrograms and other frame-based analysis need. The last window is filled out
with silence.

```rust,no_run
use audio_samples::nzu;
use audio_samples_streaming::{AudioStream, StreamingResult, open};

fn main() -> StreamingResult<()> {
    // Windows of 2048 frames, each starting 512 frames after the one before.
    open("song.wav")?.for_each_window(nzu!(2048), nzu!(512), |window| {
        println!("{} frames", window.samples_per_channel());
        Ok(())
    })?;
    Ok(())
}
```

### Control every step

Write the loop yourself. A file source shortens the buffer to fit the last chunk.

```rust,no_run
use audio_samples::nzu;
use audio_samples_streaming::{AudioSink, AudioStream, FileSink, StreamingResult, open};

fn main() -> StreamingResult<()> {
    let mut source = open("input.wav")?;
    let mut sink = FileSink::create("output.wav", source.format())?;
    let mut buffer = source.buffer(nzu!(1024));

    while source.fill_chunk(&mut buffer)?.is_some() {
        sink.write_chunk(&buffer)?;
    }
    sink.finalize()?;
    Ok(())
}
```

### Stop, limit and watch a run

`pipeline::Run` moves a source into a sink like `write_to`, and can also stop when a
`StopHandle` is stopped, stop after a time limit, and report progress after each chunk.

```rust,no_run
use audio_samples::nzu;
use audio_samples_streaming::pipeline::Run;
use audio_samples_streaming::{AudioStream, DeviceCapture, FileSink};
use std::time::Duration;

fn main() -> Result<(), Box<dyn std::error::Error>> {
    let mut mic = DeviceCapture::from_default_input(None)?;
    let sink = FileSink::create("recording.wav", mic.format())?;
    let mut buffer = mic.buffer(nzu!(1024));
    // The device's own handle also wakes it while it waits for audio.
    let stop = mic.stop_handle().ok_or("the microphone has no stop handle")?;
    // Give `stop` to another thread, a button or a Ctrl-C handler, and call `stop.stop()`.
    let summary = Run::new()
        .stop(stop)
        .timeout(Duration::from_secs(60))
        .progress(|frames| println!("{frames} frames"))
        .run_finalized(&mut mic, sink, &mut buffer)?;
    println!("{} frames, ended by {:?}", summary.frames, summary.end);
    Ok(())
}
```

### Use async code

```rust,no_run
use audio_samples::nzu;
use audio_samples_streaming::{
    AsyncAudioSink, AsyncAudioStream, AudioStream, FileSink, StreamingResult, open,
};
use futures_util::StreamExt;

async fn copy() -> StreamingResult<()> {
    let source = open("input.wav")?;
    let mut sink = AsyncAudioSink::new(FileSink::create("output.wav", source.format())?)?;
    let mut stream = AsyncAudioStream::with_chunk(source, nzu!(4096))?;
    while let Some(chunk) = stream.next().await {
        sink.write_chunk(chunk?).await?;
    }
    sink.finalize().await
}
```

### Choose a device

```rust,no_run
use audio_samples_streaming::{AudioDevice, AudioStream, StreamingResult, open};

fn main() -> StreamingResult<()> {
    for device in AudioDevice::outputs()? {
        println!("{} [{}]", device.name()?, device.id()?);
    }
    // An ID can be saved and used again.
    let device = AudioDevice::from_id("alsa:default")?;
    open("song.wav")?.play_on(&device)?;
    Ok(())
}
```

---

## Sources and Sinks

| Type               | Role                                     | Feature      |
| ------------------ | ---------------------------------------- | ------------ |
| `MemoryStream`     | Reads audio already in memory            |              |
| `Generator`        | Makes audio with a function: tones, silence, test signals |  |
| `FileStream`       | Reads any enabled file type (from `open`) | any file type |
| `WavFileStream`    | Reads WAV                                | `wav`        |
| `FlacFileStream`   | Reads FLAC                               | `flac`       |
| `AiffFileStream`   | Reads AIFF and AIFF-C                    | `aiff`       |
| `OpusFileStream`   | Reads Ogg Opus at its written rate       | `opus`       |
| `DeviceCapture`    | Records from an input device (`f32`)     | `device`     |
| `ResampledStream`  | Converts a source's sample rate          | `resampling` |
| `Filtered`         | Runs a source through an IIR filter      | `filter`     |
| `Tee`              | Writes each chunk to several sinks       |              |
| `FileSink`         | Writes WAV, FLAC or Ogg Opus             | `wav`, `flac`, `opus` |
| `WavFileSink`      | Writes WAV in a chosen sample type       | `wav`        |
| `WavPipeSink`      | Writes WAV to a pipe, standard output or socket | `wav` |
| `FlacFileSink`     | Writes FLAC, 16 or 24 bits               | `flac`       |
| `OpusFileSink`     | Writes Ogg Opus from 8, 12, 16, 24 or 48 kHz audio; resample other rates first | `opus` |
| `DevicePlayback`   | Plays to an output device (`f32`)        | `device`     |
| `RodioSource`      | Gives a source (`f32`) to rodio          | `rodio`      |
| `AsyncAudioStream` | Makes a source a `futures_core::Stream`  | `async`      |
| `AsyncAudioSink`   | Makes a sink a `futures_sink::Sink`      | `async`      |

The types for one file format also read and write any `Read + Seek` or `Write + Seek`
value. `new_forward_only` reads WAV, FLAC or AIFF from a value that is only `Read`, such
as standard input or a socket, and `WavPipeSink` writes WAV to one that is only `Write`. Any type that implements `AudioStream` gets `resample`, `process`, `take`, `save`,
`play` and the rest.

---

## Device Audio

- **Latency.** `from_default_input` and `from_default_output` take the time you
  want between device callbacks. Shorter times lower the delay and leave less time
  to process each chunk.
- **Dropouts.** `xruns()` counts the gaps in the audio: a capture buffer that
  overflowed, a playback buffer that ran short, or a driver whose thread ran late. A
  capture that is read too slowly keeps the audio already queued and drops what arrives
  after it. Silence before the first chunk and after a flush, and an overrun while a
  capture starts, are not counted.
- **Errors.** A lost device is an error from every later call, and so is one that moves
  no audio for five seconds. `take_error` returns an error the device recovered from.
- **Format.** Playback does not resample. A chunk with a different sample rate is an
  error, as is one with a different channel count, unless it has one channel, which plays
  on every channel. Any integer or float PCM sample type works. `DeviceOptions` asks for a
  sample rate and channel count; `play` asks for the source's.
- **Pausing.** `pause` and `resume` stop and start the device. Some drivers cannot
  pause and return an error. A paused device returns `DevicePaused` instead of waiting,
  unless `wait_while_paused` is on. `control()` gives a handle that works while something
  else owns the device.
- **Priority.** On Linux the callback asks for real-time priority and carries on
  without it if the system refuses.

---

## <a name="features">Features</a>

| Feature  | Enables                                       |
| -------- | --------------------------------------------- |
| `wav`    | `WavFileStream`, `WavFileSink`                |
| `flac`   | `FlacFileStream`, `FlacFileSink`              |
| `resampling` | `resample`, `ResampledStream`             |
| `filter` | `filter`, `Filtered`, `ChunkFilter`           |
| `aiff`   | `AiffFileStream`                              |
| `opus`   | `OpusFileStream`, `OpusFileSink`              |
| `device` | `DeviceCapture`, `DevicePlayback`, `AudioDevice`, through cpal |
| `rodio`  | `RodioSource`                                 |
| `async`  | `AsyncAudioStream`, `AsyncAudioSink`          |

rodio cannot report errors. Keep the value of `RodioSource::errors` to see whether a
sound ended because of one.

Each `AsyncAudioStream` and `AsyncAudioSink` does its work on its own thread, so it
never blocks async code, and it works on any async runtime. Use chunks of 1024 frames or
more: passing a chunk between threads has a cost. Call `finalize` on a sink when done;
dropping it throws away the audio not yet written.

---

## Documentation

Full API documentation: [https://docs.rs/audio_samples_streaming](https://docs.rs/audio_samples_streaming).

---

## Examples

Run one with, for example:

```bash
cargo run --example file_to_file --features wav -- input.wav output.wav
```

| Example              | Features       | What it does                     |
| -------------------- | -------------- | -------------------------------- |
| `file_to_file`       | `wav`          | Converts a file                  |
| `devices`            | `device`       | Lists sound devices              |
| `manual_loop`        | `wav`          | The same copy as a written-out loop |
| `device_playback`    | `device,wav`   | Plays a WAV file                 |
| `device_capture`     | `device,wav`   | Records to a WAV file            |
| `device_passthrough` | `device`       | Plays the microphone live        |
| `rodio_source`       | `rodio,wav`    | Plays a WAV file through rodio   |
| `async_stream`       | `async,wav`    | Copies a file with async code    |

---

## Companion Crates

- [`audio_samples`](https://github.com/jmg049/audio_samples): the audio type, processing and analysis
- [`audio_samples_io`](https://github.com/jmg049/audio_samples_io): audio file decoding and encoding
- [`audio_samples_ml`](https://github.com/jmg049/audio_samples_ml): speech to text and text to speech
- [`audio_samples_qoe`](https://github.com/jmg049/audio_samples_qoe): audio quality metrics
- [`audio_samples_python`](https://github.com/jmg049/audio_samples_python): Python bindings

---

## License

MIT.

---

## Citing

If you use AudioSamples in research, please cite:

```bibtex
@inproceedings{geraghty2026audio,
  author    = {Geraghty, Jack and Golpayegani, Fatemeh and Hines, Andrew},
  title     = {Audio Made Simple: A Modern Framework for Audio Processing},
  booktitle = {Proceedings of the ACM Multimedia Systems Conference 2026},
  series    = {MMSys '26},
  year      = {2026},
  pages     = {436--442},
  numpages  = {7},
  isbn      = {9798400724817},
  publisher = {Association for Computing Machinery},
  address   = {New York, NY, USA},
  location  = {Hong Kong},
  url       = {https://doi.org/10.1145/3793853.3799811},
  doi       = {10.1145/3793853.3799811}
}
```

---

## Contributing

Contributions are welcome. Please open an issue or pull request, and see
[CONTRIBUTING.md](CONTRIBUTING.md) for guidance.

[crate]: https://crates.io/crates/audio_samples_streaming
[crate-img]: https://img.shields.io/crates/v/audio_samples_streaming?style=for-the-badge&color=009E73&label=crates.io
[docs]: https://docs.rs/audio_samples_streaming
[docs-img]: https://img.shields.io/badge/docs.rs-online-009E73?style=for-the-badge&labelColor=gray
[license-img]: https://img.shields.io/crates/l/audio_samples_streaming?style=for-the-badge&label=license&labelColor=gray
[license]: https://github.com/jmg049/audio_samples_streaming/blob/main/LICENSE
[doi-img]: https://img.shields.io/badge/DOI-10.1145%2F3793853.3799811-009E73?style=for-the-badge&labelColor=gray
[doi]: https://doi.org/10.1145/3793853.3799811
