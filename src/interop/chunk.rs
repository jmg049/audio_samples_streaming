use std::mem::ManuallyDrop;
use std::num::NonZeroUsize;
use std::ops::{Deref, DerefMut};
use std::sync::{Arc, Mutex, Weak};

use audio_samples::AudioSamples;
use audio_samples::traits::StandardSample;

use crate::format::AudioFormat;

/// Buffers to reuse, all of one shape.
pub(crate) struct Pool<T: StandardSample> {
    free: Mutex<Vec<AudioSamples<'static, T>>>,
    keep: usize,
    format: AudioFormat,
    frames: NonZeroUsize,
    mono: bool,
}

impl<T: StandardSample + 'static> Pool<T> {
    /// A pool of buffers shaped like `template`, which keeps at most `keep` unused ones.
    pub(crate) fn new(template: AudioSamples<'static, T>, keep: usize) -> Arc<Self> {
        Arc::new(Self {
            format: AudioFormat::of(&template),
            frames: template.samples_per_channel(),
            mono: template.as_mono().is_some(),
            free: Mutex::new(vec![template]),
            keep,
        })
    }

    pub(crate) fn format(&self) -> AudioFormat {
        self.format
    }

    pub(crate) fn take(&self) -> AudioSamples<'static, T> {
        let free = self.free.lock().unwrap_or_else(|e| e.into_inner()).pop();
        free.unwrap_or_else(|| {
            if self.mono {
                AudioSamples::zeros_mono(self.frames, self.format.sample_rate)
            } else {
                self.format.buffer(self.frames)
            }
        })
    }

    fn give_back(&self, buffer: AudioSamples<'static, T>) {
        // The holder may have put other audio in the chunk, and a source may have shortened it.
        let same = AudioFormat::of(&buffer) == self.format
            && buffer.samples_per_channel() == self.frames
            && buffer.as_mono().is_some() == self.mono;
        if !same {
            return;
        }
        let mut free = self.free.lock().unwrap_or_else(|e| e.into_inner());
        if free.len() < self.keep {
            free.push(buffer);
            return;
        }
        drop(free);
    }
}

/// A chunk of audio from an [`AsyncAudioStream`](crate::AsyncAudioStream).
///
/// Use it as the [`AudioSamples`] it holds. Its length is exactly the frames read. Dropping it
/// lets the stream reuse its memory.
pub struct AudioChunk<T: StandardSample + 'static> {
    samples: ManuallyDrop<AudioSamples<'static, T>>,
    pool: Weak<Pool<T>>,
}

impl<T: StandardSample + 'static> AudioChunk<T> {
    pub(crate) fn pooled(samples: AudioSamples<'static, T>, pool: &Arc<Pool<T>>) -> Self {
        Self {
            samples: ManuallyDrop::new(samples),
            pool: Arc::downgrade(pool),
        }
    }

    /// Keep the audio. Its memory is not reused.
    pub fn into_samples(self) -> AudioSamples<'static, T> {
        let mut this = ManuallyDrop::new(self);
        this.pool = Weak::new();
        // SAFETY: `this` is never dropped, so the samples are taken once.
        unsafe { ManuallyDrop::take(&mut this.samples) }
    }
}

impl<T: StandardSample + 'static> From<AudioSamples<'static, T>> for AudioChunk<T> {
    fn from(samples: AudioSamples<'static, T>) -> Self {
        Self {
            samples: ManuallyDrop::new(samples),
            pool: Weak::new(),
        }
    }
}

impl<T: StandardSample + 'static> Drop for AudioChunk<T> {
    fn drop(&mut self) {
        // SAFETY: the chunk is being dropped, and nothing uses the samples afterwards.
        let samples = unsafe { ManuallyDrop::take(&mut self.samples) };
        if let Some(pool) = self.pool.upgrade() {
            pool.give_back(samples);
        }
    }
}

impl<T: StandardSample + 'static> Deref for AudioChunk<T> {
    type Target = AudioSamples<'static, T>;

    fn deref(&self) -> &Self::Target {
        &self.samples
    }
}

impl<T: StandardSample + 'static> DerefMut for AudioChunk<T> {
    fn deref_mut(&mut self) -> &mut Self::Target {
        &mut self.samples
    }
}
