//! Transfers between the application thread and a device callback through a ring buffer.

use rtrb::{Consumer, CopyToUninit, Producer, chunks::ChunkError};

use crate::notify::AudioNotifier;

/// Write all of `samples`, waiting for room as often as needed. Whole frames of `channels`
/// samples are written at a time, so a callback never sees part of a frame.
pub(crate) fn push_all(
    producer: &mut Producer<f32>,
    notifier: &AudioNotifier,
    channels: usize,
    mut samples: &[f32],
) {
    while !samples.is_empty() {
        let n = whole_frames(producer.slots().min(samples.len()), channels);
        if n == 0 {
            notifier.wait();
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
    }
}

/// Fill all of `out`, waiting for samples as often as needed. Whole frames of `channels` samples
/// are taken at a time, so the room left for the callback is always whole frames.
pub(crate) fn pop_all(
    consumer: &mut Consumer<f32>,
    notifier: &AudioNotifier,
    channels: usize,
    out: &mut [f32],
) {
    let mut done = 0;
    while done < out.len() {
        let n = whole_frames(consumer.slots().min(out.len() - done), channels);
        if n == 0 {
            notifier.wait();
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
    }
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
        let notifier = Arc::new(AudioNotifier::new());
        let callback = Arc::clone(&notifier);
        let device = thread::spawn(move || {
            let mut heard = Vec::new();
            while heard.len() < 1000 {
                let mut block = [f32::NAN; 16];
                let n = consumer.slots().min(16);
                assert_eq!(n % 2, 0, "part of a frame");
                drain_or_silence(&mut consumer, &mut block, 0.0, |x| x);
                heard.extend_from_slice(&block[..n]);
                callback.notify();
                thread::yield_now();
            }
            heard
        });
        push_all(&mut producer, &notifier, 2, &ramp(1000));
        assert_eq!(device.join().unwrap(), ramp(1000));
    }

    #[test]
    fn a_chunk_larger_than_the_ring_is_read_whole() {
        let (mut producer, mut consumer) = rtrb::RingBuffer::new(64);
        let notifier = Arc::new(AudioNotifier::new());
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
        pop_all(&mut consumer, &notifier, 2, &mut out);
        device.join().unwrap();
        assert_eq!(out, ramp(1000));
    }

    #[test]
    fn a_short_tail_is_played_before_silence() {
        let (mut producer, mut consumer) = rtrb::RingBuffer::new(64);
        push_all(&mut producer, &AudioNotifier::new(), 1, &[1.0, 2.0, 3.0]);
        let mut block = [9.0; 8];
        assert!(drain_or_silence(&mut consumer, &mut block, 0.0, |x| x));
        assert_eq!(block, [1.0, 2.0, 3.0, 0.0, 0.0, 0.0, 0.0, 0.0]);
        assert_eq!(producer.slots(), 64);
    }
}
