//! Public, host-driven speech runtime.
pub mod duplex;
#[cfg(all(
    feature = "live",
    any(target_os = "windows", target_os = "linux", target_os = "macos")
))]
pub mod live;
pub mod reply;
pub mod responder;
mod scheduler;
mod ticket;
pub mod words;

pub use scheduler::{Admission, Event, Policy, Receipt, Scheduler, SpeechError};
pub use speech_asr as asr;
#[cfg(all(
    feature = "native",
    any(target_os = "windows", target_os = "linux", target_os = "macos")
))]
pub use speech_audio as audio;
pub use speech_core::*;
pub use speech_dictation as dictation;
pub use speech_models as models;
pub use speech_tts as tts;
pub use ticket::Ticket;
