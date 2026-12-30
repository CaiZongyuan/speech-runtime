#[cfg(all(
    feature = "engines",
    any(target_os = "windows", target_os = "linux", target_os = "macos")
))]
mod cascade;
mod conversation;
#[cfg(all(
    feature = "native",
    any(target_os = "windows", target_os = "linux", target_os = "macos")
))]
mod desktop;
#[cfg(all(feature = "fetch", not(target_family = "wasm")))]
mod fetch;
#[cfg(all(
    feature = "engines",
    any(target_os = "windows", target_os = "linux", target_os = "macos")
))]
mod live;
#[cfg(all(
    feature = "tinyasr",
    any(target_os = "windows", target_os = "linux", target_os = "macos")
))]
mod recognition;
#[cfg(all(any(feature = "neutts", feature = "mili"), not(target_family = "wasm")))]
mod synthesis;
mod trace;
mod turn_trace;

use clap::{Args, Parser, Subcommand, ValueEnum};
use speech_runtime::dictation::Dictionary;
use std::io::{self, Write};
use std::path::PathBuf;
use std::process::ExitCode;

type Result<T> = std::result::Result<T, Box<dyn std::error::Error>>;

#[derive(Parser)]
#[command(
    name = "speech",
    version,
    about = "Local speech SDK, streaming tools and deterministic evaluation",
    arg_required_else_help = true
)]
struct Cli {
    #[command(subcommand)]
    command: Command,
}

#[derive(Subcommand)]
enum Command {
    /// Run the model-free cancellation case.
    Conformance {
        #[arg(long)]
        trace: Option<PathBuf>,
    },
    /// Replay an ordered JSONL scheduler trace and require identical outcomes.
    Replay {
        #[arg(long)]
        trace: PathBuf,
        /// Select fixed-vad-eou-v1 for a turn observation trace.
        #[arg(long)]
        policy: Option<String>,
    },
    /// List or verify a local lockfile, including auxiliary model assets.
    #[cfg(not(target_family = "wasm"))]
    Models {
        #[arg(value_enum)]
        action: ModelAction,
        #[arg(long, default_value = "models/manifest.toml")]
        manifest: PathBuf,
    },
    /// Preview local dictionary effects without loading a model.
    Clean {
        #[arg(long)]
        text: String,
        #[command(flatten)]
        terms: Terms,
    },
    /// Simulate a two-turn conversation including a false pause and a real interruption.
    Duplex {
        #[arg(long)]
        trace: Option<PathBuf>,
    },
    /// Transcribe a WAV and synthesize one local streaming reply into a new WAV.
    #[cfg(all(
        feature = "engines",
        any(target_os = "windows", target_os = "linux", target_os = "macos")
    ))]
    Cascade(cascade::Cascade),
    /// Run a time-limited microphone conversation with echo processing and cancellable playback.
    #[cfg(all(
        feature = "engines",
        any(target_os = "windows", target_os = "linux", target_os = "macos")
    ))]
    Talk(live::Talk),
    /// Score recorded observations against a pinned dataset manifest.
    Bench {
        kind: String,
        #[arg(long)]
        manifest: PathBuf,
        #[arg(long)]
        out: PathBuf,
    },
    /// Compare two compatible evaluation bundles.
    Compare {
        #[arg(long)]
        baseline: PathBuf,
        #[arg(long)]
        candidate: PathBuf,
    },
    /// Verify six independently evaluated run bundles and print review pins.
    Baseline {
        #[arg(long)]
        runs: PathBuf,
    },
    #[cfg(all(
        feature = "native",
        any(target_os = "windows", target_os = "linux", target_os = "macos")
    ))]
    #[command(flatten)]
    Desktop(desktop::DeviceCommand),
    #[cfg(all(any(feature = "neutts", feature = "mili"), not(target_family = "wasm")))]
    /// Synthesize segmented speech with a local voice engine.
    Tts(synthesis::Synthesize),
}

#[cfg(not(target_family = "wasm"))]
#[derive(Clone, Copy, ValueEnum)]
enum ModelAction {
    List,
    Verify,
    /// Install verified public TinyASR or Mili-TTS assets from a pinned manifest.
    #[cfg(feature = "fetch")]
    Fetch,
}

#[derive(Args, Default)]
struct Terms {
    #[arg(long)]
    dictionary: Option<PathBuf>,
    #[arg(long)]
    project: Option<String>,
}

impl Terms {
    fn load(&self) -> Result<Dictionary> {
        match &self.dictionary {
            None => Ok(Dictionary::default()),
            Some(path) => {
                let file = std::fs::File::open(path)?;
                if file.metadata()?.len() > speech_runtime::dictation::MAX_DICTIONARY_BYTES as u64 {
                    return Err("dictionary exceeds the size limit".into());
                }
                Ok(Dictionary::from_json(&std::io::read_to_string(file)?)?)
            }
        }
    }
}

fn print_json(value: &impl serde::Serialize) -> Result<()> {
    let mut out = io::stdout().lock();
    serde_json::to_writer(&mut out, value)?;
    out.write_all(b"\n")?;
    out.flush()?;
    Ok(())
}

fn run(command: Command) -> Result<()> {
    match command {
        Command::Conformance { trace: path } => print_json(&trace::conformance(path.as_deref())?),
        Command::Replay {
            trace: path,
            policy,
        } => match policy {
            Some(version) => print_json(&turn_trace::replay(&path, &version)?),
            None => print_json(&trace::replay(&path)?),
        },
        #[cfg(not(target_family = "wasm"))]
        Command::Models { action, manifest } => match action {
            #[cfg(feature = "fetch")]
            ModelAction::Fetch => fetch::install(&manifest),
            ModelAction::List => {
                print_json(&speech_models::manifest::Manifest::read(manifest)?.models())
            }
            ModelAction::Verify => {
                let manifest = speech_models::manifest::Manifest::read(manifest)?;
                manifest.verify()?;
                let verified: Vec<_> = manifest.models().iter().map(|m| &m.id).collect();
                print_json(&serde_json::json!({"verified":verified}))
            }
        },
        Command::Clean { text, terms } => {
            let dict = terms.load()?;
            let project = terms.project.as_deref();
            print_json(&serde_json::json!({
                "raw": text,
                "clean": dict.clean(&text, project)?,
                "spoken": dict.spoken_input(&text, project)?,
                "hints": dict.asr_hints(project),
            }))
        }
        Command::Duplex { trace } => conversation::simulate(trace.as_deref()),
        #[cfg(all(
            feature = "engines",
            any(target_os = "windows", target_os = "linux", target_os = "macos")
        ))]
        Command::Cascade(args) => cascade::run(args),
        #[cfg(all(
            feature = "engines",
            any(target_os = "windows", target_os = "linux", target_os = "macos")
        ))]
        Command::Talk(args) => live::run(args),
        Command::Bench {
            kind,
            manifest,
            out,
        } => print_json(&speech_bench::run(&kind, &manifest, &out)?),
        Command::Compare {
            baseline,
            candidate,
        } => print_json(&speech_bench::compare(&baseline, &candidate)?),
        Command::Baseline { runs } => print_json(&speech_bench::baseline(&runs)?),
        #[cfg(all(
            feature = "native",
            any(target_os = "windows", target_os = "linux", target_os = "macos")
        ))]
        Command::Desktop(command) => desktop::run(command),
        #[cfg(all(any(feature = "neutts", feature = "mili"), not(target_family = "wasm")))]
        Command::Tts(args) => synthesis::run(args),
    }
}

fn main() -> ExitCode {
    match run(Cli::parse().command) {
        Ok(()) => ExitCode::SUCCESS,
        Err(error) => {
            eprintln!("speech: {error}");
            ExitCode::FAILURE
        }
    }
}
