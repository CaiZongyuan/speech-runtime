//! Independent scoring of pinned observations. No engine or policy runs here.
mod baseline;
pub use baseline::{BaselineReview, RunPin, baseline};
mod input;
mod metrics;
mod score;
mod text;

pub use input::{Basis, Conditions, Kind, Mode, Producer, Split};
pub use metrics::{Change, Distribution, PercentileChange, Rate, Summary};

use input::{Dataset, EVALUATOR, Manifest};
use metrics::{Case, grouped};
use serde::{Deserialize, Serialize, de::DeserializeOwned};
use sha2::{Digest, Sha256};
use std::collections::BTreeMap;
use std::fmt::Write as _;
use std::fs::{self, File};
use std::io::{Read, Write};
use std::path::Path;

type Result<T> = std::result::Result<T, Box<dyn std::error::Error>>;
type Cases = BTreeMap<String, Case>;
const MAX_BYTES: u64 = 64 * 1024 * 1024;
const MAX_LINE: usize = 64 * 1024;
const CASE_SCHEMA: &str = "speech.case.v1";

fn read_file(path: &Path) -> Result<Vec<u8>> {
    let mut bytes = Vec::new();
    File::open(path)?
        .take(MAX_BYTES + 1)
        .read_to_end(&mut bytes)?;
    if bytes.len() as u64 > MAX_BYTES {
        return Err("benchmark artifact exceeds 64 MiB".into());
    }
    Ok(bytes)
}

fn digest(bytes: &[u8]) -> String {
    let mut hex = String::with_capacity(64);
    for byte in Sha256::digest(bytes) {
        write!(hex, "{byte:02x}").unwrap();
    }
    hex
}

#[derive(Deserialize, Serialize)]
#[serde(deny_unknown_fields)]
struct Row<T> {
    schema: String,
    id: String,
    value: T,
}

fn rows<T: DeserializeOwned>(bytes: &[u8], schema: &str) -> Result<BTreeMap<String, T>> {
    let mut result = BTreeMap::new();
    for (i, line) in std::str::from_utf8(bytes)?.lines().enumerate() {
        if line.len() > MAX_LINE {
            return Err(format!("oversized {schema} row {}", i + 1).into());
        }
        let row: Row<T> =
            serde_json::from_str(line).map_err(|e| format!("{schema} row {}: {e}", i + 1))?;
        if row.schema != schema
            || row.id.trim().is_empty()
            || row.id.trim() != row.id
            || result.insert(row.id, row.value).is_some()
        {
            return Err(format!(
                "invalid schema or duplicate/invalid ID at {schema} row {}",
                i + 1
            )
            .into());
        }
    }
    if result.is_empty() {
        return Err(format!("empty {schema} file").into());
    }
    Ok(result)
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct DatasetPin {
    pub basis: Basis,
    pub dataset_sha256: String,
    pub index_sha256: String,
    pub labels_sha256: String,
}

#[derive(Debug, Serialize)]
pub struct Report {
    pub schema: &'static str,
    pub kind: Kind,
    pub split: Split,
    pub dataset: DatasetPin,
    pub producer: Option<Producer>,
    pub observations_sha256: String,
    pub cases_sha256: String,
    pub overall: Summary,
    pub by_language: BTreeMap<String, Summary>,
    pub by_category: BTreeMap<String, Summary>,
}

#[derive(Debug, Serialize)]
pub struct Comparison {
    pub schema: &'static str,
    pub baseline: Report,
    pub candidate: Report,
    pub overall_delta: Change,
}

#[derive(Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
struct Run {
    schema: String,
    manifest: Manifest,
    dataset: DatasetPin,
    cases_sha256: String,
    metrics_sha256: String,
    summary_sha256: String,
}

impl Run {
    fn report(&self, cases: &Cases) -> Report {
        Report {
            schema: EVALUATOR,
            kind: self.manifest.kind,
            split: self.manifest.split,
            dataset: self.dataset.clone(),
            producer: self.manifest.producer.clone(),
            observations_sha256: self.manifest.observations.sha256.clone(),
            cases_sha256: self.cases_sha256.clone(),
            overall: Summary::aggregate(cases.values()),
            by_language: grouped(cases.values(), |case| &case.language),
            by_category: grouped(cases.values(), |case| &case.category),
        }
    }
}

fn summary(report: &Report) -> String {
    let mut output = format!(
        "# {:?} evaluation · {:?} · {:?}\n\n{} cases · {}\n\n",
        report.kind, report.split, report.dataset.basis, report.overall.cases, EVALUATOR
    );
    for (name, r) in &report.overall.ratios {
        let value = r.value.map_or_else(|| "n/a".into(), |v| format!("{v:.6}"));
        output.push_str(&format!(
            "- {name} = {value} ({}/{}, {} missing)\n",
            r.numerator, r.denominator, r.missing
        ));
    }
    output.push_str(
        "\n| Metric | Count | Missing | p50 | p95 | p99 |\n|---|---:|---:|---:|---:|---:|\n",
    );
    let display = |v: Option<u32>| v.map_or_else(|| "n/a".to_owned(), |n| n.to_string());
    for (name, d) in &report.overall.distributions {
        output.push_str(&format!(
            "| {name} | {} | {} | {} | {} | {} |\n",
            d.count,
            d.missing,
            display(d.p50),
            display(d.p95),
            display(d.p99)
        ));
    }
    output
}

fn publish(out: &Path, files: &[(&str, &[u8])]) -> Result<()> {
    if let Some(parent) = out.parent() {
        fs::create_dir_all(parent)?;
    }
    fs::create_dir(out)?;
    let mut created = Vec::new();
    let mut write = || -> Result<()> {
        for (name, data) in files {
            if data.len() as u64 > MAX_BYTES {
                return Err("output exceeds 64 MiB".into());
            }
            let path = out.join(name);
            let mut file = File::create_new(&path)?;
            created.push(path);
            file.write_all(data)?;
            file.sync_all()?;
        }
        Ok(())
    };
    if let Err(error) = write() {
        for path in created {
            let _ = fs::remove_file(path);
        }
        let _ = fs::remove_dir(out);
        return Err(error);
    }
    Ok(())
}

/// Score one selected split. The destination must be new. The last file written,
/// run.json, seals the other artifacts for comparison.
pub fn run(kind: &str, manifest: &Path, out: &Path) -> Result<Report> {
    let manifest = manifest.canonicalize()?;
    let base = manifest.parent().ok_or("missing manifest directory")?;
    let manifest: Manifest = serde_json::from_slice(&read_file(&manifest)?)?;
    let expected = match kind {
        "asr" => Kind::Asr,
        "tts" => Kind::Tts,
        "duplex" => Kind::Duplex,
        _ => return Err("expected asr, tts or duplex".into()),
    };
    if manifest.kind != expected {
        return Err("manifest kind mismatch".into());
    }
    let dataset: Dataset = serde_json::from_slice(&manifest.dataset.read(base)?)?;
    manifest.validate(dataset.basis)?;
    let (pin, inputs) = dataset.select(base, expected, manifest.split)?;
    let labels = rows::<score::Label>(&pin.read(base)?, "speech.label.v1")?;
    let trace = manifest.observations.read(base)?;
    let observations = rows::<score::Recorded>(&trace, "speech.observation.v1")?;
    if !inputs.keys().eq(labels.keys()) || !inputs.keys().eq(observations.keys()) {
        return Err("split, label and observation IDs must match exactly".into());
    }
    let mut cases = Cases::new();
    let mut lines = Vec::new();
    for ((id, label), observation) in labels.into_iter().zip(observations.into_values()) {
        if inputs[&id] != observation.input_sha256 {
            return Err(format!("case {id}: observation input SHA-256 mismatch").into());
        }
        let value =
            score::score(expected, label, observation).map_err(|e| format!("case {id}: {e}"))?;
        let row = Row {
            schema: CASE_SCHEMA.to_owned(),
            id,
            value,
        };
        let start = lines.len();
        serde_json::to_writer(&mut lines, &row)?;
        if lines.len() - start > MAX_LINE || lines.len() as u64 >= MAX_BYTES {
            return Err("oversized case output".into());
        }
        lines.push(b'\n');
        cases.insert(row.id, row.value);
    }
    let mut run = Run {
        schema: "speech.run.v1".into(),
        dataset: DatasetPin {
            basis: dataset.basis,
            dataset_sha256: manifest.dataset.sha256.clone(),
            index_sha256: dataset.index.sha256.clone(),
            labels_sha256: pin.sha256.clone(),
        },
        manifest,
        cases_sha256: digest(&lines),
        metrics_sha256: String::new(),
        summary_sha256: String::new(),
    };
    let report = run.report(&cases);
    let metrics = serde_json::to_vec_pretty(&report)?;
    let markdown = summary(&report);
    run.metrics_sha256 = digest(&metrics);
    run.summary_sha256 = digest(markdown.as_bytes());
    publish(
        out,
        &[
            ("trace.jsonl", &trace),
            ("cases.jsonl", &lines),
            ("metrics.json", &metrics),
            ("summary.md", markdown.as_bytes()),
            ("run.json", &serde_json::to_vec_pretty(&run)?),
        ],
    )?;
    Ok(report)
}

fn verify(path: &Path) -> Result<(Report, Cases)> {
    let dir = if path.is_dir() {
        path
    } else if path.file_name().is_some_and(|s| s == "metrics.json") {
        path.parent().ok_or("missing run directory")?
    } else {
        return Err("expected a run directory or its metrics.json".into());
    };
    let run: Run = serde_json::from_slice(&read_file(&dir.join("run.json"))?)?;
    run.manifest.validate(run.dataset.basis)?;
    if run.schema != "speech.run.v1" || run.dataset.dataset_sha256 != run.manifest.dataset.sha256 {
        return Err("invalid run metadata".into());
    }
    let check = |name: &str, hash: &str| -> Result<Vec<u8>> {
        let bytes = read_file(&dir.join(name))?;
        if digest(&bytes) != hash {
            return Err(format!("modified run artifact {name}").into());
        }
        Ok(bytes)
    };
    check("trace.jsonl", &run.manifest.observations.sha256)?;
    check("summary.md", &run.summary_sha256)?;
    let cases = rows(&check("cases.jsonl", &run.cases_sha256)?, CASE_SCHEMA)?;
    let report = run.report(&cases);
    if check("metrics.json", &run.metrics_sha256)? != serde_json::to_vec_pretty(&report)? {
        return Err("metrics disagree with per-case results or evaluator".into());
    }
    Ok((report, cases))
}

/// Verify two run bundles and compute candidate minus baseline on matching evidence.
pub fn compare(baseline: &Path, candidate: &Path) -> Result<Comparison> {
    let (baseline, a) = verify(baseline)?;
    let (candidate, b) = verify(candidate)?;
    if baseline.kind != candidate.kind
        || baseline.split != candidate.split
        || baseline.dataset != candidate.dataset
        || baseline.producer.as_ref().map(|p| &p.conditions)
            != candidate.producer.as_ref().map(|p| &p.conditions)
    {
        return Err("incompatible task, split, dataset, labels or run conditions".into());
    }
    Ok(Comparison {
        schema: "speech.compare.v1",
        overall_delta: metrics::change(&baseline.overall, &candidate.overall, &a, &b)?,
        baseline,
        candidate,
    })
}
