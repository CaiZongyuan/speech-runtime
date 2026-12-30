//! Incremental text input and synchronous, cancellable synthesis on a worker.
//! The host owns admission, bounded output queues and actual render receipts.
#![deny(unsafe_code)]

mod segment;

#[cfg(feature = "mili")]
mod mili;
#[cfg(feature = "mili")]
pub use mili::{MiliTts, MiliVoice};

#[cfg(all(feature = "neutts", not(target_family = "wasm")))]
#[allow(unsafe_code)]
mod neutts;
#[cfg(all(feature = "neutts", not(target_family = "wasm")))]
pub use neutts::{NEUTTS_REVISION, NEUTTS_VERSION, NeuTts, NeuTtsConfig};
pub use segment::{Boundary, Segment, Segmenter};
use speech_core::{RequestId, SegmentId};
use std::fmt;

/// This interface streams mono f32 at 24 kHz.
pub const SAMPLE_RATE: u32 = 24_000;

/// All segments of one generation share a request ID. Text is a complete segment.
#[derive(Clone, Copy)]
pub struct TtsRequest<'a> {
    pub request: RequestId,
    pub segment: SegmentId,
    pub text: &'a str,
    pub language: &'a str,
    pub seed: u64,
}

/// Generated frames, counted from zero within the segment.
pub struct PcmChunk {
    pub request: RequestId,
    pub segment: SegmentId,
    pub first_frame: u64,
    pub samples: Vec<f32>,
}

/// The engine can finalize this timing before emitting the corresponding PCM.
/// Times are in seconds within the segment and carry no playback confirmation.
pub struct GeneratedWord {
    pub request: RequestId,
    pub segment: SegmentId,
    pub index: u32,
    pub text: String,
    pub start_s: f64,
    pub end_s: f64,
}

pub enum TtsEvent {
    Pcm(PcmChunk),
    Word(GeneratedWord),
}

/// One synchronous call per model at a time. Implementations must poll
/// `cancelled` before work and between events, stop on the first sink error,
/// and return only after all callbacks have exited. `emit` runs on the calling
/// worker and owns its event. A bounded sink must guard the request ID again
/// at final submission to handle cancellation racing with the callback.
pub trait TtsEngine {
    /// Optional frontend inspection. An engine may expose only acoustic inference.
    fn normalise(&mut self, _text: &str, _language: &str) -> Result<String, TtsError> {
        Err(TtsError::InvalidInput(
            "the selected engine does not expose normalized text",
        ))
    }

    fn synthesize(
        &mut self,
        request: TtsRequest<'_>,
        cancelled: &dyn Fn() -> bool,
        emit: &mut dyn FnMut(TtsEvent) -> Result<(), TtsError>,
    ) -> Result<(), TtsError>;
}

impl<T: TtsEngine + ?Sized> TtsEngine for Box<T> {
    fn normalise(&mut self, text: &str, language: &str) -> Result<String, TtsError> {
        (**self).normalise(text, language)
    }

    fn synthesize(
        &mut self,
        request: TtsRequest<'_>,
        cancelled: &dyn Fn() -> bool,
        emit: &mut dyn FnMut(TtsEvent) -> Result<(), TtsError>,
    ) -> Result<(), TtsError> {
        (**self).synthesize(request, cancelled, emit)
    }
}

/// Diagnostics deliberately exclude input text, native error strings, paths,
/// voice transcripts and audio. An error can follow already generated events.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum TtsError {
    InvalidInput(&'static str),
    InputTooLarge,
    ClockRegression,
    Closed,
    Cancelled,
    Backpressure,
    Sink,
    Library,
    AbiMismatch,
    VoiceMismatch,
    UnsupportedLanguage,
    #[cfg(feature = "mili")]
    MiliModel(&'static str),
    #[cfg(feature = "mili")]
    MiliInference,
    Native {
        operation: &'static str,
        status: i32,
    },
    InvalidOutput(&'static str),
    CallbackPanicked,
    Truncated,
}

impl fmt::Display for TtsError {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        let message = match self {
            Self::InvalidInput(reason) => return write!(f, "invalid TTS input ({reason})"),
            Self::InputTooLarge => "text delta exceeds 64 KiB, split it and retry",
            Self::ClockRegression => "segmenter time moved backwards",
            Self::Closed => "segmenter input already finished",
            Self::Cancelled => "synthesis cancelled",
            Self::Backpressure => "TTS output queue full",
            Self::Sink => "TTS output sink failed",
            Self::Library => "cannot load the NeuTTS shared library",
            Self::AbiMismatch => "incompatible NeuTTS version or missing ABI symbol",
            Self::VoiceMismatch => "voice transcript does not match the voice file",
            Self::UnsupportedLanguage => "unsupported TTS language",
            #[cfg(feature = "mili")]
            Self::MiliModel(reason) => return write!(f, "Mili-TTS model error ({reason})"),
            #[cfg(feature = "mili")]
            Self::MiliInference => "Mili-TTS synthesis failed",
            Self::Native { operation, status } => {
                let reason = match status {
                    1 => "invalid argument or text too long",
                    2 => "missing file or frontend data",
                    3 => "invalid model",
                    4 => "invalid voice",
                    6 => "out of memory",
                    _ => "engine failure",
                };
                return write!(f, "NeuTTS {operation} failed ({status}, {reason})");
            }
            Self::InvalidOutput(reason) => return write!(f, "invalid TTS output ({reason})"),
            Self::CallbackPanicked => "TTS callback panicked",
            Self::Truncated => {
                "NeuTTS reached its 30-second limit, split the segment before retrying"
            }
        };
        f.write_str(message)
    }
}

impl std::error::Error for TtsError {}
