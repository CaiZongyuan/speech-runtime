use serde_json::{Value, json};
use std::fs;
use std::path::{Path, PathBuf};
use std::process::{Command, Output};

fn run(args: &[&str]) -> Output {
    Command::new(env!("CARGO_BIN_EXE_speech"))
        .args(args)
        .current_dir(Path::new(env!("CARGO_MANIFEST_DIR")).join("../.."))
        .output()
        .unwrap()
}

fn success(args: &[&str]) -> Value {
    let result = run(args);
    assert!(
        result.status.success(),
        "{}",
        String::from_utf8_lossy(&result.stderr)
    );
    serde_json::from_slice(&result.stdout).unwrap()
}

fn temp_path(label: &str) -> PathBuf {
    std::env::temp_dir().join(format!("speech-{label}-{}.jsonl", std::process::id()))
}

#[test]
fn public_cli_records_and_replays_the_same_cancellation_case() {
    let file = temp_path("conformance");
    let path = file.to_str().unwrap();
    let args = ["conformance", "--trace", path];
    let summary = success(&args);
    assert_eq!(
        summary,
        json!({
            "steps": 16,
            "rendered_frames": 480,
            "duplicate_receipts": 1,
            "stale_rejections": 2,
            "cancellations": 1,
            "peak_waiting": 1,
        })
    );
    assert!(
        !run(&args).status.success(),
        "trace output must not overwrite a prior run"
    );
    assert_eq!(success(&["replay", "--trace", path]), summary);
    fs::remove_file(file).unwrap();
}

#[test]
fn replay_rejects_unknown_versions_loss_future_observations_and_divergence() {
    let golden = include_str!("../../../benchmarks/fixtures/cancellation-v1.jsonl");
    let file = temp_path("invalid");
    let path = file.to_str().unwrap();
    for bad in [
        golden.replacen("scheduler.v1", "scheduler.v2", 1),
        golden.lines().skip(1).collect::<Vec<_>>().join("\n"),
        golden.replacen(r#""source_ns":0"#, r#""source_ns":1"#, 1),
        golden.replacen(r#""available_ns":2000000"#, r#""available_ns":0"#, 1),
        golden.replacen("cancelled", "released", 1),
        golden.lines().take(15).collect::<Vec<_>>().join("\n"),
        " ".repeat(65537),
    ] {
        fs::write(&file, bad).unwrap();
        assert!(!run(&["replay", "--trace", path]).status.success());
    }
    fs::remove_file(file).unwrap();
}

#[test]
fn synthetic_manifest_can_be_verified_offline() {
    let models = success(&["models", "list"]);
    assert_eq!(models[0]["synthetic"], true);
    let result = success(&["models", "verify", "--manifest", "models/manifest.toml"]);
    assert_eq!(result["verified"][0], models[0]["id"]);
    assert!(
        !run(&["models", "verify", "--manifest", "missing.toml"])
            .status
            .success()
    );
}

#[test]
fn policy_replay_checks_every_tick_and_fails_on_a_changed_decision() {
    let file = temp_path("duplex");
    let path = file.to_str().unwrap();
    let run_result = run(&["duplex", "--trace", path]);
    assert!(run_result.status.success());
    let lines = String::from_utf8(run_result.stdout).unwrap();
    let events: Vec<serde_json::Value> = lines
        .lines()
        .map(|line| serde_json::from_str(line).unwrap())
        .collect();
    let words: Vec<_> = events
        .iter()
        .flat_map(|event| event["word_delivery"].as_array().unwrap())
        .collect();
    assert_eq!(words.len(), 4);
    assert!(words[0]["rendered_end_frame"].is_null());
    assert!(words[1]["rendered_end_frame"].is_null());
    assert_eq!(words[2]["rendered_end_frame"], 120);
    assert_eq!(words[3]["rendered_end_frame"], 240);
    let args = ["replay", "--trace", path, "--policy", "fixed-vad-eou-v1"];
    let report = success(&args);
    assert_eq!(report["steps"], 121);
    assert_eq!(report["decisions"], 6);
    assert_eq!(report["synthetic"], true);
    let trace = fs::read_to_string(&file).unwrap();
    fs::write(&file, trace.replacen("interrupt", "resume", 1)).unwrap();
    assert!(!run(&args).status.success());
    fs::remove_file(file).unwrap();
}
