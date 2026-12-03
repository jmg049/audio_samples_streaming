use std::num::NonZeroUsize;
use std::time::Duration;

use audio_samples::{AudioSamples, traits::StandardSample};

use crate::adapters::{Process, Take, fill_exact};
use crate::error::{StreamingError, StreamingResult};
use crate::format::AudioFormat;
use crate::pipeline;
use crate::stop::StopHandle;

/// Pull-based audio source.
///
/// Implementors produce audio frame-by-frame into a caller-owned buffer. The buffer must be
/// pre-allocated with the correct channel count and sample rate before the first call —
/// both are fixed by the source at construction time.
pub trait AudioStream {
    /// The PCM sample type produced by this source (e.g. `f32`, `i16`).
    type Sample: StandardSample;

    /// The error type, convertible to [`StreamingError`].
    type Error: Into<StreamingError>;

    /// The sample rate and channel count of the audio. They never change.
    fn format(&self) -> AudioFormat;

    /// Fill `buffer` with the next chunk of audio frames.
    ///
    /// Returns `Ok(Some(n))` where `n` is the number of frames written, from 1 to the number
    /// of frames in `buffer`, or `Ok(None)` when
    /// the stream is exhausted. The buffer dimensions (channel count, sample rate, frame
    /// capacity) must match what the source was configured with.
    fn fill_chunk(
        &mut self,
        buffer: &mut AudioSamples<'static, Self::Sample>,
    ) -> Result<Option<usize>, Self::Error>;

    /// A handle that makes a waiting call stop, if this source can wait for long. A source that
    /// wraps another passes its handle on.
    fn stop_handle(&self) -> Option<StopHandle> {
        None
    }

    /// A silent buffer of `frames` frames in this source's format, for
    /// [`fill_chunk`](Self::fill_chunk).
    fn buffer(&self, frames: NonZeroUsize) -> AudioSamples<'static, Self::Sample> {
        self.format().buffer(frames)
    }

    /// Change every chunk with `function`, which must keep its format and length.
    ///
    /// `function` sees one chunk at a time, so an operation that needs the audio before it has
    /// to keep that itself. For an IIR filter, `filter` and `ChunkFilter` do that (`filter`
    /// feature).
    fn process<F>(self, function: F) -> Process<Self, F>
    where
        Self: Sized,
        F: FnMut(&mut AudioSamples<'static, Self::Sample>) -> StreamingResult<()>,
    {
        Process::new(self, function)
    }

    /// Run every channel through an IIR filter designed for this source's sample rate. The
    /// filter keeps its state between chunks, so the result is the same as filtering the
    /// whole signal at once.
    ///
    /// ```
    /// # #[cfg(feature = "wav")] fn main() -> audio_samples_streaming::StreamingResult<()> {
    /// use audio_samples::nzu;
    /// use audio_samples::operations::types::IirFilterDesign;
    /// use audio_samples_streaming::{AudioStream, open};
    ///
    /// let design = IirFilterDesign::butterworth_highpass(nzu!(2), 80.0);
    /// # if false {
    /// open("voice.wav")?.filter(&design)?.save("voice_no_rumble.wav")?;
    /// # }
    /// # Ok(())
    /// # }
    /// # #[cfg(not(feature = "wav"))] fn main() {}
    /// ```
    ///
    /// # Errors
    /// The design is not valid at this sample rate.
    #[cfg(feature = "filter")]
    fn filter(
        self,
        design: &audio_samples::operations::types::IirFilterDesign,
    ) -> StreamingResult<crate::Filtered<Self>>
    where
        Self: Sized,
    {
        let filter = crate::ChunkFilter::new(design, self.format())?;
        crate::Filtered::new(self, filter)
    }

    /// Stop after `duration`, or at the end if that is sooner.
    fn take(self, duration: Duration) -> Take<Self>
    where
        Self: Sized,
    {
        Take::new(self, duration)
    }

    /// Convert to `sample_rate` hertz at high quality. For another quality use
    /// [`ResampledStream::new`](crate::ResampledStream::new).
    ///
    /// # Errors
    /// `sample_rate` is zero or too far from the source's.
    #[cfg(feature = "resampling")]
    fn resample(self, sample_rate: u32) -> StreamingResult<crate::ResampledStream<Self>>
    where
        Self: Sized,
        Self::Sample: 'static,
    {
        crate::ResampledStream::new(self, sample_rate, crate::ResamplingQuality::High)
    }

    /// Write everything to `sink` and finalize it. Returns the number of frames.
    ///
    /// # Errors
    /// Reading or writing fails.
    fn write_to<K>(mut self, sink: K) -> StreamingResult<usize>
    where
        Self: Sized,
        Self::Sample: 'static,
        K: AudioSink<Sample = Self::Sample>,
    {
        let mut buffer = self.buffer(CHUNK);
        pipeline::run_finalized(&mut self, sink, &mut buffer)
    }

    /// Write everything to a WAV, FLAC or Opus file, chosen by the extension. Returns the number of
    /// frames. WAV keeps the sample type.
    ///
    /// # Errors
    /// The file cannot be created in this format, or reading or writing fails.
    #[cfg(any(feature = "wav", feature = "flac", feature = "opus"))]
    fn save<P: AsRef<std::path::Path>>(self, path: P) -> StreamingResult<usize>
    where
        Self: Sized,
        Self::Sample: 'static,
    {
        let sink = crate::FileSink::create(path, self.format())?;
        self.write_to(sink)
    }

    /// Play everything on the default output device, and wait until it has been heard. Returns
    /// the number of frames.
    ///
    /// The device is opened at the source's sample rate, and in its channel count unless that is
    /// one, which plays on every channel.
    ///
    /// # Errors
    /// There is no output device, it does not support the format, or reading or playing fails.
    #[cfg(feature = "device")]
    fn play(self) -> StreamingResult<usize>
    where
        Self: Sized + AudioStream<Sample = f32>,
    {
        let device = crate::AudioDevice::default_output().ok_or_else(|| {
            StreamingError::from(cpal::Error::new(cpal::ErrorKind::DeviceNotAvailable))
        })?;
        self.play_on(&device)
    }

    /// Play everything on `device`, as [`play`](Self::play) does.
    ///
    /// # Errors
    /// As for [`play`](Self::play).
    #[cfg(feature = "device")]
    fn play_on(self, device: &crate::AudioDevice) -> StreamingResult<usize>
    where
        Self: Sized + AudioStream<Sample = f32>,
    {
        let format = self.format();
        let mut options = crate::DeviceOptions::new().sample_rate(format.sample_rate.get());
        if format.channels.get() > 1 {
            options = options.channels(u16::try_from(format.channels.get()).map_err(|_| {
                StreamingError::Unsupported(format!("{} channels", format.channels))
            })?);
        }
        let sink = crate::DevicePlayback::open(device, &options)?;
        self.write_to(sink)
    }

    /// Read everything into memory. Do not use it on a source that has no end.
    ///
    /// # Errors
    /// Reading fails, or there is no audio ([`StreamingError::Exhausted`]).
    fn read_to_end(mut self) -> StreamingResult<AudioSamples<'static, Self::Sample>>
    where
        Self: Sized,
        Self::Sample: 'static,
    {
        let format = self.format();
        let channels = format.channels.get() as usize;
        let mut interleaved = Vec::new();
        let mut buffer = self.buffer(CHUNK);
        while fill_exact(&mut self, &mut buffer)?.is_some() {
            interleaved.extend(buffer.to_interleaved_vec());
            if buffer.samples_per_channel() != CHUNK {
                buffer = format.buffer(CHUNK);
            }
        }
        let frames = NonZeroUsize::new(interleaved.len() / channels);
        let mut out = format.buffer(frames.ok_or(StreamingError::Exhausted)?);
        let planar = out
            .as_multi_channel_mut()
            .and_then(|m| m.as_slice_mut())
            .ok_or_else(|| StreamingError::Parameter("buffer not contiguous".into()))?;
        let frames = planar.len() / channels;
        for (i, &s) in interleaved.iter().enumerate() {
            planar[(i % channels) * frames + i / channels] = s;
        }
        Ok(out)
    }

    /// Call `function` with every chunk of `frames` frames. The last can be shorter. Returns the
    /// number of frames.
    ///
    /// # Errors
    /// Reading or `function` fails.
    fn for_each_chunk<F>(mut self, frames: NonZeroUsize, mut function: F) -> StreamingResult<usize>
    where
        Self: Sized,
        Self::Sample: 'static,
        F: FnMut(&AudioSamples<'static, Self::Sample>) -> StreamingResult<()>,
    {
        let mut total = 0;
        let mut buffer = self.buffer(frames);
        while let Some(n) = fill_exact(&mut self, &mut buffer)? {
            function(&buffer)?;
            total += n;
            if buffer.samples_per_channel() != frames {
                buffer = self.buffer(frames);
            }
        }
        Ok(total)
    }

    /// Call `function` with windows of `frames` frames whose starts are `hop` frames apart, so
    /// that each window shares `frames - hop` frames with the one before. Returns the number
    /// of windows.
    ///
    /// The first window starts at the first frame. The last is filled out with silence, and is
    /// given only if it holds audio no earlier window held. A source shorter than one window
    /// gives one window.
    ///
    /// ```
    /// use audio_samples::{nzu, sample_rate, sine_wave};
    /// use audio_samples_streaming::{AudioStream, MemoryStream};
    /// use std::time::Duration;
    ///
    /// // 1000 frames in windows of 400, each starting 200 after the last: at 0, 200, 400 and
    /// // 600. The last ends with 200 frames of silence.
    /// let tone = sine_wave::<f32>(440.0, Duration::from_millis(125), sample_rate!(8_000), 0.5);
    /// let windows = MemoryStream::new(tone).for_each_window(nzu!(400), nzu!(200), |window| {
    ///     assert_eq!(window.samples_per_channel().get(), 400);
    ///     Ok(())
    /// })?;
    /// assert_eq!(windows, 4);
    /// # Ok::<(), audio_samples_streaming::StreamingError>(())
    /// ```
    ///
    /// # Errors
    /// `hop` is longer than `frames`, or reading or `function` fails.
    fn for_each_window<F>(
        mut self,
        frames: NonZeroUsize,
        hop: NonZeroUsize,
        function: F,
    ) -> StreamingResult<usize>
    where
        Self: Sized,
        Self::Sample: 'static,
        F: FnMut(&AudioSamples<'static, Self::Sample>) -> StreamingResult<()>,
    {
        crate::adapters::for_each_window(&mut self, frames, hop, function)
    }
}

/// Frames moved at a time when the caller does not say.
const CHUNK: NonZeroUsize = NonZeroUsize::new(4096).unwrap();

/// Lets a source be used by an adapter and kept.
impl<S: AudioStream + ?Sized> AudioStream for &mut S {
    type Sample = S::Sample;
    type Error = S::Error;

    fn stop_handle(&self) -> Option<StopHandle> {
        (**self).stop_handle()
    }

    fn format(&self) -> AudioFormat {
        (**self).format()
    }

    fn fill_chunk(
        &mut self,
        buffer: &mut AudioSamples<'static, Self::Sample>,
    ) -> Result<Option<usize>, Self::Error> {
        (**self).fill_chunk(buffer)
    }
}

/// Push-based audio sink.
///
/// Implementors consume audio chunks and write them to an underlying destination (file,
/// device, network, etc.). [`finalize`](Self::finalize) must be called exactly once when
/// all audio has been written — some implementations (e.g. WAV) write critical header
/// fields only at finalization time.
pub trait AudioSink {
    /// The PCM sample type accepted by this sink (e.g. `f32`, `i16`).
    type Sample: StandardSample;

    /// The error type, convertible to [`StreamingError`].
    type Error: Into<StreamingError>;

    /// Write `chunk` to the sink.
    fn write_chunk(
        &mut self,
        chunk: &AudioSamples<'static, Self::Sample>,
    ) -> Result<(), Self::Error>;

    /// A handle that makes a waiting call stop, if this sink can wait for long. A sink that
    /// wraps another passes its handle on.
    fn stop_handle(&self) -> Option<StopHandle> {
        None
    }

    /// Flush any internally buffered data to the underlying destination.
    ///
    /// For device sinks this blocks until the hardware has consumed all queued audio.
    fn flush(&mut self) -> Result<(), Self::Error>;

    /// Finalize the sink, flushing and releasing all resources.
    ///
    /// Must be called once when writing is complete. For a WAV sink this writes the correct byte-count fields into the WAV header; omitting it produces
    /// a malformed file.
    fn finalize(self) -> Result<(), Self::Error>;
}
