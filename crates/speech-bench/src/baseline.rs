//! Collect verified evidence for human review. Only digests and counts leave the run directory.
use super::{Basis, Kind, Report, Result, Split, digest, input::EVALUATOR, verify};
use serde::Serialize;
use std::path::Path;

#[derive(Serialize)]
pub struct BaselineReview {
    pub schema: &'static str,
    pub evaluator: &'static str,
    pub producer_commit: String,
    pub cargo_lock_sha256: String,
    pub runs: Vec<RunPin>,
}

#[derive(Serialize)]
pub struct RunPin {
    pub kind: Kind,
    pub split: Split,
    pub cases: usize,
    pub metrics_sha256: String,
}

/// Check each task against its independently scored holdout. The reviewer still
/// owns the external dataset pins, hardware evidence and final B0 decision.
pub fn baseline(root: &Path) -> Result<BaselineReview> {
    let mut review = BaselineReview {
        schema: "speech.baseline-review.v1",
        evaluator: EVALUATOR,
        producer_commit: String::new(),
        cargo_lock_sha256: String::new(),
        runs: Vec::new(),
    };
    for (kind, name) in [
        (Kind::Asr, "asr"),
        (Kind::Tts, "tts"),
        (Kind::Duplex, "duplex"),
    ] {
        let load = |split: &str| {
            let path = root.join(name).join(split);
            verify(&path).map_err(|err| format!("{name}/{split}: {err}"))
        };
        let (dev, dev_cases) = load("dev")?;
        if dev.dataset.basis == Basis::Synthetic {
            return Err(format!("{name}/dev: synthetic fixtures are ineligible for B0").into());
        }
        let (holdout, holdout_cases) = load("holdout")?;
        if dev_cases.keys().any(|id| holdout_cases.contains_key(id)) {
            return Err(format!("{name}: case ID reused across splits").into());
        }
        review.add_pair(kind, dev, holdout)?;
    }
    Ok(review)
}

impl BaselineReview {
    fn add_pair(&mut self, kind: Kind, dev: Report, holdout: Report) -> Result<()> {
        if dev.kind != kind
            || holdout.kind != kind
            || dev.split != Split::Dev
            || holdout.split != Split::Holdout
        {
            return Err(format!("{kind:?}: wrong task or evaluation split").into());
        }
        if dev.dataset.basis != holdout.dataset.basis
            || dev.dataset.basis == Basis::Synthetic
            || dev.dataset.dataset_sha256 != holdout.dataset.dataset_sha256
            || dev.dataset.index_sha256 != holdout.dataset.index_sha256
            || dev.dataset.labels_sha256 == holdout.dataset.labels_sha256
            || dev.observations_sha256 == holdout.observations_sha256
        {
            return Err(format!("{kind:?}: incompatible dataset or reused evidence").into());
        }
        let producer = dev.producer.as_ref().ok_or("missing runtime metadata")?;
        if dev.producer != holdout.producer {
            return Err(format!("{kind:?}: run conditions differ across splits").into());
        }
        if self.runs.is_empty() {
            self.producer_commit.clone_from(&producer.commit);
            self.cargo_lock_sha256
                .clone_from(&producer.conditions.cargo_lock_sha256);
        }
        if producer.commit != self.producer_commit
            || producer.conditions.cargo_lock_sha256 != self.cargo_lock_sha256
        {
            return Err("mixed runtime revisions across baseline tasks".into());
        }
        for report in [dev, holdout] {
            self.runs.push(RunPin {
                kind,
                split: report.split,
                cases: report.overall.cases,
                metrics_sha256: digest(&serde_json::to_vec_pretty(&report)?),
            });
        }
        Ok(())
    }
}
