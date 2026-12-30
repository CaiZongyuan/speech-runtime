use crate::{
    asr::{AsrEventKind, Word},
    turn::{Action, BLOCK_MS, Evidence, Thresholds},
};

#[cfg(test)]
mod tests;

// Recognition spans the entire recording. A late freeze of the previous
// sentence must not become text evidence for the next interruption.
#[derive(Default)]
pub(super) struct Utterance {
    start_ms: Option<u64>,
    last_voice_ms: u64,
    started_during_reply: bool,
    text: String,
    stable: usize,
    eou: bool,
}

impl Utterance {
    pub fn voice(&mut self, at_ms: u64, replying: bool) {
        if self.start_ms.is_none() {
            self.start_ms = Some(at_ms);
            self.started_during_reply = replying;
        }
        self.last_voice_ms = at_ms + BLOCK_MS;
        self.eou = false;
    }

    pub fn update(&mut self, event: AsrEventKind) {
        let Some(start_ms) = self.start_ms else {
            return;
        };
        match event {
            AsrEventKind::Partial { open, tail } => {
                self.text.truncate(self.stable);
                self.append(open.into_iter().chain(tail), start_ms);
            }
            AsrEventKind::Commit { words } => {
                self.text.truncate(self.stable);
                self.append(words.into_iter(), start_ms);
                self.stable = self.text.len();
            }
            AsrEventKind::Eou { at, p } => {
                if (at * 1000.).round() as u64 >= self.last_voice_ms {
                    self.eou = p > 0.5;
                }
            }
            // The live session stops by cancellation. Neither final paragraph
            // replacements nor terminal notifications submit another turn.
            AsrEventKind::Replace { .. } | AsrEventKind::Final | AsrEventKind::Cancelled => (),
        }
    }

    fn append(&mut self, words: impl Iterator<Item = Word>, start_ms: u64) {
        for word in words {
            if (word.end * 1000.).round() as u64 <= start_ms || word.text.is_empty() {
                continue;
            }
            if !word.join
                && !self.text.is_empty()
                && !self.text.ends_with(char::is_whitespace)
                && !word.text.starts_with(char::is_whitespace)
            {
                self.text.push(' ');
            }
            self.text.push_str(&word.text);
        }
    }

    pub fn observation(&self) -> (Evidence, bool, &str) {
        let text = self.text.trim();
        if text.is_empty() {
            return (Evidence::Withdrawn, false, text);
        }
        let word = text.trim_matches(|c: char| !c.is_alphanumeric());
        // Acknowledgements can arrive after the reply they overlapped has drained.
        let backchannel = self.started_during_reply
            && word.len() <= 12
            && matches!(
                word.to_ascii_lowercase().as_str(),
                "嗯" | "嗯嗯"
                    | "哦"
                    | "啊"
                    | "好"
                    | "对"
                    | "對"
                    | "mm"
                    | "mhm"
                    | "uh-huh"
                    | "yeah"
                    | "ok"
            );
        let evidence = if backchannel {
            Evidence::Backchannel
        } else {
            Evidence::Words
        };
        (evidence, self.eou, text)
    }

    pub fn policy_observation(&self, at_ms: u64) -> (Evidence, bool, &str) {
        let (evidence, eou, text) = self.observation();
        // The policy latches EOU even if a provisional word is later withdrawn.
        // Keep it local until it can actually decide, leaving the rest of the
        // silence window open for a correction or a continuation.
        let ready =
            evidence == Evidence::Words && self.quiet_for(at_ms, Thresholds::default().endpoint_ms);
        (evidence, eou && ready, text)
    }

    fn quiet_for(&self, at_ms: u64, duration_ms: u32) -> bool {
        at_ms + BLOCK_MS >= self.last_voice_ms + u64::from(duration_ms)
    }

    pub fn advance(&mut self, action: Action, at_ms: u64, replying: bool) {
        let thresholds = Thresholds::default();
        let limit = if self.started_during_reply && replying {
            thresholds.resume_ms
        } else {
            thresholds.silence_ms
        };
        // The policy also retires wordless noise with a Wait action.
        if matches!(
            action,
            Action::Respond { .. } | Action::Resume | Action::Backchannel
        ) || self.quiet_for(at_ms, limit)
        {
            *self = Self::default();
        }
    }
}
