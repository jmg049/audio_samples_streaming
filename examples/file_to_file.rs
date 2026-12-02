/// Convert a file, holding one chunk in memory at a time.
///
/// Usage: cargo run --example file_to_file --features wav -- input.wav output.wav
use audio_samples_streaming::{AudioStream, StreamingResult, open};

fn main() -> StreamingResult<()> {
    let mut args = std::env::args().skip(1);
    let input = args.next().unwrap_or_else(|| "input.wav".into());
    let output = args.next().unwrap_or_else(|| "output.wav".into());

    let source = open(&input)?;
    println!("{input}: {}", source.format());
    let frames = source.save(&output)?;
    println!("{output}: {frames} frames");
    Ok(())
}
