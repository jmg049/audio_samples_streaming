/// Play a file on the default output device.
///
/// Usage: cargo run --example device_playback --features device,wav -- input.wav
use audio_samples_streaming::{AudioStream, StreamingResult, open};

fn main() -> StreamingResult<()> {
    let input = std::env::args()
        .nth(1)
        .unwrap_or_else(|| "input.wav".into());
    let frames = open(&input)?.play()?;
    println!("played {frames} frames");
    Ok(())
}
