# Changelog

All notable changes to this project will be documented in this file.

## [Unreleased]

### Added
- `AiffFileStream` (`aiff` feature): an `AudioStream` source over `audio_samples_io`'s new `StreamedAiffFile`, mirroring `WavFileStream`/`FlacFileStream`
- `DevicePlayback::pause`/`resume` and `DeviceCapture::pause`/`resume` — stop/start the underlying cpal stream directly, so paused playback/capture costs no CPU and does not grow the xrun counter
- `pipeline::run_finalized` — drives the pipeline and then consumes and finalizes the sink, so finalization can no longer be forgotten
- Integration test suite covering WAV/FLAC pipelines, partial final chunks, and FLAC seek/reset

### Changed
- The minimum supported Rust version is 1.95
- `FlacFileStream` decodes incrementally via `StreamedFlacFile` (memory bounded by one FLAC block) instead of fully decoding the file at construction; its type now carries the reader generic, matching `WavFileStream`
- Requires `audio_samples` 3.0 and `audio_samples_io` 0.4. The file sources' `fill_chunk` returns an error for a buffer whose channel count or sample rate differs from the file's

### Fixed
- Device I/O: `DevicePlayback::write_chunk` and `DeviceCapture::fill_chunk` waited forever for a chunk larger than the ring buffer
- `DevicePlayback` plays a final block shorter than the device period; it was dropped, and `flush` and `finalize` waited forever
- `DevicePlayback::write_chunk` returns `FormatMismatch` for a chunk whose sample rate, or channel count unless mono, differs from the device's
- `pipeline::run` wrote the full buffer even when the source produced a partial chunk, leaking stale frames into the sink for sources that do not shrink the buffer (e.g. device capture)

## v0.1.0

### Added

- Initial release: chunk-based audio streaming over a unified `AudioStream`/`AudioSink` trait pair, with WAV and FLAC file I/O, real-time device capture/playback via cpal, a rodio 0.22 `Source` adapter, and an async `Stream` adapter


### Todo

- More testing