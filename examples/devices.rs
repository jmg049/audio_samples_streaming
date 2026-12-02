/// List the sound devices and the formats they support.
///
/// Usage: cargo run --example devices --features device
use audio_samples_streaming::{AudioDevice, DeviceFormat, StreamingResult};

fn show(device: &AudioDevice, formats: StreamingResult<Vec<DeviceFormat>>) -> StreamingResult<()> {
    println!("  {} [{}]", device.name()?, device.id()?);
    for f in formats.unwrap_or_default() {
        println!(
            "    {} channels, {} to {} Hz",
            f.channels, f.min_sample_rate, f.max_sample_rate
        );
    }
    Ok(())
}

fn main() -> StreamingResult<()> {
    println!("Inputs:");
    for device in AudioDevice::inputs()? {
        show(&device, device.input_formats())?;
    }
    println!("Outputs:");
    for device in AudioDevice::outputs()? {
        show(&device, device.output_formats())?;
    }
    Ok(())
}
