/// Copy a file with async code. Reading and writing happen on their own threads.
///
/// Usage: cargo run --example async_stream --features async,wav -- input.wav output.wav
use audio_samples::nzu;
use audio_samples_streaming::{
    AsyncAudioSink, AsyncAudioStream, AudioStream, FileSink, StreamingResult, open,
};
use futures_util::StreamExt;

async fn copy(input: &str, output: &str) -> StreamingResult<()> {
    let source = open(input)?;
    let mut sink = AsyncAudioSink::new(FileSink::create(output, source.format())?)?;
    let mut stream = AsyncAudioStream::with_chunk(source, nzu!(4096))?;
    while let Some(chunk) = stream.next().await {
        sink.write_chunk(chunk?).await?;
    }
    sink.finalize().await
}

fn main() -> StreamingResult<()> {
    let mut args = std::env::args().skip(1);
    let input = args.next().unwrap_or_else(|| "input.wav".into());
    let output = args.next().unwrap_or_else(|| "output.wav".into());
    // Any runtime works.
    futures_executor::block_on(copy(&input, &output))
}
