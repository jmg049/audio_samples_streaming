/// Record from the default input device.
///
/// Usage: cargo run --example device_capture --features device,wav -- output.wav [seconds]
use std::time::Duration;

use audio_samples_streaming::{AudioStream, DeviceCapture, StreamingResult};

fn main() -> StreamingResult<()> {
    let mut args = std::env::args().skip(1);
    let output = args.next().unwrap_or_else(|| "capture.wav".into());
    let seconds = args.next().and_then(|s| s.parse().ok()).unwrap_or(5);

    let mut source = DeviceCapture::from_default_input(None)?;
    println!("recording {seconds} s: {}", source.format());
    (&mut source)
        .take(Duration::from_secs(seconds))
        .save(&output)?;
    println!("saved {output}, {} dropouts", source.xruns());
    Ok(())
}
