mod trace;

use std::path::Path;
use std::process::ExitCode;

type Result<T> = std::result::Result<T, Box<dyn std::error::Error>>;

const USAGE: &str = "speech conformance [--trace <new.jsonl>]
speech replay --trace <input.jsonl>
speech models list|verify [--manifest <manifest.toml>]
Desktop operations (build with --features native):
speech devices
speech record <new.wav> <seconds> [--device <id>]
speech play <input.wav> [--device <id>]";

fn print_json(value: &impl serde::Serialize) -> Result<()> {
    println!("{}", serde_json::to_string(value)?);
    Ok(())
}

#[cfg(all(
    feature = "native",
    any(target_os = "windows", target_os = "linux", target_os = "macos")
))]
fn desktop(args: &[&str]) -> Result<()> {
    use speech_runtime::audio;
    use std::time::Duration;
    let (command, device) = match args {
        [command @ .., "--device", id] => (command, Some(*id)),
        _ => (args, None),
    };
    match command {
        ["devices"] if device.is_none() => print_json(&audio::devices()?),
        ["record", path, seconds] => {
            let duration = Duration::try_from_secs_f64(seconds.parse()?)?;
            print_json(&audio::record(path, duration, device)?)
        }
        ["play", path] => print_json(&audio::play(path, device)?),
        _ => Err(USAGE.into()),
    }
}

#[cfg(not(all(
    feature = "native",
    any(target_os = "windows", target_os = "linux", target_os = "macos")
)))]
fn desktop(_: &[&str]) -> Result<()> {
    Err("desktop audio requires Windows, Linux or macOS and --features native".into())
}

#[cfg(not(target_family = "wasm"))]
fn models(action: &str, options: &[&str]) -> Result<()> {
    let path = match options {
        [] => "models/manifest.toml",
        ["--manifest", path] => path,
        _ => return Err(USAGE.into()),
    };
    let manifest = speech_models::manifest::Manifest::read(path)?;
    if action == "list" {
        return print_json(&manifest.models());
    }
    manifest.verify()?;
    let verified: Vec<_> = manifest.models().iter().map(|model| &model.id).collect();
    print_json(&serde_json::json!({ "verified": verified }))
}

fn run(args: &[&str]) -> Result<()> {
    match args {
        [] | ["--help" | "-h"] => println!("{USAGE}"),
        ["--version" | "-V"] => println!("speech {}", env!("CARGO_PKG_VERSION")),
        ["conformance"] => print_json(&trace::conformance(None)?)?,
        ["conformance", "--trace", path] => {
            print_json(&trace::conformance(Some(Path::new(path)))?)?
        }
        ["replay", "--trace", path] => print_json(&trace::replay(Path::new(path))?)?,
        #[cfg(not(target_family = "wasm"))]
        ["models", action @ ("list" | "verify"), options @ ..] => models(action, options)?,
        ["devices" | "record" | "play", ..] => desktop(args)?,
        _ => return Err(format!("invalid arguments\n{USAGE}").into()),
    }
    Ok(())
}

fn main() -> ExitCode {
    let args: Vec<_> = std::env::args().skip(1).collect();
    let args: Vec<_> = args.iter().map(String::as_str).collect();
    match run(&args) {
        Ok(()) => ExitCode::SUCCESS,
        Err(error) => {
            eprintln!("speech: {error}");
            ExitCode::FAILURE
        }
    }
}
