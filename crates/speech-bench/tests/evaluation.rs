use serde_json::{Value, json};
use sha2::{Digest, Sha256};
use speech_bench::{Report, Split, compare, run};
use std::fmt::Write;
use std::fs;
use std::path::{Path, PathBuf};
use tempfile::{TempDir, tempdir};

fn fixtures() -> PathBuf {
    Path::new(env!("CARGO_MANIFEST_DIR")).join("../../benchmarks/evaluation")
}

fn evaluate(name: &str, destination: &Path) -> Report {
    let kind = name.split('-').next().unwrap();
    run(kind, &fixtures().join(format!("{name}.json")), destination).unwrap()
}

#[test]
fn baseline_preflight_rejects_incomplete_and_synthetic_bundles() {
    let tmp = tempdir().unwrap();
    assert!(
        speech_bench::baseline(tmp.path())
            .err()
            .unwrap()
            .to_string()
            .contains("asr/dev")
    );
    evaluate("asr", &tmp.path().join("asr/dev"));
    assert!(
        speech_bench::baseline(tmp.path())
            .err()
            .unwrap()
            .to_string()
            .contains("synthetic")
    );
}

#[test]
fn asr_counts_edits_and_term_presence_before_aggregating() {
    let temp = tempdir().unwrap();
    let result = evaluate("asr", &temp.path().join("out"));
    assert_eq!(result.overall.cases, 3);
    let rates = &result.overall.ratios;
    for (name, numerator, denominator) in [
        ("cer", 3, 19),
        ("wer", 2, 7), // 写 / Rust / API, Rusty / tool, 你 / 好
        ("hotword_precision", 2, 3),
        ("hotword_recall", 2, 4),
        ("hotword_specificity", 3, 4),
        ("hotword_false_insertion_rate", 1, 4),
        ("rtf", 75, 500),
    ] {
        let rate = &rates[name];
        assert_eq!(
            (rate.numerator, rate.denominator),
            (numerator, denominator),
            "{name}"
        );
        assert_eq!(rate.value, Some(numerator as f64 / denominator as f64));
    }
    assert_eq!(rates["rtf"].missing, 1);
    assert_eq!(
        result.by_language["en"].ratios["hotword_specificity"].value,
        Some(1.0)
    );
    assert_eq!(
        result.by_language["zh"].ratios["hotword_precision"].value,
        None
    );
    assert_eq!(
        result.by_category["technical"].ratios["cer"].value,
        Some(2.0 / 17.0)
    );
    assert_eq!(
        result.by_language["zh"].distributions["revision_edits"].p50,
        Some(1)
    );
    assert_eq!(result.overall.distributions["final_ms"].p50, Some(20));
    let first = &result.overall.distributions["first_partial_ms"];
    assert_eq!(
        (first.count, first.missing, first.p50, first.p95, first.p99),
        (2, 1, Some(50), Some(90), Some(90))
    );
}

#[test]
fn tts_separates_generation_and_audibility_and_weights_rtf_by_duration() {
    let temp = tempdir().unwrap();
    let result = evaluate("tts", &temp.path().join("out"));
    let dist = &result.overall.distributions;
    assert_eq!(dist["ttfa_generated_ms"].p50, Some(20));
    let audible = &dist["ttfa_audible_ms"];
    assert_eq!(
        (audible.p50, audible.p95, audible.count, audible.missing),
        (Some(0), Some(150), 2, 1)
    );
    let unknown = &result.by_category["number"].distributions["ttfa_audible_ms"];
    assert_eq!(
        (
            unknown.p50,
            unknown.p95,
            unknown.p99,
            unknown.count,
            unknown.missing
        ),
        (None, None, None, 0, 1)
    );
    let rtf = &result.overall.ratios["rtf"];
    assert_eq!((rtf.value, rtf.count, rtf.missing), (Some(0.25), 2, 1));
}

#[test]
fn endpoint_hold_and_interruption_have_distinct_populations() {
    let temp = tempdir().unwrap();
    let result = evaluate("duplex", &temp.path().join("out"));
    let rates = &result.overall.ratios;
    assert_eq!(rates["false_cutoff_rate"].value, Some(0.5));
    assert_eq!(rates["early_commit_rate"].value, Some(1.0 / 3.0));
    assert_eq!(rates["missed_eot_rate"].value, Some(1.0 / 3.0));
    for name in [
        "interrupt_precision",
        "interrupt_recall",
        "false_interrupt_rate",
        "false_pause_rate",
    ] {
        assert_eq!(rates[name].value, Some(0.5), "{name}");
    }
    let d = &result.overall.distributions;
    for (name, value, missing) in [
        ("eot_decision_ms", 40, 2),
        ("eot_audible_ms", 90, 2),
        ("onset_pause_ms", 115, 1),
        ("onset_cancel_ms", 135, 1),
        ("onset_stop_ms", 185, 1),
        ("false_pause_resume_ms", 89, 0),
    ] {
        assert_eq!(
            (d[name].p50, d[name].missing),
            (Some(value), missing),
            "{name}"
        );
    }
    assert!(
        !result.by_category["eot"]
            .ratios
            .contains_key("interrupt_recall")
    );
}

#[test]
fn compare_rechecks_bundles_and_requires_matching_coverage_for_delta() {
    let temp = tempdir().unwrap();
    let a = temp.path().join("a");
    let b = temp.path().join("b");
    evaluate("asr", &a);
    evaluate("asr-candidate", &b);
    let change = compare(&a.join("metrics.json"), &b).unwrap().overall_delta;
    assert!(change.ratios["cer"].unwrap() < 0.0);
    assert!(change.ratios["rtf"].unwrap() > 0.0);
    assert_eq!(change.distributions["final_ms"].as_ref().unwrap().p50, 0);
    assert_eq!(change.distributions["revisions"].as_ref().unwrap().p95, -3);
    // Each run has two partial observations, on different clips.
    assert!(change.distributions["first_partial_ms"].is_none());
    for name in [
        "cases.jsonl",
        "trace.jsonl",
        "metrics.json",
        "summary.md",
        "run.json",
    ] {
        let path = b.join(name);
        let bytes = fs::read(&path).unwrap();
        fs::write(&path, "{}").unwrap();
        assert!(compare(&a, &b).is_err(), "{name}");
        fs::write(&path, bytes).unwrap();
    }
    let other = temp.path().join("other");
    evaluate("tts", &other);
    assert!(compare(&a, &other).is_err());
}

#[test]
fn repeatable_artifacts_and_create_only_publication() {
    let temp = tempdir().unwrap();
    let a = temp.path().join("runs/a");
    let b = temp.path().join("b");
    evaluate("asr", &a);
    evaluate("asr", &b);
    assert!(run("asr", &fixtures().join("asr.json"), &a).is_err());
    for file in [
        "cases.jsonl",
        "trace.jsonl",
        "metrics.json",
        "summary.md",
        "run.json",
    ] {
        assert_eq!(
            fs::read(a.join(file)).unwrap(),
            fs::read(b.join(file)).unwrap()
        );
    }
    assert_eq!(
        compare(&a, &b).unwrap().overall_delta.ratios["cer"],
        Some(0.0)
    );
}

// Mutations use disposable copies. Re-pin only the changed bytes to exercise the
// structural checks behind the file digests, independently of the evaluator.
struct Copy(TempDir);

impl Copy {
    fn new() -> Self {
        let copy = Self(tempdir().unwrap());
        for entry in fs::read_dir(fixtures()).unwrap() {
            let entry = entry.unwrap();
            fs::copy(entry.path(), copy.0.path().join(entry.file_name())).unwrap();
        }
        copy
    }

    fn path(&self, file: &str) -> PathBuf {
        self.0.path().join(file)
    }

    fn rows(&self, file: &str) -> Vec<Value> {
        fs::read_to_string(self.path(file))
            .unwrap()
            .lines()
            .map(|s| serde_json::from_str(s).unwrap())
            .collect()
    }

    fn write_rows(&self, file: &str, rows: &[Value]) {
        let text = rows
            .iter()
            .map(Value::to_string)
            .collect::<Vec<_>>()
            .join("\n");
        fs::write(self.path(file), text).unwrap();
    }

    fn edit(&self, file: &str, change: impl FnOnce(&mut Value)) {
        let mut obj = serde_json::from_slice(&fs::read(self.path(file)).unwrap()).unwrap();
        change(&mut obj);
        fs::write(self.path(file), obj.to_string()).unwrap();
    }

    fn hash(&self, file: &str) -> Value {
        let mut hex = String::new();
        for byte in Sha256::digest(fs::read(self.path(file)).unwrap()) {
            write!(&mut hex, "{byte:02x}").unwrap();
        }
        json!(hex)
    }

    fn repin(&self, kind: &str) {
        self.edit(&format!("{kind}.json"), |m| {
            m["dataset"]["sha256"] = self.hash("dataset.json");
            m["observations"]["sha256"] = self.hash(&format!("{kind}.observations.jsonl"));
        });
    }

    fn rejected(&self, kind: &str, expected: &str) {
        let out = self.path("out");
        let error = run(kind, &self.path(&format!("{kind}.json")), &out)
            .unwrap_err()
            .to_string();
        assert!(error.contains(expected), "{error}");
        assert!(!out.exists());
    }
}

#[test]
fn all_input_digests_and_versions_are_checked() {
    for file in [
        "dataset.json",
        "index.jsonl",
        "asr.labels.jsonl",
        "asr.observations.jsonl",
    ] {
        let copy = Copy::new();
        fs::write(copy.path(file), "{}").unwrap();
        copy.rejected("asr", "SHA-256");
    }
    for field in ["schema", "evaluator", "split"] {
        let copy = Copy::new();
        copy.edit("asr.json", |v| {
            v[field] = json!(if field == "split" { "train" } else { "v2" })
        });
        copy.rejected("asr", "unsupported");
    }
    let copy = Copy::new();
    copy.edit("asr.json", |v| v["kind"] = json!("tts"));
    copy.rejected("asr", "kind mismatch");
}

#[test]
fn dev_does_not_need_holdout_labels_and_cannot_use_holdout_results() {
    let copy = Copy::new();
    // Test only the copy's digest mismatch. No holdout labels should be opened.
    fs::write(copy.path("asr.holdout.labels.jsonl"), "unavailable").unwrap();
    let result = run("asr", &copy.path("asr.json"), &copy.path("dev")).unwrap();
    assert_eq!(result.split, Split::Dev);
    let copy = Copy::new();
    copy.edit("asr.json", |m| m["split"] = json!("holdout"));
    copy.rejected("asr", "IDs must match");
    let mut rows = copy.rows("asr.observations.jsonl");
    rows.truncate(1);
    rows[0]["id"] = json!("held-en");
    copy.write_rows("asr.observations.jsonl", &rows);
    copy.repin("asr");
    copy.rejected("asr", "observation input SHA-256 mismatch");
    let index = copy.rows("index.jsonl");
    let held = index.iter().find(|r| r["id"] == "held-en").unwrap();
    rows[0]["value"]["input_sha256"] = held["value"]["input_sha256"].clone();
    copy.write_rows("asr.observations.jsonl", &rows);
    copy.repin("asr");
    let holdout = copy.path("holdout");
    let result = run("asr", &copy.path("asr.json"), &holdout).unwrap();
    assert_eq!(result.split, Split::Holdout);
    let dev = copy.path("dev");
    evaluate("asr", &dev);
    assert!(compare(&dev, &holdout).is_err());
}

#[test]
fn detects_leakage_even_after_repinning_the_index() {
    for key in ["speaker", "session", "source", "input_sha256"] {
        let copy = Copy::new();
        let mut rows = copy.rows("index.jsonl");
        let value = rows[0]["value"][key].clone();
        let held = rows.iter_mut().find(|row| row["id"] == "held-en").unwrap();
        held["value"][key] = value;
        copy.write_rows("index.jsonl", &rows);
        copy.edit("dataset.json", |v| {
            v["index"]["sha256"] = copy.hash("index.jsonl")
        });
        copy.repin("asr");
        copy.rejected("asr", "cross-split leakage");
    }
}

fn invalid(kind: &str, expected: &str, mutate: impl FnOnce(&mut Vec<Value>)) {
    let copy = Copy::new();
    let file = format!("{kind}.observations.jsonl");
    let mut rows = copy.rows(&file);
    mutate(&mut rows);
    copy.write_rows(&file, &rows);
    copy.repin(kind);
    copy.rejected(kind, expected);
}

#[test]
fn rejects_duplicate_missing_foreign_or_unknown_observations() {
    invalid("asr", "duplicate", |v| v.push(v[0].clone()));
    invalid("asr", "IDs must match", |v| v.truncate(2));
    invalid("asr", "IDs must match", |v| v[0]["id"] = json!("held-en"));
    invalid("asr", "unknown field", |v| {
        v[0]["value"]["result"]["reference"] = json!("leaked")
    });
    invalid("asr", "schema", |v| v[0]["schema"] = json!("v2"));
}

#[test]
fn detects_future_inputs_and_mutation_of_stable_or_submitted_text() {
    invalid("asr", "future", |v| {
        v[0]["value"]["result"]["history"][0]["when"]["available_ms"] = json!(71)
    });
    invalid("duplex", "future", |v| {
        v[0]["value"]["result"]["decision"]["source_ms"] = json!(501)
    });
    invalid("asr", "sequence", |v| {
        v[0]["value"]["result"]["history"][1]["seq"] = json!(3)
    });
    invalid("asr", "mutation", |v| {
        v[0]["value"]["result"]["history"][2]["stable"] = json!("rewritten")
    });
    invalid("asr", "mutation", |v| {
        v[0]["value"]["result"]["history"][4]["stable"] = json!("写 Rust GPU more")
    });
}

#[test]
fn rejects_invalid_audio_timelines_stale_output_and_unrendered_history() {
    invalid("tts", "before generation", |v| {
        v[2]["value"]["result"]["first_audible_ms"] = json!(150)
    });
    invalid("tts", "must be positive", |v| {
        v[0]["value"]["result"]["audio_ms"] = json!(0)
    });
    invalid("tts", "stale", |v| {
        v[1]["value"]["result"]["render"]["receipts"][0]["generation"] = json!(2)
    });
    invalid("tts", "stale", |v| {
        v[1]["value"]["result"]["render"]["receipts"][0]["at_ms"] = json!(180)
    });
    invalid("tts", "history", |v| {
        v[1]["value"]["result"]["render"]["history_frames"] = json!(480)
    });
    invalid("duplex", "inconsistent", |v| {
        v[5]["value"]["result"]["stopped_ms"] = json!(225)
    });
    invalid("duplex", "paused", |v| {
        v[5]["value"]["result"]["render"]["receipts"][0]["at_ms"] = json!(220)
    });
}

#[test]
fn requires_explicit_retention_and_real_run_metadata() {
    let copy = Copy::new();
    copy.edit("dataset.json", |v| v["retain_observations"] = json!(false));
    copy.repin("asr");
    copy.rejected("asr", "permission");
    copy.edit("dataset.json", |v| {
        v["retain_observations"] = json!(true);
        v["basis"] = json!("consented");
    });
    copy.repin("asr");
    copy.rejected("asr", "missing observation producer");
}

#[test]
fn compare_rejects_repinned_references_with_the_same_case_ids() {
    let copy = Copy::new();
    let baseline = copy.path("original");
    let other = copy.path("other");
    evaluate("asr", &baseline);
    let mut labels = copy.rows("asr.labels.jsonl");
    labels[0]["value"]["target"]["reference"] = json!("");
    copy.write_rows("asr.labels.jsonl", &labels);
    copy.edit("dataset.json", |d| {
        let partition = d["partitions"]
            .as_array_mut()
            .unwrap()
            .iter_mut()
            .find(|p| p["labels"]["path"] == "asr.labels.jsonl")
            .unwrap();
        partition["labels"]["sha256"] = copy.hash("asr.labels.jsonl");
    });
    copy.repin("asr");
    let report = run("asr", &copy.path("asr.json"), &other).unwrap();
    // A silence reference has undefined CER locally. Its insertions still count.
    assert_eq!(report.by_language["zh-en"].ratios["cer"].value, None);
    assert_eq!(report.overall.ratios["cer"].numerator, 9);
    assert!(compare(&baseline, &other).is_err());
}

#[test]
fn compare_allows_a_different_commit_but_rejects_changed_conditions() {
    let copy = Copy::new();
    let manifest = copy.path("tts.json");
    copy.edit("tts.json", |m| {
        m["producer"] = json!({
            "commit": "a".repeat(40),
            "conditions": {
                "cargo_lock_sha256": "a".repeat(64), "engine_revision": "fixture",
                "model_manifest_sha256": "b".repeat(64), "config_sha256": "c".repeat(64),
                "cargo_vv": "test", "rustc_vv": "test", "cpu": "test", "os": "test",
                "simd": "test", "backend": "test", "sample_rate_hz": 24000,
                "threads": 1, "seed": 0, "warm": false, "mode": "replay"
            }
        });
    });
    let a = copy.path("a");
    let b = copy.path("b");
    let c = copy.path("c");
    run("tts", &manifest, &a).unwrap();
    copy.edit("tts.json", |m| {
        m["producer"]["commit"] = json!("d".repeat(40))
    });
    run("tts", &manifest, &b).unwrap();
    compare(&a, &b).unwrap();
    copy.edit("tts.json", |m| {
        m["producer"]["conditions"]["threads"] = json!(2)
    });
    run("tts", &manifest, &c).unwrap();
    assert!(compare(&a, &c).is_err());
}

#[test]
fn no_false_pauses_means_no_resume_sample_or_delta() {
    let copy = Copy::new();
    let mut rows = copy.rows("duplex.observations.jsonl");
    let result = &mut rows.iter_mut().find(|row| row["id"] == "resume").unwrap()["value"]["result"];
    for key in ["pause", "silenced_ms", "resumed_ms"] {
        result[key] = Value::Null;
    }
    copy.write_rows("duplex.observations.jsonl", &rows);
    copy.repin("duplex");
    let baseline = copy.path("baseline");
    let other = copy.path("other");
    evaluate("duplex", &baseline);
    let report = run("duplex", &copy.path("duplex.json"), &other).unwrap();
    assert!(
        !report
            .overall
            .distributions
            .contains_key("false_pause_resume_ms")
    );
    for comparison in [compare(&baseline, &other), compare(&other, &baseline)] {
        assert!(comparison.unwrap().overall_delta.distributions["false_pause_resume_ms"].is_none());
    }
}
