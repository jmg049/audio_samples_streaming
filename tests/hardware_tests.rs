//! Tests on a real input device. They do nothing unless `STREAMING_HW_TESTS=1` is set.
//!
//! ```text
//! STREAMING_HW_TESTS=1 cargo test --features device,wav,async --test hardware_tests -- --test-threads=1 --nocapture
//! ```
//!
//! - `STREAMING_HW_INPUT=<id>` picks the input device (an ID printed by the `devices` example);
//!   the default input device is used otherwise.
//! - `STREAMING_HW_DIRECT=<id>` names a device opened without a sound server, such as
//!   `alsa:hw:CARD=2,DEV=0`, whose formats are those of the hardware. Format tests on it are
//!   skipped without it.
//! - `STREAMING_HW_DUPLEX=1` also plays the microphone on the default output device, quietly,
//!   for a few seconds.
//! - `STREAMING_HW_LONG=1` adds a capture of one minute.
//! - `STREAMING_HW_UNPLUG=1` runs `hw_unplug`, which needs a person: start it, pull the
//!   microphone's cable within 30 seconds, and it passes when the capture ends with an error.
#![allow(
    clippy::unwrap_used,
    clippy::expect_used,
    clippy::panic,
    clippy::unreachable,
    clippy::todo,
    clippy::unimplemented,
    reason = "tests may unwrap and panic"
)]
#![cfg(feature = "device")]

use std::num::NonZeroUsize;
use std::thread;
use std::time::{Duration, Instant};

use audio_samples_streaming::{
    AudioDevice, AudioSink, AudioStream, DeviceCapture, DeviceOptions, DevicePlayback,
    StreamingError,
};

fn enabled() -> bool {
    std::env::var("STREAMING_HW_TESTS").is_ok_and(|v| v == "1")
}

fn env_device(name: &str) -> Option<AudioDevice> {
    let id = std::env::var(name).ok()?;
    Some(AudioDevice::from_id(&id).unwrap_or_else(|e| panic!("{name}={id}: {e}")))
}

/// The input device under test, or `None` when hardware tests are off.
fn input() -> Option<AudioDevice> {
    if !enabled() {
        return None;
    }
    let device = env_device("STREAMING_HW_INPUT")
        .or_else(AudioDevice::default_input)
        .expect("STREAMING_HW_TESTS=1 but there is no input device");
    eprintln!(
        "input: {} [{}]",
        device.name().unwrap(),
        device.id().unwrap()
    );
    Some(device)
}

fn frames(n: usize) -> NonZeroUsize {
    NonZeroUsize::new(n).unwrap()
}

/// Level statistics of a capture, per channel.
#[derive(Debug)]
struct Levels {
    rms: f32,
    peak: f32,
    dc: f32,
    /// Fraction of samples at full scale.
    clipped: f32,
}

fn levels(samples: &[f32]) -> Levels {
    assert!(!samples.is_empty());
    assert!(
        samples.iter().all(|s| s.is_finite()),
        "a sample is not finite"
    );
    let n = samples.len() as f32;
    let sum: f32 = samples.iter().sum();
    let squares: f32 = samples.iter().map(|s| s * s).sum();
    let peak = samples.iter().fold(0.0f32, |m, s| m.max(s.abs()));
    let clipped = samples.iter().filter(|s| s.abs() >= 0.999).count() as f32 / n;
    Levels {
        rms: (squares / n).sqrt(),
        peak,
        dc: sum / n,
        clipped,
    }
}

/// Planar samples of channel `ch` from the first `n` frames of `buffer`.
#[cfg(feature = "wav")]
fn channel(buffer: &audio_samples::AudioSamples<'static, f32>, ch: usize, n: usize) -> Vec<f32> {
    let flat = buffer.to_interleaved_vec().to_vec();
    let channels = buffer.num_channels().get() as usize;
    flat.iter()
        .skip(ch)
        .step_by(channels)
        .take(n)
        .copied()
        .collect()
}

/// Real audio: not silence, not stuck at the rails, every value finite.
fn assert_live(per_channel: &[Vec<f32>]) {
    for (ch, samples) in per_channel.iter().enumerate() {
        let l = levels(samples);
        eprintln!(
            "  ch{ch}: rms {:.5} ({:.1} dBFS) peak {:.4} dc {:+.5} clipped {:.4}%",
            l.rms,
            20.0 * l.rms.max(1e-12).log10(),
            l.peak,
            l.dc,
            l.clipped * 100.0
        );
        assert!(l.peak > 0.0, "channel {ch} is all zeros");
        assert!(l.clipped < 0.01, "channel {ch} is clipped: {l:?}");
    }
}

struct Capture {
    per_channel: Vec<Vec<f32>>,
    frames: usize,
    elapsed: Duration,
    duplicates: usize,
    xruns: u32,
}

/// Read for `seconds` in chunks of `chunk` frames. Time is measured from the end of the first
/// read, so the audio queued while the device started does not count.
fn capture(source: &mut DeviceCapture, chunk: usize, seconds: f64) -> Capture {
    let channels = usize::from(source.channels());
    let mut buffer = source.buffer(frames(chunk));
    assert_eq!(source.fill_chunk(&mut buffer).unwrap(), Some(chunk));
    let start = Instant::now();
    let target = (seconds * f64::from(source.sample_rate())) as usize;
    let mut per_channel = vec![Vec::with_capacity(target); channels];
    let mut previous: Option<Vec<f32>> = None;
    let mut duplicates = 0;
    let mut total = 0;
    while total < target {
        let n = source.fill_chunk(&mut buffer).unwrap().unwrap();
        assert_eq!(n, chunk, "a device read fills the whole buffer");
        let flat = buffer.to_interleaved_vec().to_vec();
        if previous.as_ref() == Some(&flat) && flat.iter().any(|&s| s != 0.0) {
            duplicates += 1;
        }
        for (ch, out) in per_channel.iter_mut().enumerate() {
            out.extend(flat.iter().skip(ch).step_by(channels));
        }
        previous = Some(flat);
        total += n;
    }
    Capture {
        per_channel,
        frames: total,
        elapsed: start.elapsed(),
        duplicates,
        xruns: source.xruns(),
    }
}

/// The frames delivered match the time taken, allowing for the queue the device had built up
/// and for the last chunk.
fn assert_real_time(c: &Capture, rate: u32, chunk: usize, ring: usize) {
    let expected = c.elapsed.as_secs_f64() * f64::from(rate);
    let got = c.frames as f64;
    let slack = (ring + chunk) as f64 + expected * 0.01;
    eprintln!(
        "  {} frames in {:.3} s: {:.1} frames/s against {rate}; {} xruns, {} repeated chunks",
        c.frames,
        c.elapsed.as_secs_f64(),
        got / c.elapsed.as_secs_f64(),
        c.xruns,
        c.duplicates
    );
    assert!(
        (got - expected).abs() <= slack,
        "{got} frames in {:?} at {rate} Hz",
        c.elapsed
    );
    assert_eq!(c.duplicates, 0, "a chunk was delivered twice");
    assert_eq!(c.xruns, 0, "the capture dropped audio");
}

/// Most frames the ring can hold for a device with the driver's default period.
fn ring_frames(rate: u32) -> usize {
    // Eight periods; a sound server's period is at most about 0.1 s.
    (f64::from(rate) * 0.1) as usize * 8
}

#[test]
fn hw_capture_runs_in_real_time_at_each_chunk_size() {
    let Some(device) = input() else { return };
    let mut source = DeviceCapture::open(&device, &DeviceOptions::new()).unwrap();
    let rate = source.sample_rate();
    eprintln!("format {}", source.format());
    for chunk in [64, 256, 1024, 4096] {
        eprintln!("chunk {chunk}:");
        let c = capture(&mut source, chunk, 3.0);
        assert_real_time(&c, rate, chunk, ring_frames(rate));
        assert_live(&c.per_channel);
    }
    assert!(source.take_error().is_none());
}

#[test]
fn hw_capture_opens_each_rate_and_channel_count_through_the_server() {
    let Some(device) = input() else { return };
    let formats = device.input_formats().unwrap();
    for channels in [1u16, 2] {
        for rate in [16_000u32, 44_100, 48_000, 96_000] {
            let supported = formats.iter().any(|f| {
                f.channels == channels && f.min_sample_rate <= rate && rate <= f.max_sample_rate
            });
            let options = DeviceOptions::new().sample_rate(rate).channels(channels);
            let result = DeviceCapture::open(&device, &options);
            if !supported {
                assert!(
                    matches!(result, Err(StreamingError::Unsupported(_))),
                    "{channels} ch at {rate} Hz is not listed but opened"
                );
                continue;
            }
            let mut source = result.unwrap();
            eprintln!("{channels} ch at {rate} Hz:");
            assert_eq!((source.sample_rate(), source.channels()), (rate, channels));
            assert_eq!(source.format().sample_rate.get(), rate);
            assert_eq!(source.format().channels.get(), u32::from(channels));
            let c = capture(&mut source, 1024, 1.5);
            assert_real_time(&c, rate, 1024, ring_frames(rate));
            assert_live(&c.per_channel);
        }
    }
}

/// Call `f` until the device is not busy: a sound server suspends an idle device, and lets go
/// of it, a few seconds after its last use.
fn while_busy<T>(mut f: impl FnMut() -> Result<T, StreamingError>) -> Result<T, StreamingError> {
    let start = Instant::now();
    loop {
        match f() {
            Err(StreamingError::Device(e))
                if e.kind() == cpal::ErrorKind::DeviceBusy
                    && start.elapsed() < Duration::from_secs(15) =>
            {
                thread::sleep(Duration::from_millis(500));
            }
            other => return other,
        }
    }
}

#[test]
fn hw_direct_device_opens_every_listed_format_and_refuses_others() {
    if !enabled() {
        return;
    }
    let Some(device) = env_device("STREAMING_HW_DIRECT") else {
        eprintln!("STREAMING_HW_DIRECT not set; skipped");
        return;
    };
    let formats = while_busy(|| device.input_formats()).unwrap();
    eprintln!("{formats:?}");
    assert!(!formats.is_empty());
    for f in &formats {
        // Ranges of hardware are usually single rates; test both ends.
        for rate in [f.min_sample_rate, f.max_sample_rate] {
            let options = DeviceOptions::new().sample_rate(rate).channels(f.channels);
            let mut source = while_busy(|| DeviceCapture::open(&device, &options))
                .unwrap_or_else(|e| panic!("{} ch at {rate} Hz: {e}", f.channels));
            assert_eq!(
                (source.sample_rate(), source.channels()),
                (rate, f.channels)
            );
            eprintln!("{} ch at {rate} Hz:", f.channels);
            let c = capture(&mut source, 1024, 1.0);
            assert_real_time(&c, rate, 1024, ring_frames(rate));
            assert_live(&c.per_channel);
        }
    }
    let listed = |channels: u16, rate: u32| {
        formats.iter().any(|f| {
            f.channels == channels && f.min_sample_rate <= rate && rate <= f.max_sample_rate
        })
    };
    for (channels, rate) in [(1, 48_000), (3, 48_000), (2, 22_050), (2, 1), (0, 48_000)] {
        if listed(channels, rate) {
            continue;
        }
        let options = DeviceOptions::new().sample_rate(rate).channels(channels);
        match DeviceCapture::open(&device, &options) {
            Err(StreamingError::Unsupported(message)) => eprintln!("refused: {message}"),
            Err(e) => panic!("{channels} ch at {rate} Hz: expected Unsupported, got {e}"),
            Ok(s) => panic!(
                "{channels} ch at {rate} Hz opened as {} ch at {} Hz",
                s.channels(),
                s.sample_rate()
            ),
        }
    }
}

#[cfg(feature = "wav")]
#[test]
fn hw_capture_saves_a_wav_of_the_right_length() {
    use audio_samples_streaming::WavFileStream;

    let Some(device) = input() else { return };
    let dir = std::env::temp_dir().join(format!("streaming_hw_{}", std::process::id()));
    std::fs::create_dir_all(&dir).unwrap();
    let path = dir.join("capture.wav");
    let source = DeviceCapture::open(&device, &DeviceOptions::new()).unwrap();
    let format = source.format();
    let control = source.control();
    let saved = source.take(Duration::from_secs(2)).save(&path).unwrap();
    assert_eq!(saved, 2 * format.sample_rate.get() as usize);
    assert_eq!(control.xruns(), 0);

    let file = WavFileStream::open(&path).unwrap();
    assert_eq!(file.format(), format);
    let audio = file.read_to_end().unwrap();
    assert_eq!(audio.samples_per_channel().get(), saved);
    let n = audio.samples_per_channel().get();
    let per_channel: Vec<_> = (0..audio.num_channels().get() as usize)
        .map(|ch| channel(&audio, ch, n))
        .collect();
    assert_live(&per_channel);
    std::fs::remove_dir_all(&dir).unwrap();
}

/// A minute of capture, to run while the machine is busy.
#[test]
fn hw_capture_for_a_minute() {
    if std::env::var("STREAMING_HW_LONG").is_err() {
        return;
    }
    let Some(device) = input() else { return };
    let mut source = DeviceCapture::open(&device, &DeviceOptions::new()).unwrap();
    let rate = source.sample_rate();
    let c = capture(&mut source, 512, 60.0);
    assert_real_time(&c, rate, 512, ring_frames(rate));
    assert!(source.take_error().is_none());
}

#[test]
fn hw_capture_restarts_on_the_same_device() {
    let Some(device) = input() else { return };
    for round in 0..4 {
        let mut source = DeviceCapture::open(&device, &DeviceOptions::new()).unwrap();
        let mut buffer = source.buffer(frames(512));
        for _ in 0..20 {
            assert_eq!(source.fill_chunk(&mut buffer).unwrap(), Some(512));
        }
        eprintln!("round {round}: {} xruns", source.xruns());
        // Dropped while its callback is running.
        drop(source);
    }
}

#[test]
fn hw_two_captures_at_once() {
    let Some(device) = input() else { return };
    let mut a = DeviceCapture::open(&device, &DeviceOptions::new()).unwrap();
    // A device opened without a sound server can be busy; that must be an error.
    let mut b = match DeviceCapture::open(&device, &DeviceOptions::new()) {
        Ok(b) => b,
        Err(e) => {
            eprintln!("second open refused: {e}");
            return;
        }
    };
    let mut buf_a = a.buffer(frames(1024));
    let mut buf_b = b.buffer(frames(1024));
    for _ in 0..50 {
        a.fill_chunk(&mut buf_a).unwrap();
        b.fill_chunk(&mut buf_b).unwrap();
    }
    assert_eq!((a.xruns(), b.xruns()), (0, 0));
}

#[test]
fn hw_a_slow_reader_loses_audio_and_is_told() {
    let Some(device) = input() else { return };
    let mut source = DeviceCapture::open(&device, &DeviceOptions::new()).unwrap();
    let mut buffer = source.buffer(frames(256));
    source.fill_chunk(&mut buffer).unwrap();
    assert_eq!(source.xruns(), 0);
    // Far longer than the ring holds.
    thread::sleep(Duration::from_secs(2));
    assert!(
        source.xruns() > 0,
        "the ring overflowed but no xrun was counted"
    );
    eprintln!("{} xruns after a 2 s stall", source.xruns());
    // The stream carries on, and the backlog is read without waiting.
    let start = Instant::now();
    for _ in 0..8 {
        assert_eq!(source.fill_chunk(&mut buffer).unwrap(), Some(256));
    }
    eprintln!("backlog read in {:?}", start.elapsed());
    let c = capture(&mut source, 1024, 1.0);
    assert!(c.frames >= source.sample_rate() as usize);
    assert!(source.take_error().is_none());
}

#[test]
fn hw_a_stop_ends_a_waiting_read() {
    let Some(device) = input() else { return };
    let mut source = DeviceCapture::open(&device, &DeviceOptions::new()).unwrap();
    let stop = source.stop_handle().unwrap();
    let rate = source.sample_rate() as usize;
    // Ten seconds of audio: the read waits until stopped.
    let mut buffer = source.buffer(frames(rate * 10));
    let stopper = thread::spawn(move || {
        thread::sleep(Duration::from_millis(300));
        stop.stop();
    });
    let start = Instant::now();
    assert!(matches!(
        source.fill_chunk(&mut buffer),
        Err(StreamingError::Stopped)
    ));
    assert!(start.elapsed() < Duration::from_secs(2));
    stopper.join().unwrap();
}

#[test]
fn hw_pause_and_resume() {
    let Some(device) = input() else { return };
    let mut source = DeviceCapture::open(&device, &DeviceOptions::new()).unwrap();
    let mut buffer = source.buffer(frames(1024));
    source.fill_chunk(&mut buffer).unwrap();
    match source.pause() {
        Err(e) => {
            eprintln!("pause refused: {e}");
            // A refused pause leaves the stream running.
            let c = capture(&mut source, 1024, 1.0);
            assert_real_time(
                &c,
                source.sample_rate(),
                1024,
                ring_frames(source.sample_rate()),
            );
        }
        Ok(()) => {
            eprintln!("paused");
            let xruns = source.xruns();
            // Long enough to overflow the ring if the device kept delivering.
            thread::sleep(Duration::from_secs(2));
            // The backlog is still there; after it a read is an error, not a wait.
            let start = Instant::now();
            let mut read = 0;
            let error = loop {
                match source.fill_chunk(&mut buffer) {
                    Ok(Some(n)) => read += n,
                    Ok(None) => panic!("a paused device ended"),
                    Err(e) => break e,
                }
                assert!(
                    read < ring_frames(source.sample_rate()) * 2,
                    "audio while paused"
                );
            };
            assert!(matches!(error, StreamingError::DevicePaused), "{error}");
            assert!(start.elapsed() < Duration::from_secs(1));
            eprintln!("{read} frames of backlog, then {error}");
            source.resume().unwrap();
            let c = capture(&mut source, 1024, 1.0);
            assert_eq!(c.duplicates, 0);
            assert_eq!(c.xruns, xruns, "the device delivered audio while paused");
            assert_live(&c.per_channel);

            // A read can wait for a paused device instead, and carries on after a resume.
            let control = source.control();
            control.wait_while_paused(true);
            source.pause().unwrap();
            let resumer = thread::spawn(move || {
                thread::sleep(Duration::from_millis(300));
                control.resume().unwrap();
            });
            let rate = source.sample_rate() as usize;
            let mut long = source.buffer(frames(rate));
            assert_eq!(source.fill_chunk(&mut long).unwrap(), Some(rate));
            resumer.join().unwrap();
        }
    }
}

#[cfg(feature = "async")]
#[test]
fn hw_async_capture() {
    use audio_samples_streaming::AsyncAudioStream;
    use futures_util::StreamExt;

    let Some(device) = input() else { return };
    let source = DeviceCapture::open(&device, &DeviceOptions::new()).unwrap();
    let rate = source.sample_rate() as usize;
    let mut stream = AsyncAudioStream::with_chunk(source, frames(1024)).unwrap();
    futures_executor::block_on(async {
        let mut total = 0;
        while total < rate {
            let chunk = stream.next().await.unwrap().unwrap();
            total += chunk.samples_per_channel().get();
        }
        // Dropping the stream closes the device without waiting for another chunk.
        let start = Instant::now();
        stream.stop().await;
        assert!(start.elapsed() < Duration::from_millis(500));
    });
}

#[test]
fn hw_duplex() {
    if std::env::var("STREAMING_HW_DUPLEX").is_err() {
        return;
    }
    let Some(device) = input() else { return };
    let mut source = DeviceCapture::open(&device, &DeviceOptions::new()).unwrap();
    let options = DeviceOptions::new().sample_rate(source.sample_rate());
    let Some(output) = AudioDevice::default_output() else {
        eprintln!("no output device");
        return;
    };
    let mut sink = DevicePlayback::open(&output, &options.channels(source.channels())).unwrap();
    let mut buffer = source.buffer(frames(256));
    let start = Instant::now();
    while start.elapsed() < Duration::from_secs(3) {
        source.fill_chunk(&mut buffer).unwrap();
        // Quiet, to avoid feedback.
        buffer.apply(|s| s * 0.05);
        sink.write_chunk(&buffer).unwrap();
    }
    eprintln!(
        "input xruns {}, output xruns {}",
        source.xruns(),
        sink.xruns()
    );
    sink.finalize().unwrap();
    assert_eq!(source.xruns(), 0);
}

/// Needs a person to pull the cable. A lost device must end the capture with an error, not a
/// hang or a silent end.
#[test]
fn hw_unplug() {
    if std::env::var("STREAMING_HW_UNPLUG").is_err() {
        return;
    }
    let Some(device) = input() else { return };
    let mut source = DeviceCapture::open(&device, &DeviceOptions::new()).unwrap();
    let mut buffer = source.buffer(frames(1024));
    eprintln!("capturing: pull the cable within 30 s");
    let start = Instant::now();
    let error = loop {
        match source.fill_chunk(&mut buffer) {
            Ok(Some(_)) => {}
            Ok(None) => panic!("the capture ended without an error"),
            Err(e) => break e,
        }
        assert!(
            start.elapsed() < Duration::from_secs(30),
            "no error in 30 s"
        );
    };
    eprintln!("ended after {:?} with: {error}", start.elapsed());
    assert!(matches!(
        error,
        StreamingError::Device(_) | StreamingError::DeviceStalled(_)
    ));
    // Every later read is an error too.
    assert!(source.fill_chunk(&mut buffer).is_err());
}

/// The microphone through rodio's mixer, quietly, for two seconds.
#[cfg(feature = "rodio")]
#[test]
fn hw_rodio_duplex() {
    use audio_samples_streaming::RodioSource;
    use rodio::{DeviceSinkBuilder, Player};

    if std::env::var("STREAMING_HW_DUPLEX").is_err() {
        return;
    }
    let Some(device) = input() else { return };
    let source = DeviceCapture::open(&device, &DeviceOptions::new()).unwrap();
    let control = source.control();
    let quiet = source.process(|chunk| {
        chunk.apply(|s| s * 0.05);
        Ok(())
    });
    let rodio_source = RodioSource::with_chunk(quiet, frames(512));
    let errors = rodio_source.errors();
    let device_sink = DeviceSinkBuilder::open_default_sink().unwrap();
    let player = Player::connect_new(device_sink.mixer());
    player.append(rodio_source);
    thread::sleep(Duration::from_secs(2));
    player.stop();
    assert!(errors.take().is_none());
    eprintln!("input xruns {}", control.xruns());
}
