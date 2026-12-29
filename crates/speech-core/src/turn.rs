//! Causal turn policy. One observation represents exactly 10 ms of post-AEC input.
use crate::TurnId;

pub const POLICY_VERSION: &str = "fixed-vad-eou-v1";
pub const BLOCK_MS: u64 = 10;

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct Thresholds {
    pub pause_ms: u32,
    pub confirm_ms: u32,
    pub resume_ms: u32,
    pub endpoint_ms: u32,
    pub silence_ms: u32,
}

impl Default for Thresholds {
    fn default() -> Self {
        Self {
            pause_ms: 30,
            confirm_ms: 400,
            resume_ms: 150,
            endpoint_ms: 160,
            silence_ms: 650,
        }
    }
}

/// Text evidence available for this utterance at the current observation time.
#[cfg_attr(
    feature = "serde",
    derive(serde::Serialize, serde::Deserialize),
    serde(rename_all = "snake_case")
)]
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq)]
pub enum Evidence {
    #[default]
    None,
    /// A recognizer explicitly retracted its previous hypothesis.
    Withdrawn,
    Backchannel,
    Words,
}

#[cfg_attr(
    feature = "serde",
    derive(serde::Serialize, serde::Deserialize),
    serde(deny_unknown_fields)
)]
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct Observation {
    pub at_ms: u64,
    pub voiced: bool,
    pub evidence: Evidence,
    pub eou: bool,
    pub replying: bool,
}

#[cfg_attr(
    feature = "serde",
    derive(serde::Serialize, serde::Deserialize),
    serde(tag = "kind", rename_all = "snake_case", deny_unknown_fields)
)]
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Action {
    Wait,
    Pause,
    Resume,
    Backchannel,
    Interrupt,
    Respond { turn: TurnId, endpoint: Endpoint },
}

#[cfg_attr(
    feature = "serde",
    derive(serde::Serialize, serde::Deserialize),
    serde(rename_all = "snake_case")
)]
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Endpoint {
    Recognizer,
    Silence,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum PolicyError {
    InvalidThresholds,
    Discontinuity,
    Exhausted,
}

#[derive(Clone, Default)]
struct Utterance {
    voiced_ms: u32,
    silence_ms: u32,
    paused_ms: u32,
    eou: bool,
    evidence: Evidence,
    overlap: bool,
}

/// The host supplies the clock and the reply state. The policy never reads a
/// future observation, initiates inference or performs side effects.
#[derive(Clone, Default)]
pub struct InteractionPolicy {
    thresholds: Thresholds,
    last_ms: Option<u64>,
    utterance: Utterance,
    turn: u64,
}

impl InteractionPolicy {
    pub fn new(thresholds: Thresholds) -> Result<Self, PolicyError> {
        if thresholds.pause_ms == 0
            || thresholds.confirm_ms <= thresholds.pause_ms
            || thresholds.resume_ms == 0
            || thresholds.endpoint_ms == 0
            || thresholds.silence_ms < thresholds.endpoint_ms
        {
            return Err(PolicyError::InvalidThresholds);
        }
        Ok(Self {
            thresholds,
            ..Self::default()
        })
    }

    /// A route change discards acoustic history but preserves turn identity.
    pub fn reset_input(&mut self) {
        self.last_ms = None;
        self.utterance = Utterance::default();
    }

    pub fn observe(&mut self, frame: Observation) -> Result<Action, PolicyError> {
        if self
            .last_ms
            .is_some_and(|last| last.checked_add(BLOCK_MS) != Some(frame.at_ms))
        {
            return Err(PolicyError::Discontinuity);
        }
        self.last_ms = Some(frame.at_ms);
        let current = &mut self.utterance;
        let step = BLOCK_MS as u32;
        if frame.voiced {
            if current.voiced_ms == 0 {
                current.overlap = frame.replying;
            }
            if current.silence_ms != 0 {
                current.eou = false;
            }
            current.voiced_ms = current.voiced_ms.saturating_add(step);
            current.silence_ms = 0;
        } else if current.voiced_ms != 0 {
            current.silence_ms = current.silence_ms.saturating_add(step);
        } else {
            return Ok(Action::Wait);
        }
        match frame.evidence {
            Evidence::None => (),
            Evidence::Withdrawn => current.evidence = Evidence::None,
            value => current.evidence = value,
        }
        current.eou |= frame.eou;
        if current.overlap {
            if !frame.replying {
                current.overlap = false;
                current.paused_ms = 0;
            } else {
                return Ok(self.handle_overlap());
            }
        }
        let endpoint = if current.eou && current.silence_ms >= self.thresholds.endpoint_ms {
            Endpoint::Recognizer
        } else if current.silence_ms >= self.thresholds.silence_ms {
            Endpoint::Silence
        } else {
            return Ok(Action::Wait);
        };
        let has_words = current.evidence == Evidence::Words;
        self.utterance = Utterance::default();
        if !has_words {
            return Ok(Action::Wait);
        }
        self.turn = self.turn.checked_add(1).ok_or(PolicyError::Exhausted)?;
        Ok(Action::Respond {
            turn: TurnId(self.turn),
            endpoint,
        })
    }

    fn handle_overlap(&mut self) -> Action {
        let t = self.thresholds;
        let u = &mut self.utterance;
        if u.paused_ms == 0 && u.voiced_ms >= t.pause_ms {
            u.paused_ms = BLOCK_MS as u32;
            return Action::Pause;
        }
        let substantive = u.evidence == Evidence::Words && u.voiced_ms >= t.pause_ms;
        let persistent = u.evidence != Evidence::Backchannel && u.voiced_ms >= t.confirm_ms;
        if substantive || persistent {
            u.overlap = false;
            u.paused_ms = 0;
            return Action::Interrupt;
        }
        if u.silence_ms >= t.resume_ms || u.paused_ms >= t.confirm_ms {
            let action = if u.evidence == Evidence::Backchannel {
                Action::Backchannel
            } else if u.paused_ms > 0 {
                Action::Resume
            } else {
                Action::Wait
            };
            self.utterance = Utterance::default();
            return action;
        }
        if u.paused_ms > 0 {
            u.paused_ms = u.paused_ms.saturating_add(BLOCK_MS as u32);
        }
        Action::Wait
    }
}

/// Lightweight energy detector for 16 kHz mono PCM. Use the post-echo signal.
pub fn voiced_16k(block: &[f32; 160], minimum_rms: f32) -> bool {
    let energy = block.iter().map(|sample| sample * sample).sum::<f32>();
    energy.is_finite() && energy > minimum_rms * minimum_rms * block.len() as f32
}
