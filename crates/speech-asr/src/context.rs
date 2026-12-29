use crate::{AsrError, SAMPLE_RATE, SessionConfig};
use serde::Serialize;

const MAX_ENTRIES: usize = 32;
const MAX_BYTES: usize = 4096;
const MAX_SESSION_FRAMES: u64 = 60 * 60 * SAMPLE_RATE as u64;
// Match the largest host dictionary (256 entries with 16 hints each).
const MAX_DICTIONARY_HINTS: usize = 256 * 16;
const MAX_DICTIONARY_BYTES: usize = 256 * 1024;

/// Inputs in descending selection priority. Dictionary hints are session hotwords.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize)]
#[serde(rename_all = "snake_case")]
pub enum ContextSource {
    Hotword,
    Dictionary,
    Approved,
}

/// A selected input to the decoder. Serialization omits the host's text.
#[derive(Serialize)]
pub struct ContextEntry {
    pub source: ContextSource,
    /// Zero-based index in the original list for this source.
    pub source_index: usize,
    #[serde(skip)]
    pub text: String,
}

/// A session's input selection, before any model-specific phrase extraction.
#[derive(Serialize)]
pub struct ContextSelection {
    beam: u32,
    context_score: f32,
    context_until_frame: Option<u64>,
    entries: Vec<ContextEntry>,
    /// Inputs already selected at a higher priority.
    pub duplicates: usize,
    /// Inputs skipped because the count or hotword byte budget was full.
    pub limited: usize,
    /// Approved inputs already expired at session start.
    pub expired: usize,
}

impl SessionConfig {
    /// Select up to 32 entries total, preserving host order within each source.
    /// Explicit hotwords and approved text each accept 32 inputs and 4096 UTF-8 bytes.
    /// Supply only in-scope dictionary hints (up to 4096 hints and 256 KiB) or an
    /// empty slice. The first exact spelling after trimming wins across sources.
    pub fn select_context(
        &self,
        dictionary_hints: &[String],
    ) -> Result<ContextSelection, AsrError> {
        if !(self.context_score > 0.0 && self.context_score <= 8.0) {
            return Err(AsrError::Invalid(
                "context score must be positive and at most 8",
            ));
        }
        if self
            .context_until_frame
            .is_some_and(|at| at > MAX_SESSION_FRAMES)
        {
            return Err(AsrError::Invalid(
                "context expiry exceeds the one-hour session limit",
            ));
        }
        for inputs in [&self.hotwords, &self.context] {
            if inputs.len() > MAX_ENTRIES {
                return Err(AsrError::Invalid(
                    "expected at most 32 entries per context source",
                ));
            }
            validate(inputs, MAX_BYTES)?;
        }
        if dictionary_hints.len() > MAX_DICTIONARY_HINTS {
            return Err(AsrError::Invalid("expected at most 4096 dictionary hints"));
        }
        validate(dictionary_hints, MAX_DICTIONARY_BYTES)?;

        let mut selection = ContextSelection {
            beam: self.beam,
            context_score: self.context_score,
            context_until_frame: self.context_until_frame,
            entries: Vec::new(),
            duplicates: 0,
            limited: 0,
            expired: 0,
        };
        let remaining = selection.add(ContextSource::Hotword, &self.hotwords, MAX_BYTES);
        selection.add(ContextSource::Dictionary, dictionary_hints, remaining);
        if self.context_until_frame == Some(0) {
            selection.expired = self.context.len();
        } else {
            selection.add(ContextSource::Approved, &self.context, MAX_BYTES);
        }
        Ok(selection)
    }
}

fn validate(inputs: &[String], mut remaining: usize) -> Result<(), AsrError> {
    for input in inputs {
        remaining = remaining.checked_sub(input.len()).ok_or(AsrError::Invalid(
            "context inputs exceed the source byte limit",
        ))?;
        if input.trim().is_empty() || input.contains('\0') {
            return Err(AsrError::Invalid("expected nonempty context without NUL"));
        }
    }
    Ok(())
}

impl ContextSelection {
    fn add(&mut self, source: ContextSource, inputs: &[String], mut bytes_left: usize) -> usize {
        for (source_index, input) in inputs.iter().enumerate() {
            let text = input.trim();
            if self.entries.iter().any(|entry| entry.text == text) {
                self.duplicates += 1;
            } else if self.entries.len() == MAX_ENTRIES || text.len() > bytes_left {
                self.limited += 1;
            } else {
                bytes_left -= text.len();
                self.entries.push(ContextEntry {
                    source,
                    source_index,
                    text: text.to_owned(),
                });
            }
        }
        bytes_left
    }

    /// Active input provenance at a session-relative 16 kHz frame offset.
    pub fn entries_at(&self, frame: u64) -> impl Iterator<Item = &ContextEntry> {
        self.entries.iter().filter(move |entry| {
            entry.source != ContextSource::Approved
                || self.context_until_frame.is_none_or(|at| frame < at)
        })
    }

    /// Build both inputs for a single session. The decoder handles in-stream expiry.
    pub fn session_config(&self) -> SessionConfig {
        let mut config = SessionConfig {
            beam: self.beam,
            context_score: self.context_score,
            ..SessionConfig::default()
        };
        for entry in &self.entries {
            match entry.source {
                ContextSource::Hotword | ContextSource::Dictionary => {
                    config.hotwords.push(entry.text.clone());
                }
                ContextSource::Approved => config.context.push(entry.text.clone()),
            }
        }
        // Avoid a redundant graph rebuild and PCM split when no approved text survived.
        if !config.context.is_empty() {
            config.context_until_frame = self.context_until_frame;
        }
        config
    }
}
