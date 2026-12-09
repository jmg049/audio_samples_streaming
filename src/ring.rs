//! Transfers between the application thread and a device callback through a ring buffer.

use rtrb::{Consumer, CopyToUninit, Producer, chunks::ChunkError};

use std::time::Instant;

use crate::device::Link;
use crate::error::StreamingError;

/// Write all of `samples`, waiting for room as often as needed. Whole frames of `channels`
/// samples are written at a time, so a callback never sees part of a frame.
pub(crate) fn push_all(
    producer: &mut Producer<f32>,
    link: &Link,
    channels: usize,
    mut samples: &[f32],
) -> Result<(), StreamingError> {
    let mut progress = Instant::now();
    while !samples.is_empty() {
        let n = whole_frames(producer.slots().min(samples.len()), channels);
        if n == 0 {
            link.wait(&mut progress)?;
            continue;
        }
        let (now, rest) = samples.split_at(n);
        if let Ok(mut chunk) = producer.write_chunk_uninit(n) {
            let (first, second) = chunk.as_mut_slices();
            let mid = first.len();
            now[..mid].copy_to_uninit(first);
            now[mid..].copy_to_uninit(second);
            // SAFETY: both slices, which are all of the chunk, were written above.
            unsafe { chunk.commit_all() };
        }
        samples = rest;
        progress = Instant::now();
    }
    Ok(())
}

/// Fill all of `out`, waiting for samples as often as needed. Whole frames of `channels` samples
/// are taken at a time, so the room left for the callback is always whole frames.
pub(crate) fn pop_all(
    consumer: &mut Consumer<f32>,
    link: &Link,
    channels: usize,
    out: &mut [f32],
) -> Result<(), StreamingError> {
    let mut progress = Instant::now();
    let mut done = 0;
    while done < out.len() {
        let n = whole_frames(consumer.slots().min(out.len() - done), channels);
        if n == 0 {
            link.wait(&mut progress)?;
            continue;
        }
        if let Ok(chunk) = consumer.read_chunk(n) {
            let (first, second) = chunk.as_slices();
            let mid = done + first.len();
            out[done..mid].copy_from_slice(first);
            out[mid..done + n].copy_from_slice(second);
            chunk.commit_all();
        }
        done += n;
        progress = Instant::now();
    }
    Ok(())
}

/// Wait until the callback has taken everything.
pub(crate) fn drain(producer: &Producer<f32>, link: &Link) -> Result<(), StreamingError> {
    let mut progress = Instant::now();
    let mut free = producer.slots();
    while free < producer.buffer().capacity() {
        link.wait(&mut progress)?;
        let now = producer.slots();
        if now != free {
            free = now;
            progress = Instant::now();
        }
    }
    Ok(())
}

/// Fill a device callback's block with the samples available, then `silence`. Returns whether
/// the ring ran out.
pub(crate) fn drain_or_silence<T: Copy>(
    consumer: &mut Consumer<f32>,
    data: &mut [T],
    silence: T,
    convert: impl Fn(f32) -> T,
) -> bool {
    let n = consumer.slots().min(data.len());
    let written = match consumer.read_chunk(n) {
        Ok(chunk) => {
            let (first, second) = chunk.as_slices();
            for (dst, &src) in data.iter_mut().zip(first.iter().chain(second)) {
                *dst = convert(src);
            }
            chunk.commit_all();
            n
        }
        Err(ChunkError::TooFewSlots(_)) => 0,
    };
    data[written..].fill(silence);
    written < data.len()
}

fn whole_frames(samples: usize, channels: usize) -> usize {
    samples - samples % channels.max(1)
}

#[cfg(test)]
mod tests {
    use std::sync::Arc;
    use std::thread;

    use super::*;

    fn ramp(n: usize) -> Vec<f32> {
        (0..n).map(|i| i as f32).collect()
    }

    #[test]
    fn a_chunk_larger_than_the_ring_is_written_whole() {
        let (mut producer, mut consumer) = rtrb::RingBuffer::new(64);
        let notifier = Arc::new(Link::new());
        let callback = Arc::clone(&notifier);
        let device = thread::spawn(move || {
            let mut heard = Vec::new();
            while heard.len() < 1000 {
                let mut block = [f32::NAN; 16];
                drain_or_silence(&mut consumer, &mut block, f32::NAN, |x| x);
                // Counted afterwards, since more can arrive while the block is filled.
                let n = block.iter().filter(|x| !x.is_nan()).count();
                assert_eq!(n % 2, 0, "part of a frame");
                heard.extend_from_slice(&block[..n]);
                callback.notify();
                thread::yield_now();
            }
            heard
        });
        push_all(&mut producer, &notifier, 2, &ramp(1000)).unwrap();
        assert_eq!(device.join().unwrap(), ramp(1000));
    }

    #[test]
    fn a_chunk_larger_than_the_ring_is_read_whole() {
        let (mut producer, mut consumer) = rtrb::RingBuffer::new(64);
        let notifier = Arc::new(Link::new());
        let callback = Arc::clone(&notifier);
        let device = thread::spawn(move || {
            for x in ramp(1000) {
                while producer.push(x).is_err() {
                    thread::yield_now();
                }
                callback.notify();
            }
        });
        let mut out = vec![0.0; 1000];
        pop_all(&mut consumer, &notifier, 2, &mut out).unwrap();
        device.join().unwrap();
        assert_eq!(out, ramp(1000));
    }

    #[test]
    fn a_short_tail_is_played_before_silence() {
        let (mut producer, mut consumer) = rtrb::RingBuffer::new(64);
        push_all(&mut producer, &Link::new(), 1, &[1.0, 2.0, 3.0]).unwrap();
        let mut block = [9.0; 8];
        assert!(drain_or_silence(&mut consumer, &mut block, 0.0, |x| x));
        assert_eq!(block, [1.0, 2.0, 3.0, 0.0, 0.0, 0.0, 0.0, 0.0]);
        assert_eq!(producer.slots(), 64);
    }

    #[test]
    fn a_device_that_stops_is_an_error() {
        let (mut producer, mut consumer) = rtrb::RingBuffer::new(8);
        let link = Link::with_stall(std::time::Duration::from_millis(20));
        let stalled = |r| matches!(r, Err(StreamingError::DeviceStalled(_)));
        assert!(stalled(pop_all(&mut consumer, &link, 1, &mut [0.0; 4])));
        assert!(stalled(push_all(&mut producer, &link, 1, &ramp(100))));
        assert!(stalled(drain(&producer, &link)));
    }

    #[test]
    fn a_stop_ends_a_wait() {
        let (_producer, mut consumer) = rtrb::RingBuffer::new(8);
        let link = Arc::new(Link::new());
        let stopper = Arc::clone(&link);
        let thread = thread::spawn(move || {
            thread::sleep(std::time::Duration::from_millis(20));
            stopper.stop.stop();
        });
        let result = pop_all(&mut consumer, &link, 1, &mut [0.0; 4]);
        assert!(matches!(result, Err(StreamingError::Stopped)));
        thread.join().unwrap();
    }

    #[test]
    fn a_lost_device_ends_a_waiting_read_and_write() {
        let (mut producer, mut consumer) = rtrb::RingBuffer::new(8);
        for _ in 0..8 {
            producer.push(0.0).unwrap();
        }
        let link = Arc::new(Link::new());
        let device = Arc::clone(&link);
        // As cpal's error callback does when the device is unplugged.
        let thread = thread::spawn(move || {
            thread::sleep(std::time::Duration::from_millis(50));
            device.report(cpal::Error::new(cpal::ErrorKind::DeviceNotAvailable));
        });
        let start = Instant::now();
        let lost = |r| matches!(r, Err(StreamingError::Device(e)) if e.kind() == cpal::ErrorKind::DeviceNotAvailable);
        assert!(lost(pop_all(&mut consumer, &link, 1, &mut [0.0; 64])));
        assert!(start.elapsed() < std::time::Duration::from_secs(1));
        thread.join().unwrap();
        assert!(lost(push_all(&mut producer, &link, 1, &ramp(64))));
        assert!(lost(drain(&producer, &link)));
    }

    #[test]
    fn a_pause_is_an_error_or_a_wait() {
        let (mut producer, mut consumer) = rtrb::RingBuffer::new(8);
        let link = Arc::new(Link::with_stall(std::time::Duration::from_millis(30)));
        link.set_paused(true);
        let result = pop_all(&mut consumer, &link, 1, &mut [0.0; 4]);
        assert!(matches!(result, Err(StreamingError::DevicePaused)));

        // Longer than the stall limit, and no audio is lost.
        link.set_wait_while_paused(true);
        let device = Arc::clone(&link);
        let thread = thread::spawn(move || {
            thread::sleep(std::time::Duration::from_millis(120));
            device.set_paused(false);
            for x in ramp(4) {
                producer.push(x).unwrap();
            }
            device.notify();
        });
        let mut out = [9.0; 4];
        pop_all(&mut consumer, &link, 1, &mut out).unwrap();
        thread.join().unwrap();
        assert_eq!(out.as_slice(), ramp(4));
    }
}
