use crate::input::Kind;
use crate::metrics::Case;
use crate::{Result, text};
use serde::Deserialize;

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
pub(crate) struct Label {
    language: String,
    category: String,
    target: Target,
}

#[derive(Deserialize)]
#[serde(tag = "type", rename_all = "snake_case", deny_unknown_fields)]
enum Target {
    Asr {
        reference: String,
        hotwords: Vec<String>,
        onset_ms: u32,
        end_ms: u32,
        audio_ms: u32,
    },
    Tts {
        request_ms: u32,
    },
    Hold,
    Eot {
        end_ms: u32,
    },
    Interruption {
        onset_ms: u32,
        should_interrupt: bool,
    },
}

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
pub(crate) struct Recorded {
    pub input_sha256: String,
    result: Observation,
}

#[derive(Deserialize)]
#[serde(tag = "type", rename_all = "snake_case", deny_unknown_fields)]
enum Observation {
    Asr {
        history: Vec<Revision>,
        compute_ms: Option<u32>,
    },
    Tts {
        first_pcm_ms: Option<u32>,
        first_audible_ms: Option<u32>,
        audio_ms: Option<u32>,
        compute_ms: Option<u32>,
        render: Option<Render>,
    },
    Endpoint {
        decision: Stamp,
        commit: bool,
        first_audible_ms: Option<u32>,
    },
    Interruption {
        decision: Stamp,
        cancel: bool,
        pause: Option<Stamp>,
        silenced_ms: Option<u32>,
        stopped_ms: Option<u32>,
        resumed_ms: Option<u32>,
        render: Option<Render>,
    },
}

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
struct Stamp {
    source_ms: u32,
    available_ms: u32,
    at_ms: u32,
}

impl Stamp {
    fn validate(&self) -> Result<()> {
        if self.source_ms > self.available_ms || self.available_ms > self.at_ms {
            return Err("decision depends on a future observation".into());
        }
        Ok(())
    }
}

#[derive(Deserialize, PartialEq)]
#[serde(rename_all = "snake_case")]
enum Op {
    Partial,
    Commit,
    Replace,
    Submit,
    Final,
}

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
struct Revision {
    seq: usize,
    when: Stamp,
    op: Op,
    stable: String,
    partial: String,
}

fn transcript<'a>(
    out: &mut Case,
    history: &'a [Revision],
    onset: u32,
    end: u32,
) -> Result<&'a str> {
    let last = history.last().ok_or("empty recognition history")?;
    let mut stable = "";
    let mut submitted = false;
    let mut first = None;
    let mut previous: Option<Vec<char>> = None;
    let mut edits = 0;
    let mut clock = 0;
    let mut available = 0;
    for (i, revision) in history.iter().enumerate() {
        revision.when.validate()?;
        if revision.seq != i + 1
            || revision.when.at_ms < clock
            || revision.when.available_ms < available
            || (revision.op == Op::Final) != (i + 1 == history.len())
        {
            return Err("invalid revision sequence, time or final marker".into());
        }
        clock = revision.when.at_ms;
        available = revision.when.available_ms;
        let next = revision.stable.as_str();
        let valid = match revision.op {
            Op::Partial => next == stable,
            Op::Commit => next.starts_with(stable) && next != stable,
            Op::Replace => true,
            Op::Submit => next == stable && revision.partial.is_empty(),
            Op::Final => next.starts_with(stable) && revision.partial.is_empty(),
        };
        if !valid || (submitted && (revision.op != Op::Final || next != stable)) {
            return Err("illegal stable or submitted transcript mutation".into());
        }
        if !revision.partial.trim().is_empty() {
            first.get_or_insert(clock);
        }
        stable = next;
        submitted = revision.op == Op::Submit;
        let current = text::characters(&format!("{stable}{}", revision.partial))?;
        if let Some(prior) = &previous {
            edits += text::distance(prior, &current);
        }
        previous = Some(current);
    }
    out.latency("first_partial_ms", onset, first)?;
    out.latency("final_ms", end, Some(last.when.at_ms))?;
    out.samples.insert("revision_edits".into(), Some(edits));
    out.samples
        .insert("revisions".into(), Some(history.len() as u32));
    Ok(stable)
}

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
struct Render {
    generation: u64,
    generated_frames: u64,
    history_frames: u64,
    cutoff_ms: Option<u32>,
    receipts: Vec<Receipt>,
}

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
struct Receipt {
    generation: u64,
    at_ms: u32,
    start: u64,
    frames: u64,
}

impl Render {
    // Each row covers one generation. Count only contiguous, accepted output ranges.
    fn validate(&self, start: u32, stop: Option<u32>) -> Result<()> {
        let mut cursor = 0;
        let mut clock = start;
        for r in &self.receipts {
            if r.generation != self.generation
                || r.start != cursor
                || r.frames == 0
                || r.at_ms < clock
                || self.cutoff_ms.is_some_and(|cutoff| r.at_ms >= cutoff)
                || stop.is_some_and(|stopped| r.at_ms >= stopped)
            {
                return Err("stale or discontinuous render receipt".into());
            }
            cursor = cursor
                .checked_add(r.frames)
                .ok_or("render cursor overflow")?;
            clock = r.at_ms;
        }
        if cursor > self.generated_frames || self.history_frames != cursor {
            return Err("delivered history disagrees with actual render receipts".into());
        }
        Ok(())
    }
}

pub(crate) fn score(kind: Kind, label: Label, observation: Recorded) -> Result<Case> {
    let mut out = Case::new(label.language, label.category)?;
    match (kind, label.target, observation.result) {
        (
            Kind::Asr,
            Target::Asr {
                reference,
                hotwords,
                onset_ms,
                end_ms,
                audio_ms,
            },
            Observation::Asr {
                history,
                compute_ms,
            },
        ) => {
            if end_ms < onset_ms || end_ms - onset_ms > audio_ms {
                return Err("invalid ASR speech interval".into());
            }
            let hypothesis = transcript(&mut out, &history, onset_ms, end_ms)?;
            text::recognition(&mut out, &reference, hypothesis, &hotwords)?;
            out.rtf(compute_ms, Some(audio_ms))?;
        }
        (
            Kind::Tts,
            Target::Tts { request_ms },
            Observation::Tts {
                first_pcm_ms,
                first_audible_ms,
                audio_ms,
                compute_ms,
                render,
            },
        ) => {
            if let Some(r) = render {
                r.validate(first_pcm_ms.unwrap_or(request_ms), None)?;
                if r.cutoff_ms.is_some_and(|t| t < request_ms)
                    || first_audible_ms
                        .is_some_and(|t| r.receipts.first().is_none_or(|first| first.at_ms > t))
                {
                    return Err("inconsistent request or audible render timing".into());
                }
            }
            if first_pcm_ms
                .zip(first_audible_ms)
                .is_some_and(|(pcm, audible)| audible < pcm)
            {
                return Err("audio heard before generation".into());
            }
            out.latency("ttfa_generated_ms", request_ms, first_pcm_ms)?;
            out.latency("ttfa_audible_ms", request_ms, first_audible_ms)?;
            out.rtf(compute_ms, audio_ms)?;
        }
        (
            Kind::Duplex,
            target @ (Target::Hold | Target::Eot { .. }),
            Observation::Endpoint {
                decision,
                commit,
                first_audible_ms,
            },
        ) => {
            decision.validate()?;
            if first_audible_ms.is_some_and(|t| !commit || t < decision.at_ms) {
                return Err("audible reply without a preceding commit".into());
            }
            if let Target::Eot { end_ms } = target {
                let early = commit && decision.at_ms < end_ms;
                let valid = commit && !early;
                out.rate("early_commit_rate", early.into(), 1);
                out.rate("missed_eot_rate", (!commit).into(), 1);
                out.latency("eot_decision_ms", end_ms, valid.then_some(decision.at_ms))?;
                out.latency("eot_audible_ms", end_ms, first_audible_ms.filter(|_| valid))?;
            } else {
                out.rate("false_cutoff_rate", commit.into(), 1);
            }
        }
        (
            Kind::Duplex,
            Target::Interruption {
                onset_ms,
                should_interrupt,
            },
            Observation::Interruption {
                decision,
                cancel,
                pause,
                silenced_ms,
                stopped_ms,
                resumed_ms,
                render,
            },
        ) => {
            decision.validate()?;
            if let Some(p) = &pause {
                p.validate()?;
                if p.at_ms < onset_ms
                    || p.at_ms > decision.at_ms
                    || silenced_ms.is_some_and(|t| t < p.at_ms)
                {
                    return Err("invalid pause timing".into());
                }
            }
            if decision.at_ms < onset_ms
                || (silenced_ms.is_some() && pause.is_none())
                || stopped_ms.is_some_and(|t| {
                    !cancel || t < decision.at_ms || silenced_ms.is_some_and(|s| s > t)
                })
                || resumed_ms.is_some_and(|t| {
                    cancel
                        || pause.is_none()
                        || t < decision.at_ms
                        || silenced_ms.is_some_and(|s| s > t)
                })
            {
                return Err("inconsistent interruption outcome".into());
            }
            if let Some(r) = render {
                if r.cutoff_ms.is_some_and(|t| !cancel || t < decision.at_ms) {
                    return Err("cutoff without a preceding cancellation".into());
                }
                r.validate(0, stopped_ms)?;
                if let Some(start) = silenced_ms
                    && r.receipts.iter().any(|receipt| {
                        receipt.at_ms >= start && resumed_ms.is_none_or(|end| receipt.at_ms < end)
                    })
                {
                    return Err("speech submitted while paused".into());
                }
            }
            let hit = u32::from(cancel && should_interrupt);
            out.rate("interrupt_precision", hit, cancel.into());
            out.rate("interrupt_recall", hit, should_interrupt.into());
            if should_interrupt {
                out.latency("onset_pause_ms", onset_ms, silenced_ms)?;
                out.latency(
                    "onset_cancel_ms",
                    onset_ms,
                    cancel.then_some(decision.at_ms),
                )?;
                out.latency("onset_stop_ms", onset_ms, stopped_ms)?;
            } else {
                out.rate("false_interrupt_rate", cancel.into(), 1);
                out.rate("false_pause_rate", pause.is_some().into(), 1);
                if pause.is_some() {
                    let resume = silenced_ms.zip(resumed_ms).map(|(s, r)| r - s);
                    out.samples.insert("false_pause_resume_ms".into(), resume);
                }
            }
        }
        _ => return Err("kind, target and observation do not match".into()),
    }
    Ok(out)
}
