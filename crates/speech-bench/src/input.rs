use crate::{Result, digest, read_file, rows};
use serde::{Deserialize, Serialize};
use std::collections::{BTreeMap, BTreeSet};
use std::path::{Component, Path};

pub(crate) const EVALUATOR: &str = "speech.metrics.v1";

#[derive(Clone, Copy, Debug, Eq, PartialEq, Ord, PartialOrd, Serialize, Deserialize)]
#[serde(rename_all = "lowercase")]
pub enum Kind {
    Asr,
    Tts,
    Duplex,
}

#[derive(Clone, Copy, Debug, Eq, PartialEq, Ord, PartialOrd, Serialize, Deserialize)]
#[serde(rename_all = "lowercase")]
pub enum Split {
    Train,
    Dev,
    Holdout,
}

#[derive(Debug, Clone, Copy, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "lowercase")]
pub enum Basis {
    Synthetic,
    Consented,
    Licensed,
}

#[derive(Debug, Deserialize, Serialize)]
#[serde(deny_unknown_fields)]
pub(crate) struct FilePin {
    path: String,
    pub sha256: String,
}

impl FilePin {
    pub fn read(&self, base: &Path) -> Result<Vec<u8>> {
        let path = Path::new(&self.path);
        if path
            .components()
            .any(|c| !matches!(c, Component::Normal(_)))
        {
            return Err("expected a relative file within the manifest directory".into());
        }
        let file = base.join(path).canonicalize()?;
        if !file.starts_with(base.canonicalize()?) {
            return Err("input resolves outside the manifest directory".into());
        }
        let bytes = read_file(&file)?;
        if digest(&bytes) != self.sha256 {
            return Err(format!("SHA-256 mismatch for {}", self.path).into());
        }
        Ok(bytes)
    }
}

#[derive(Debug, Deserialize, Serialize)]
#[serde(deny_unknown_fields)]
pub(crate) struct Manifest {
    schema: String,
    evaluator: String,
    pub kind: Kind,
    pub split: Split,
    pub dataset: FilePin,
    pub observations: FilePin,
    pub producer: Option<Producer>,
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct Producer {
    pub commit: String,
    pub conditions: Conditions,
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct Conditions {
    pub cargo_lock_sha256: String,
    pub engine_revision: String,
    pub model_manifest_sha256: String,
    pub config_sha256: String,
    pub cargo_vv: String,
    pub rustc_vv: String,
    pub cpu: String,
    pub os: String,
    pub simd: String,
    pub backend: String,
    pub sample_rate_hz: u32,
    pub threads: u32,
    pub seed: u64,
    pub warm: bool,
    pub mode: Mode,
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "lowercase")]
pub enum Mode {
    Offline,
    Realtime,
    Replay,
}

fn hex(value: &str, length: usize) -> bool {
    value.len() == length
        && value
            .bytes()
            .all(|b| b.is_ascii_hexdigit() && !b.is_ascii_uppercase())
}

fn nonempty(fields: &[&str]) -> bool {
    fields
        .iter()
        .all(|field| !field.trim().is_empty() && *field == field.trim())
}

impl Manifest {
    pub fn validate(&self, basis: Basis) -> Result<()> {
        if self.schema != "speech.bench.v1"
            || self.evaluator != EVALUATOR
            || self.split == Split::Train
        {
            return Err("unsupported benchmark schema, evaluator or split".into());
        }
        if basis == Basis::Synthetic && self.producer.is_none() {
            return Ok(());
        }
        let producer = self
            .producer
            .as_ref()
            .ok_or("missing observation producer")?;
        let c = &producer.conditions;
        if !hex(&producer.commit, 40)
            || !hex(&c.cargo_lock_sha256, 64)
            || !hex(&c.config_sha256, 64)
            || !hex(&c.model_manifest_sha256, 64)
            || !nonempty(&[&c.cpu, &c.os, &c.backend, &c.simd, &c.engine_revision])
            || c.cargo_vv.trim().is_empty()
            || c.rustc_vv.trim().is_empty()
            || c.sample_rate_hz == 0
            || c.threads == 0
        {
            return Err("invalid revision, SHA-256 or run conditions".into());
        }
        Ok(())
    }
}

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
pub(crate) struct Dataset {
    schema: String,
    source: String,
    revision: String,
    license: String,
    pub basis: Basis,
    retention: String,
    retain_observations: bool,
    pub index: FilePin,
    partitions: Vec<Partition>,
}

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
struct Partition {
    kind: Kind,
    split: Split,
    labels: FilePin,
}

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
struct Membership {
    kind: Kind,
    split: Split,
    speaker: String,
    session: String,
    source: String,
    input_sha256: String,
}

impl Dataset {
    // Inspect membership for every split, but open only the selected partition's labels.
    pub fn select(
        &self,
        base: &Path,
        kind: Kind,
        split: Split,
    ) -> Result<(&FilePin, BTreeMap<String, String>)> {
        if self.schema != "speech.dataset.v1"
            || !nonempty(&[&self.source, &self.revision, &self.license, &self.retention])
            || !self.retain_observations
        {
            return Err("missing dataset provenance or permission to retain observations".into());
        }
        let mut partitions = BTreeMap::new();
        let mut hashes = BTreeSet::new();
        for p in &self.partitions {
            if p.split == Split::Train
                || !hex(&p.labels.sha256, 64)
                || !hashes.insert(&p.labels.sha256)
                || partitions.insert((p.kind, p.split), &p.labels).is_some()
            {
                return Err("invalid or duplicate label partition".into());
            }
        }
        let selected = (kind, split);
        let labels = partitions.get(&selected).ok_or("unknown partition")?;
        let mut groups = BTreeMap::new();
        let mut indexed = BTreeSet::new();
        let mut inputs = BTreeMap::new();
        for (id, m) in rows::<Membership>(&self.index.read(base)?, "speech.split.v1")? {
            if !hex(&m.input_sha256, 64) || !nonempty(&[&m.speaker, &m.session, &m.source]) {
                return Err("invalid split metadata".into());
            }
            let partition = (m.kind, m.split);
            if m.split != Split::Train {
                indexed.insert(partition);
            }
            if partition == selected {
                inputs.insert(id, m.input_sha256.clone());
            }
            for (axis, key) in [
                ("speaker", m.speaker),
                ("session", m.session),
                ("source", m.source),
                ("input", m.input_sha256),
            ] {
                if let Some(previous) = groups.insert((axis, key), m.split)
                    && previous != m.split
                {
                    return Err(format!("cross-split leakage on {axis}").into());
                }
            }
        }
        if !indexed.iter().eq(partitions.keys()) {
            return Err("split index and label partitions differ".into());
        }
        Ok((labels, inputs))
    }
}
