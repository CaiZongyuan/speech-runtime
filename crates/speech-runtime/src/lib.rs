//! Public, host-driven speech runtime.
mod scheduler;
mod ticket;

pub use scheduler::{Admission, Event, Policy, Receipt, Scheduler, SpeechError};
#[cfg(all(
    feature = "native",
    any(target_os = "windows", target_os = "linux", target_os = "macos")
))]
pub use speech_audio as audio;
pub use speech_core::*;
pub use speech_models as models;
pub use ticket::Ticket;
