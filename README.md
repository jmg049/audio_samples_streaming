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

- A source implements `AudioStream`. `fill_chunk` fills a buffer you own and
  returns the number of frames, or `None` at the end.
- A sink implements `AudioSink`. `write_chunk` takes a chunk, and `finalize` ends
  the output.

A frame is one sample from each channel.

---

## Installation

```bash
cargo add audio_samples audio_samples_streaming --features audio_samples_streaming/wav
```

No features are on by default. Enable the ones you need; see
[Features](#features). On Linux, `device` and `rodio` need the ALSA development
files (`libasound2-dev` on Debian and Ubuntu). The minimum Rust version is 1.95.

---

## Quick Start

### Copy a file

The buffer sets the chunk size, here 1024 frames. `run_finalized` copies every
chunk and finalizes the sink. Enable the `wav` feature.

```rust,no_run
use audio_samples::{AudioSamples, nzu};
use audio_samples_streaming::{StreamingResult, WavFileSink, WavFileStream, pipeline};
use std::num::NonZeroU32;

fn main() -> StreamingResult<()> {
    let mut source = WavFileStream::<_, f32>::open("input.wav")?;
    let (channels, rate) = (source.num_channels(), source.sample_rate());

    // 32-bit float output. Use `create_typed` for another sample type.
    let sink = WavFileSink::<_, f32>::create("output.wav", channels, rate)?;

    let mut buffer = AudioSamples::<f32>::zeros_multi_channel(
        NonZeroU32::new(u32::from(channels)).expect("a WAV file has channels"),
        nzu!(1024),
        NonZeroU32::new(rate).expect("a WAV file has a sample rate"),
    );

    let frames = pipeline::run_finalized(&mut source, sink, &mut buffer)?;
    println!("copied {frames} frames");
    Ok(())
}
```

### Process each chunk

Write the loop yourself to change the audio on the way through. A file source
shortens the buffer to fit the last chunk, so the buffer always holds exactly the
frames that were read. Make a new buffer before reusing it for another file.

```rust,no_run
use audio_samples::{AudioSamples, nzu};
use audio_samples_streaming::{AudioSink, AudioStream, FlacFileStream, StreamingResult, WavFileSink};
use std::num::NonZeroU32;

fn main() -> StreamingResult<()> {
    let mut source = FlacFileStream::<_, f32>::open("input.flac")?;
    let (channels, rate) = (source.channels(), source.sample_rate());
    let mut sink = WavFileSink::<_, f32>::create("quieter.wav", channels, rate)?;

    let mut buffer = AudioSamples::<f32>::zeros_multi_channel(
        NonZeroU32::new(u32::from(channels)).expect("a FLAC file has channels"),
        nzu!(1024),
        NonZeroU32::new(rate).expect("a FLAC file has a sample rate"),
    );

    while source.fill_chunk(&mut buffer)?.is_some() {
        buffer.apply(|sample| sample * 0.5);
        sink.write_chunk(&buffer)?;
    }
    sink.finalize()?;
    Ok(())
}
```

### Record from a microphone

Enable the `device` and `wav` features. A device chooses its own sample rate and
channel count, so ask it before making the buffer.

```rust,no_run
use audio_samples::{AudioSamples, nzu};
use audio_samples_streaming::{AudioSink, AudioStream, DeviceCapture, StreamingResult, WavFileSink};
use std::num::NonZeroU32;

fn main() -> StreamingResult<()> {
    // `None` lets the driver choose how often it delivers audio.
    let mut source = DeviceCapture::from_default_input(None)?;
    let mut sink = WavFileSink::<_, f32>::create("recording.wav", source.channels(), source.sample_rate())?;

    let rate = NonZeroU32::new(source.sample_rate()).expect("a device has a sample rate");
    let channels = NonZeroU32::new(u32::from(source.channels())).expect("a device has channels");
    let mut buffer = AudioSamples::<f32>::zeros_multi_channel(channels, nzu!(1024), rate);

    // About ten seconds. A device never reports the end.
    for _ in 0..(10 * source.sample_rate() / 1024) {
        source.fill_chunk(&mut buffer)?;
        sink.write_chunk(&buffer)?;
    }
    sink.finalize()?;
    Ok(())
}
```

---

## Sources and Sinks

| Type               | Role                                   | Feature  |
| ------------------ | -------------------------------------- | -------- |
| `WavFileStream`    | Reads WAV                              | `wav`    |
| `FlacFileStream`   | Reads FLAC                             | `flac`   |
| `AiffFileStream`   | Reads AIFF and AIFF-C                  | `aiff`   |
| `DeviceCapture`    | Records from an input device (`f32`)   | `device` |
| `WavFileSink`      | Writes WAV                             | `wav`    |
| `DevicePlayback`   | Plays to an output device (`f32`)      | `device` |
| `RodioSource`      | Gives a source (`f32`) to rodio        | `rodio`  |
| `AsyncAudioStream` | Makes a source a `futures_core::Stream` | `async`  |

File sources read from a path or from any `Read + Seek` value, and can seek. Any
type that implements `AudioStream` or `AudioSink` works with the rest of the crate.

---

## Device Audio

- **Latency.** `from_default_input` and `from_default_output` take the time you
  want between device callbacks. Shorter times lower the delay and leave less time
  to process each chunk.
- **Dropouts.** `xruns()` counts the times a capture buffer overflowed or a playback
  buffer ran short. Silence before the first chunk and after a flush is not counted.
- **Errors.** A lost device is an error from every later call, and so is one that moves
  no audio for five seconds. `take_error` returns an error the device recovered from.
- **Format.** Playback does not resample. A chunk with a different sample rate is an
  error, as is one with a different channel count, unless it has one channel, which plays
  on every channel. Devices that use `f32`, `i16` or `u8` samples are supported.
- **Pausing.** `pause` and `resume` stop and start the device. Some drivers cannot
  pause and return an error. A paused device returns `DevicePaused` instead of waiting.
- **Priority.** On Linux the callback asks for real-time priority and carries on
  without it if the system refuses.

---

## <a name="features">Features</a>

| Feature  | Enables                                       |
| -------- | --------------------------------------------- |
| `wav`    | `WavFileStream`, `WavFileSink`                |
| `flac`   | `FlacFileStream`                              |
| `aiff`   | `AiffFileStream`                              |
| `device` | `DeviceCapture`, `DevicePlayback`, through cpal |
| `rodio`  | `RodioSource`                                 |
| `async`  | `AsyncAudioStream`                            |

rodio cannot report errors. Keep the value of `RodioSource::errors` to see whether a
sound ended because of one.

`AsyncAudioStream` reads on the thread that polls it, so a slow source blocks that
thread.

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
| `file_to_file`       | `wav`          | Copies a WAV file in chunks      |
| `manual_loop`        | `wav`          | The same copy as a written-out loop |
| `device_playback`    | `device,wav`   | Plays a WAV file                 |
| `device_capture`     | `device,wav`   | Records to a WAV file            |
| `device_passthrough` | `device`       | Plays the microphone live        |
| `rodio_source`       | `rodio,wav`    | Plays a WAV file through rodio   |
| `async_stream`       | `async,wav`    | Reads a WAV file as a `Stream`   |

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
