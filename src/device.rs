//! State shared by a device stream's callbacks and the application thread.

use std::sync::atomic::{AtomicBool, AtomicU32, AtomicU64, Ordering};
use std::sync::{Arc, Condvar, Mutex, Once};
use std::time::{Duration, Instant};

use cpal::traits::StreamTrait;
use cpal::{ErrorKind, SupportedBufferSize, SupportedStreamConfig};

use crate::error::StreamingError;

/// The longest callback period that can be requested.
const MAX_LATENCY: Duration = Duration::from_secs(1);
/// How long a running device may go without moving any audio.
const STALL: Duration = Duration::from_secs(5);
/// The ring holds this many callback periods.
const RING_PERIODS: usize = 8;
const DEFAULT_PERIOD: u32 = 1024;
/// The largest ring, in samples. Some drivers accept sample rates of billions of hertz.
const MAX_RING: u64 = 1 << 26;

pub(crate) struct Link {
    condvar: Condvar,
    mutex: Mutex<()>,
    stall: Duration,
    paused: AtomicBool,
    failed: AtomicBool,
    error: Mutex<Option<cpal::Error>>,
    /// Whether a shortage in the callback is an xrun.
    pub(crate) active: AtomicBool,
    pub(crate) xruns: AtomicU32,
    /// Time from a playback callback until its block has been heard, in nanoseconds.
    pub(crate) delay: AtomicU64,
}

impl Link {
    pub(crate) fn new() -> Self {
        Self::with_stall(STALL)
    }

    pub(crate) fn with_stall(stall: Duration) -> Self {
        Self {
            condvar: Condvar::new(),
            mutex: Mutex::new(()),
            stall,
            paused: AtomicBool::new(false),
            failed: AtomicBool::new(false),
            error: Mutex::new(None),
            active: AtomicBool::new(false),
            xruns: AtomicU32::new(0),
            delay: AtomicU64::new(0),
        }
    }

    /// Wake the application thread. Takes no lock, so a callback can call it.
    #[inline]
    pub(crate) fn notify(&self) {
        self.condvar.notify_one();
    }

    /// Wait briefly for the callback. `progress` is when audio last moved.
    ///
    /// # Errors
    /// The device failed, is paused, or has moved nothing for too long.
    pub(crate) fn wait(&self, progress: Instant) -> Result<(), StreamingError> {
        self.check()?;
        if self.is_paused() {
            return Err(StreamingError::DevicePaused);
        }
        if progress.elapsed() > self.stall {
            return Err(match self.take_error() {
                Some(e) => StreamingError::Device(e),
                None => StreamingError::DeviceStalled(self.stall),
            });
        }
        // The timeout covers a notification sent just before the wait begins.
        let guard = self.mutex.lock().unwrap_or_else(|e| e.into_inner());
        let _ = self.condvar.wait_timeout(guard, Duration::from_micros(500));
        Ok(())
    }

    /// An error if the device is lost.
    pub(crate) fn check(&self) -> Result<(), StreamingError> {
        if !self.failed.load(Ordering::Acquire) {
            return Ok(());
        }
        let error = self.error.lock().unwrap_or_else(|e| e.into_inner()).clone();
        Err(StreamingError::Device(error.unwrap_or_else(|| {
            cpal::Error::new(ErrorKind::DeviceNotAvailable)
        })))
    }

    /// Record an error from the device's error callback.
    pub(crate) fn report(&self, error: cpal::Error) {
        match error.kind() {
            ErrorKind::Xrun => {
                self.count_xrun();
                return;
            }
            // The stream carries on after these.
            ErrorKind::DeviceChanged | ErrorKind::RealtimeDenied => return,
            _ => {}
        }
        let fatal = matches!(
            error.kind(),
            ErrorKind::DeviceNotAvailable
                | ErrorKind::HostUnavailable
                | ErrorKind::PermissionDenied
                | ErrorKind::StreamInvalidated
        );
        let mut slot = self.error.lock().unwrap_or_else(|e| e.into_inner());
        // The error that ended the stream is kept.
        if !self.failed.load(Ordering::Acquire) {
            *slot = Some(error);
        }
        if fatal {
            self.failed.store(true, Ordering::Release);
        }
        drop(slot);
        self.notify();
    }

    /// Take the last error, unless the device is lost: that error stays.
    pub(crate) fn take_error(&self) -> Option<cpal::Error> {
        let mut slot = self.error.lock().unwrap_or_else(|e| e.into_inner());
        if self.failed.load(Ordering::Acquire) {
            slot.clone()
        } else {
            slot.take()
        }
    }

    pub(crate) fn count_xrun(&self) {
        if self.active.load(Ordering::Acquire) {
            self.xruns.fetch_add(1, Ordering::Relaxed);
        }
    }

    pub(crate) fn is_paused(&self) -> bool {
        self.paused.load(Ordering::Acquire)
    }

    pub(crate) fn pause(&self, stream: &cpal::Stream) -> Result<(), StreamingError> {
        stream.pause()?;
        self.paused.store(true, Ordering::Release);
        Ok(())
    }

    pub(crate) fn resume(&self, stream: &cpal::Stream) -> Result<(), StreamingError> {
        stream.play()?;
        self.paused.store(false, Ordering::Release);
        Ok(())
    }
}

/// Frames in a callback period of `latency`.
fn period_frames(latency: Option<Duration>, rate: u32) -> Result<Option<u32>, StreamingError> {
    let Some(latency) = latency else {
        return Ok(None);
    };
    let frames = (latency.as_secs_f64() * f64::from(rate)).round() as u32;
    if latency > MAX_LATENCY || frames == 0 {
        return Err(StreamingError::Parameter(format!(
            "target latency must be at least one frame and at most {MAX_LATENCY:?}, not {latency:?}"
        )));
    }
    Ok(Some(frames))
}

/// Open and start a stream. `build` makes it, given a ring capacity in samples.
pub(crate) fn open<R>(
    supported: &SupportedStreamConfig,
    latency: Option<Duration>,
    mut build: impl FnMut(
        cpal::StreamConfig,
        usize,
        Arc<Link>,
    ) -> Result<(cpal::Stream, R), StreamingError>,
) -> Result<(cpal::Stream, R, Arc<Link>), StreamingError> {
    let rate = supported.sample_rate();
    let channels = supported.channels();
    if channels == 0 || rate == 0 {
        return Err(StreamingError::Unsupported(format!(
            "device with {channels} channels at {rate} Hz"
        )));
    }
    let requested = period_frames(latency, rate)?;
    let config = cpal::StreamConfig {
        channels,
        sample_rate: rate,
        buffer_size: requested.map_or(cpal::BufferSize::Default, cpal::BufferSize::Fixed),
    };
    let smallest = match supported.buffer_size() {
        SupportedBufferSize::Range { min, .. } => *min,
        SupportedBufferSize::Unknown => 0,
    };
    let mut period = requested.unwrap_or_else(|| DEFAULT_PERIOD.max(smallest.min(rate)));
    let capacity = |period: u32| {
        let samples = RING_PERIODS as u64 * u64::from(period) * u64::from(channels);
        if samples > MAX_RING {
            return Err(StreamingError::Unsupported(format!(
                "{channels} channels at {rate} Hz with {period} frames per callback"
            )));
        }
        Ok(samples as usize)
    };

    let mut link = Arc::new(Link::new());
    let (mut stream, mut ring) = build(config, capacity(period)?, Arc::clone(&link))?;
    // A driver's own period can be longer than the ring can feed.
    let actual = stream.buffer_size().unwrap_or(0).min(rate);
    if requested.is_none() && actual as usize > period as usize * RING_PERIODS / 2 {
        drop(stream);
        period = actual;
        link = Arc::new(Link::new());
        (stream, ring) = build(config, capacity(period)?, Arc::clone(&link))?;
    }
    stream.play()?;
    Ok((stream, ring, link))
}

/// Call `$build::<T>` for the sample type of `$format`.
macro_rules! for_format {
    ($format:expr, $build:ident($($arg:expr),*)) => {
        match $format {
            cpal::SampleFormat::I8 => $build::<i8>($($arg),*),
            cpal::SampleFormat::I16 => $build::<i16>($($arg),*),
            cpal::SampleFormat::I24 => $build::<cpal::I24>($($arg),*),
            cpal::SampleFormat::I32 => $build::<i32>($($arg),*),
            cpal::SampleFormat::I64 => $build::<i64>($($arg),*),
            cpal::SampleFormat::U8 => $build::<u8>($($arg),*),
            cpal::SampleFormat::U16 => $build::<u16>($($arg),*),
            cpal::SampleFormat::U24 => $build::<cpal::U24>($($arg),*),
            cpal::SampleFormat::U32 => $build::<u32>($($arg),*),
            cpal::SampleFormat::U64 => $build::<u64>($($arg),*),
            cpal::SampleFormat::F32 => $build::<f32>($($arg),*),
            cpal::SampleFormat::F64 => $build::<f64>($($arg),*),
            fmt => Err(StreamingError::Unsupported(format!("sample format {fmt:?}"))),
        }
    };
}
pub(crate) use for_format;

/// Ask for `SCHED_FIFO` priority on Linux; without permission the priority stays as it is.
#[cfg(target_os = "linux")]
pub(crate) fn try_set_rt_priority(once: &Once) {
    once.call_once(|| {
        let param = libc::sched_param { sched_priority: 80 };
        // SAFETY: the thread is the calling one and `param` lives through the call.
        unsafe { libc::pthread_setschedparam(libc::pthread_self(), libc::SCHED_FIFO, &param) };
    });
}

#[cfg(not(target_os = "linux"))]
pub(crate) fn try_set_rt_priority(_once: &Once) {}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn latency_is_bounded() {
        let ok = period_frames(Some(Duration::from_millis(10)), 48_000);
        assert_eq!(ok.unwrap(), Some(480));
        assert_eq!(period_frames(None, 48_000).unwrap(), None);
        for bad in [
            Duration::ZERO,
            Duration::from_nanos(1),
            Duration::from_secs(2),
            Duration::MAX,
        ] {
            assert!(period_frames(Some(bad), 48_000).is_err(), "{bad:?}");
        }
    }

    #[test]
    fn a_lost_device_stays_an_error() {
        let link = Link::new();
        link.report(cpal::Error::new(ErrorKind::DeviceNotAvailable));
        link.report(cpal::Error::new(ErrorKind::BackendError));
        for _ in 0..2 {
            assert!(matches!(
                link.wait(Instant::now()),
                Err(StreamingError::Device(e)) if e.kind() == ErrorKind::DeviceNotAvailable
            ));
        }
    }

    #[test]
    fn a_passing_error_is_kept_for_the_caller() {
        let link = Link::new();
        link.report(cpal::Error::new(ErrorKind::BackendError));
        assert!(link.check().is_ok());
        assert_eq!(link.take_error().unwrap().kind(), ErrorKind::BackendError);
        assert!(link.take_error().is_none());
    }

    #[test]
    fn xruns_count_only_while_active() {
        let link = Link::new();
        link.report(cpal::Error::new(ErrorKind::Xrun));
        assert_eq!(link.xruns.load(Ordering::Relaxed), 0);
        link.active.store(true, Ordering::Release);
        link.report(cpal::Error::new(ErrorKind::Xrun));
        assert_eq!(link.xruns.load(Ordering::Relaxed), 1);
    }
}
