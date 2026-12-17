# Changelog

All notable changes to this project will be documented in this file.

## [Unreleased]

## [0.2.0] - 2026-12-17

### Added
- `OpusFileStream` and `OpusFileSink` (`opus` feature) read and write Ogg Opus; `open`, `FileStream`, `FileSink` and `save` handle `.opus` files. Writing takes audio at 8, 12, 16, 24 or 48 kHz (`audio_samples_io::opus::OPUS_INPUT_RATES`); other rates are an error that says to resample first. Reading gives the written rate (other header rates read at 48 kHz); `OpusFileStream::new_with_options` and `open_with_options` take `audio_samples_io::opus::OpusReadOptions` to choose the decode rate
- `WavFileStream`, `FlacFileStream` and `AiffFileStream` have `new_forward_only`, which reads from a source that cannot seek
- `WavPipeSink` writes WAV to a destination that cannot seek, with a known or unknown length
- `WavFileSink::set_metadata` and `WavPipeSink::with_metadata` write LIST/INFO tags and cue points after the audio
- `pipeline::Run` moves a source into a sink with a stop handle, a time limit and progress reports, and returns a `RunSummary` with the frames and why it ended (`RunEnd`)
- `MemoryStream` reads audio in memory; `Generator` makes audio with a function, with `sine` and `silence` ready-made
- `Tee` writes each chunk to several sinks; its `stop_handle` stops every sink that has one
- `StopHandle::all` makes one handle that stops several sources or sinks
- `AudioStream::for_each_window` hands out overlapping windows of a fixed length
- `ChunkFilter`, `Filtered` and `AudioStream::filter` (`filter` feature) run IIR filters from `audio_samples` over a stream, keeping each channel's state between chunks
- `AiffFileStream` (`aiff` feature): an `AudioStream` source over `audio_samples_io`'s new `StreamedAiffFile`, mirroring `WavFileStream`/`FlacFileStream`
- `DevicePlayback::pause`/`resume` and `DeviceCapture::pause`/`resume` — stop/start the underlying cpal stream directly, so paused playback/capture costs no CPU and does not grow the xrun counter
- `pipeline::run_finalized` — drives the pipeline and then consumes and finalizes the sink, so finalization can no longer be forgotten
- Integration test suite covering WAV/FLAC pipelines, partial final chunks, and FLAC seek/reset

- `AsyncAudioSink` writes without blocking async code
- `DeviceControl` pauses, resumes and watches a device that something else owns; `wait_while_paused` makes calls wait for a paused device
- `StopHandle`, and `stop_handle` on `AudioStream` and `AudioSink`, stop a waiting call from another thread
- `StreamingError::Stopped`, `Closed` and `WorkerPanicked`
- `open` and `FileStream` read any enabled file type; `FileSink` writes WAV or FLAC by extension
- `AudioStream` has `process`, `take`, `resample`, `save`, `play`, `play_on`, `write_to`, `read_to_end`, `for_each_chunk` and `buffer`
- `AudioFormat`, and `DevicePlayback::format`
- `RodioSource::with_chunk`
- `FlacFileSink` writes FLAC in chunks
- `ResampledStream` (`resampling` feature) converts a source to another sample rate
- `AudioDevice` lists and finds devices; `DeviceCapture::open` and `DevicePlayback::open` take `DeviceOptions` with a sample rate, channel count and latency
- Devices that use any integer or float PCM sample type open; only `f32`, `i16` and `u8` did
- `WavFileSink::new_u8` writes 8-bit WAV
- `RodioSource::errors` returns a `RodioErrors` that holds the error that ended the sound
- `DevicePlayback::take_error` and `DeviceCapture::take_error`
- `StreamingError::Device`, `DeviceStalled` and `DevicePaused` (`device` feature)

### Changed
- `FlacFileStream` reads a FLAC whose STREAMINFO gives no total length, seekable or not. `total_frames` and `remaining_frames` on the WAV, FLAC and AIFF sources and on `FileStream` return `Option<usize>`, `None` while the length is unknown, instead of a very large number
- Breaking: `WavFileStream`, `FlacFileStream` and `AiffFileStream` return `NonZeroU32` from `sample_rate` and `num_channels`, as `AudioSamples` does
- `pipeline::run`, `pipeline::Run`, `take`, `process`, `read_to_end`, `for_each_chunk` and `ResampledStream` shorten and restore the caller's buffer with core's `truncate_frames` and `resize_frames` instead of allocating a new one for a short chunk
- Breaking: `AsyncAudioStream` reads on its own thread and yields `AudioChunk`s. It blocked the thread that polled it and yielded frame counts. `new` returns a `Result`, its type parameter is the sample type, and `buffer` is gone
- Breaking: an `AudioStream` implements `format`, its sample rate and channel count
- Breaking: `StreamingError` is `#[non_exhaustive]`, and device errors are `Device` instead of `Parameter`
- `WavFileSink::create_typed` with `U8` writes 8-bit samples instead of 16-bit
- A target latency shorter than one frame or longer than one second is an error
- `AudioStream::fill_chunk` must report between one frame and as many as the buffer holds
- While a device is paused, a read, write or flush that would have to wait returns `DevicePaused`
- `xruns` leaves out silence before the first chunk and after a flush, and counts the dropouts the driver reports
- The minimum supported Rust version is 1.95
- `FlacFileStream` decodes incrementally via `StreamedFlacFile` (memory bounded by one FLAC block) instead of fully decoding the file at construction; its type now carries the reader generic, matching `WavFileStream`
- Breaking: requires `audio_samples` 4.0 and `audio_samples_io` 0.5. The file sources and sinks return `audio_samples_io::Error`, which `StreamingError::AudioIO` holds; it was `AudioIOError`. The file sources' `fill_chunk` returns an error for a buffer whose channel count or sample rate differs from the file's
- The `wav`, `flac` and `aiff` features choose this crate's sources and sinks only; `audio_samples_io` always builds those formats
- Breaking: `FlacFileStream::channels` is removed; `num_channels` gives the channel count

### Fixed
- The documentation builds without broken links when only some features are on
- Device I/O: `DevicePlayback::write_chunk` and `DeviceCapture::fill_chunk` waited forever for a chunk larger than the ring buffer
- `DevicePlayback` plays a final block shorter than the device period; it was dropped, and `flush` and `finalize` waited forever
- `DevicePlayback::write_chunk` returns `FormatMismatch` for a chunk whose sample rate, or channel count unless mono, differs from the device's
- `pipeline::run` wrote the full buffer even when the source produced a partial chunk, leaking stale frames into the sink for sources that do not shrink the buffer (e.g. device capture)
- WAV files opened by path lost half a frame after a short read, which swapped the channels
- `pipeline::run` keeps its chunk size after a source shortens the buffer
- A very long target latency aborted the program, and frame counts of zero or above the buffer's length panicked in `RodioSource`; too many frames panicked in `pipeline::run`
- A lost or stopped device is an error; reads, writes and flushes waited forever, and device errors went only to stderr
- `DevicePlayback::flush` and `finalize` wait until the last block has been heard
- `DevicePlayback` and partial chunks in `pipeline::run` accept one-channel buffers made with `zeros_multi_channel`, and `DeviceCapture` fills them
- `DeviceCapture::fill_chunk` returns `FormatMismatch` for a buffer with another sample rate or channel count
- Devices whose own callback period is too long for the default ring buffer get a larger one
- `WavFileSink` and `FlacFileSink` reject a chunk with another sample rate as invalid input, and `WavFileSink` a sample rate of 0
- `RodioSource::current_span_len` is `None`; it was 0 at the start and then the wrong unit
- `AsyncAudioStream` ends after an error instead of repeating it
- `DeviceCapture::xruns` no longer counts an overrun the driver reports while the stream starts, before the first block arrives; it loses none of the delivered audio. On a busy machine one in two opens of a USB microphone reported a dropout this way

## v0.1.0

### Added

- Initial release: chunk-based audio streaming over a unified `AudioStream`/`AudioSink` trait pair, with WAV and FLAC file I/O, real-time device capture/playback via cpal, a rodio 0.22 `Source` adapter, and an async `Stream` adapter


### Todo

- More testing