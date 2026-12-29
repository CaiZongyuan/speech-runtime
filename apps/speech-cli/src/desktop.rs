use super::{Result, print_json};
use clap::Subcommand;
use speech_runtime::audio;
use std::path::PathBuf;
use std::time::Duration;

#[derive(Subcommand)]
pub enum DeviceCommand {
    #[cfg(feature = "tinyasr")]
    /// Stream local recognition events from a file or an explicitly selected microphone.
    Asr(super::recognition::Recognize),
    /// List native devices and default routes.
    Devices,
    /// Record a new 16 kHz mono WAV for a fixed duration.
    Record {
        path: PathBuf,
        seconds: f64,
        #[arg(long)]
        device: Option<String>,
    },
    /// Play a local WAV through an output device.
    Play {
        path: PathBuf,
        #[arg(long)]
        device: Option<String>,
    },
}

pub fn run(command: DeviceCommand) -> Result<()> {
    match command {
        #[cfg(feature = "tinyasr")]
        DeviceCommand::Asr(args) => super::recognition::run(args),
        DeviceCommand::Devices => print_json(&audio::devices()?),
        DeviceCommand::Record {
            path,
            seconds,
            device,
        } => print_json(&audio::record(
            path,
            Duration::try_from_secs_f64(seconds)?,
            device.as_deref(),
        )?),
        DeviceCommand::Play { path, device } => print_json(&audio::play(path, device.as_deref())?),
    }
}
