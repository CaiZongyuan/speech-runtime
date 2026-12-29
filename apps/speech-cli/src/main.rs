mod trace;

use std::path::Path;
use std::process::ExitCode;

type Result<T> = std::result::Result<T, Box<dyn std::error::Error>>;

const USAGE: &str = "speech conformance [--trace <new.jsonl>]
speech replay --trace <input.jsonl>";

fn print_json(value: &impl serde::Serialize) -> Result<()> {
    println!("{}", serde_json::to_string(value)?);
    Ok(())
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
