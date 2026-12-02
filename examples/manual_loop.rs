/// The loop behind `save`, written out, for work that needs control over each chunk.
///
/// Usage: cargo run --example manual_loop --features wav -- input.wav output.wav
use audio_samples::nzu;
use audio_samples_streaming::{AudioSink, AudioStream, FileSink, StreamingResult, open};

fn main() -> StreamingResult<()> {
    let mut args = std::env::args().skip(1);
    let input = args.next().unwrap_or_else(|| "input.wav".into());
    let output = args.next().unwrap_or_else(|| "output.wav".into());

    let mut source = open(&input)?;
    let mut sink = FileSink::create(&output, source.format())?;
    let mut buffer = source.buffer(nzu!(1024));
    while source.fill_chunk(&mut buffer)?.is_some() {
        buffer.apply(|sample| sample * 0.5);
        sink.write_chunk(&buffer)?;
    }
    sink.finalize()?;
    Ok(())
}
