//! Synchronous streaming recognition. Run inference on a host worker, off the audio callback.
#![deny(unsafe_code)]

use serde::{Deserialize, Serialize};
use speech_core::{FrameError, RevisionError, SegmentId, SessionId, StreamError};
use speech_models::{ModelCapabilities, ModelError};
use std::str::FromStr;

mod context;
pub use context::{ContextEntry, ContextSelection, ContextSource};

mod session;
pub use session::AsrSession;

#[cfg(feature = "async-events")]
mod events;
#[cfg(feature = "async-events")]
pub use events::{AsrDriver, AsrEvents, DeliveryError};

#[cfg(all(feature = "tinyasr", not(target_family = "wasm")))]
mod tinyasr;
#[cfg(all(feature = "tinyasr", not(target_family = "wasm")))]
pub use tinyasr::TinyAsr;

pub const SAMPLE_RATE: u32 = 16_000;

#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, Serialize)]
pub enum Language {
    #[default]
    #[serde(rename = "zh-Hans")]
    ZhHans,
    #[serde(rename = "zh-Hant")]
    ZhHant,
    #[serde(rename = "en")]
    En,
}

impl Language {
    pub fn as_str(self) -> &'static str {
        match self {
            Self::ZhHans => "zh-Hans",
            Self::ZhHant => "zh-Hant",
            Self::En => "en",
        }
    }
}

impl FromStr for Language {
    type Err = AsrError;

    fn from_str(value: &str) -> Result<Self, Self::Err> {
        match value.to_ascii_lowercase().as_str() {
            "zh-hans" | "zh" => Ok(Self::ZhHans),
            "zh-hant" => Ok(Self::ZhHant),
            "en" => Ok(Self::En),
            _ => Err(AsrError::Invalid(
                "expected one language: zh-Hans, zh-Hant or en",
            )),
        }
    }
}

impl std::fmt::Display for Language {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.write_str(self.as_str())
    }
}

#[derive(Clone)]
pub struct SessionConfig {
    /// Full-context beam width. The initial streaming pass is greedy.
    pub beam: u32,
    /// Explicit host terms, in priority order. Valid for this session.
    pub hotwords: Vec<String>,
    /// Host-approved text, ranked below explicit hotwords.
    pub context: Vec<String>,
    pub context_score: f32,
    /// Exclusive session-relative sample offset at which approved context expires.
    pub context_until_frame: Option<u64>,
}

impl Default for SessionConfig {
    fn default() -> Self {
        Self {
            beam: 4,
            hotwords: Vec::new(),
            context: Vec::new(),
            context_score: 1.3,
            context_until_frame: None,
        }
    }
}

/// Timestamps are seconds from the first input sample. A joined word has no preceding space.
#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
pub struct Word {
    pub text: String,
    pub start: f32,
    pub end: f32,
    #[serde(default)]
    pub join: bool,
}

#[derive(Debug, PartialEq, Serialize, Deserialize)]
#[serde(tag = "type", rename_all = "snake_case")]
pub enum AsrEventKind {
    Partial {
        open: Vec<Word>,
        tail: Vec<Word>,
    },
    Commit {
        words: Vec<Word>,
    },
    Replace {
        words: Vec<Word>,
    },
    /// Pause observation. The probability concerns the end of this sentence.
    Eou {
        at: f32,
        p: f32,
    },
    Final,
    Cancelled,
}

/// A JSONL-ready snapshot. Raw recognition never mutates the host's submitted document.
#[derive(Debug, Serialize)]
pub struct AsrEvent {
    pub schema_version: u32,
    pub session_id: SessionId,
    pub segment_id: SegmentId,
    pub language: Language,
    pub sequence: u64,
    pub revision: u64,
    /// Exclusive end of input supplied to the decoder at this observation.
    pub source_time_ns: u64,
    pub observed_time_ns: u64,
    #[serde(flatten)]
    pub kind: AsrEventKind,
    pub raw_text: String,
    pub stable_text: String,
}

#[derive(Clone, Debug, thiserror::Error)]
pub enum AsrError {
    #[error("invalid ASR input: {0}")]
    Invalid(&'static str),
    #[error("ASR session {0}")]
    State(&'static str),
    #[error("invalid ASR frame: {0:?}")]
    Frame(FrameError),
    #[error("ASR input continuity: {0:?}")]
    Stream(StreamError),
    #[error("ASR transcript rejected: {0:?}")]
    Revision(RevisionError),
    #[error(transparent)]
    Model(#[from] ModelError),
    #[error("ASR engine failure: {0}")]
    Engine(String),
}

/// A host may inject its own model and return an independent decoder for each session.
pub trait AsrEngine {
    fn capabilities(&self) -> ModelCapabilities;
    fn create_session(&self, config: SessionConfig) -> Result<AsrSession, AsrError>;
}

/// Synchronous decoder. Drop releases the session without flushing. Only the wrapper
/// emits Final or Cancelled. A decoder error is terminal for the current stream.
pub trait AsrDecoder {
    fn push(&mut self, samples: &[f32]) -> Result<Vec<AsrEventKind>, AsrError>;
    fn finish(&mut self) -> Result<Vec<AsrEventKind>, AsrError>;
}
