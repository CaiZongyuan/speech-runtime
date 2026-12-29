//! Platform-independent speech contracts. Hosts supply clocks and audio.
#![no_std]

extern crate alloc;

mod audio;
mod stream;
mod transcript;
pub mod turn;

pub use audio::{AudioFormat, AudioFrame, FrameError, FramePosition, Pcm, SampleFormat};
pub use stream::{AudioFault, HostAudioStream, StreamError, StreamState, SuspendReason};
pub use transcript::{Draft, RevisionError, Submission, Transcript, TranscriptUpdate};

macro_rules! id {
    ($name:ident) => {
        #[cfg_attr(feature = "serde", derive(serde::Serialize, serde::Deserialize))]
        #[derive(Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord, Hash)]
        #[repr(transparent)]
        pub struct $name(pub u64);
    };
}

id!(SessionId);
id!(UtteranceId);
id!(TurnId);
id!(GenerationId);
id!(SegmentId);
id!(ClockId);

/// Generation numbers are local to a session. Never route output on the number alone.
#[cfg_attr(feature = "serde", derive(serde::Serialize, serde::Deserialize))]
#[cfg_attr(feature = "serde", serde(deny_unknown_fields))]
#[derive(Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord, Hash)]
pub struct RequestId {
    pub session: SessionId,
    pub generation: GenerationId,
}

impl RequestId {
    pub const fn new(session: u64, generation: u64) -> Self {
        Self {
            session: SessionId(session),
            generation: GenerationId(generation),
        }
    }
}
