//! Text-only streaming responders. Invoke on a worker after a committed turn.
use crate::Ticket;

#[derive(Debug, PartialEq, Eq)]
pub enum ResponseError {
    Cancelled,
    Backpressure,
    Transport(String),
    InvalidStream,
}

impl std::fmt::Display for ResponseError {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        match self {
            Self::Cancelled => f.write_str("response cancelled"),
            Self::Backpressure => f.write_str("responder output full"),
            Self::Transport(reason) => write!(f, "responder transport: {reason}"),
            Self::InvalidStream => f.write_str("invalid or incomplete text stream"),
        }
    }
}
impl std::error::Error for ResponseError {}

type Emit<'a> = dyn FnMut(&str) -> Result<(), ResponseError> + 'a;

/// One complete turn, committed to session memory only after confirmed playout.
#[derive(Clone)]
#[cfg_attr(feature = "serde", derive(serde::Serialize))]
pub struct Exchange {
    pub user: String,
    pub assistant: String,
}

impl Exchange {
    pub const MAX_BYTES: usize = 4096;
}

/// Non-text stream evidence. Reasoning payloads never enter the speech sink.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum ResponseProgress {
    Headers,
    FirstEvent,
    FirstReasoning,
    ReasoningTokens(u64),
}

pub trait Responder {
    /// Opt in to receiving completed turns. A new session starts empty.
    fn history(&self) -> Option<&[Exchange]> {
        None
    }

    fn record_playout(&mut self, _turn: Exchange) {}

    fn stream(
        &mut self,
        ticket: &Ticket,
        input: &str,
        emit: &mut Emit<'_>,
    ) -> Result<(), ResponseError>;

    fn stream_observed(
        &mut self,
        ticket: &Ticket,
        input: &str,
        emit: &mut Emit<'_>,
        _progress: &mut dyn FnMut(ResponseProgress),
    ) -> Result<(), ResponseError> {
        self.stream(ticket, input, emit)
    }
}

/// Repeat only this turn's committed text. The voice and pronunciation rules
/// are applied later, by the local synthesis worker.
pub struct EchoResponder;

impl Responder for EchoResponder {
    fn stream(
        &mut self,
        ticket: &Ticket,
        input: &str,
        emit: &mut Emit<'_>,
    ) -> Result<(), ResponseError> {
        if ticket.is_cancelled() {
            return Err(ResponseError::Cancelled);
        }
        emit(input)
    }
}

/// Deterministic local reply for replay and offline integration tests.
pub struct MockResponder(pub String);

impl Responder for MockResponder {
    fn stream(
        &mut self,
        ticket: &Ticket,
        _input: &str,
        emit: &mut Emit<'_>,
    ) -> Result<(), ResponseError> {
        for word in self.0.split_inclusive([' ', '。', '，', '！', '?']) {
            if ticket.is_cancelled() {
                return Err(ResponseError::Cancelled);
            }
            emit(word)?;
        }
        Ok(())
    }
}

#[cfg(all(
    feature = "http-responder",
    any(target_os = "linux", target_os = "macos", target_os = "windows")
))]
mod http;
#[cfg(all(
    feature = "http-responder",
    any(target_os = "linux", target_os = "macos", target_os = "windows")
))]
pub use http::{HttpProtocol, HttpResponder};
