//! One armed job, at most one held utterance. The WebView can arm or disarm
//! the shortcut, but cannot supply a destination, a key event or insertion text.
use super::{Control, Output, Result, Terms, recognition};
use serde::{Deserialize, Serialize};
use speech_runtime::asr::Language;
use std::{
    thread,
    time::{Duration, Instant},
};

mod desktop;
mod overlay;
mod target;
#[cfg(test)]
mod tests;

#[derive(Clone, Copy, Deserialize)]
pub(crate) enum Key {
    F6,
    F7,
    F8,
    F9,
}

#[derive(Clone, Copy, Debug, PartialEq, Serialize)]
#[serde(rename_all = "snake_case")]
pub(super) enum Status {
    Ready,
    Preparing,
    Listening,
    Finishing,
    Inserted,
    Cancelled,
    Protected,
}

#[derive(Default, Deserialize)]
struct Snapshot {
    #[serde(rename = "type")]
    kind: String,
    text: String,
    #[serde(default)]
    cleanup_fallback: bool,
}

#[derive(Clone, Copy, PartialEq)]
enum Signal {
    Held,
    Released,
    Cancel,
}

impl Signal {
    fn from_keys(shift: bool, key: bool, cancel: bool) -> Self {
        if cancel {
            Self::Cancel
        } else if shift && key {
            Self::Held
        } else {
            Self::Released
        }
    }
}

enum Outcome {
    Inserted,
    Draft(String),
    Cancelled,
}

trait Surface {
    fn sample(&mut self) -> Signal;
    fn paint(&self, status: Status, text: &str, levels: &[f32]) -> Result<()>;
    // Consume this hold's only insertion permit. Recheck cancellation after
    // potentially slow provider calls, immediately before the field-bound send.
    fn insert(self, text: &str, owner: &Control) -> Outcome;
}

fn status(owner: &Control, state: Status) -> Result<()> {
    owner.progress.lock().map_err(|_| "worker")?.shortcut = Some(state);
    Ok(())
}

fn disabled(owner: &Control) -> bool {
    owner.stopping() || owner.disconnected()
}

pub(super) fn run(
    owner: &Control,
    key: Key,
    language: Language,
    device: Option<String>,
    terms: Terms,
) -> Result<Output> {
    if terms.load()?.asr_hints(terms.project.as_deref()).len() > 32 {
        return Err("dictionary");
    }
    if disabled(owner) {
        return Ok(Output::Stopped);
    }
    let desktop = desktop::Shortcut::register(key)?;
    status(owner, Status::Ready)?;
    while !disabled(owner) {
        if !desktop.wait_for_press()? || disabled(owner) {
            continue;
        }
        let Some(surface) = desktop.begin()? else {
            status(owner, Status::Protected)?;
            continue;
        };
        let outcome = dictate(owner, surface, |control| {
            recognition::run(control, language, device.clone(), terms.clone(), true)
        })?;
        match outcome {
            Outcome::Draft(text) => return Ok(Output::Draft(text)),
            Outcome::Inserted => status(owner, Status::Inserted)?,
            Outcome::Cancelled => status(owner, Status::Cancelled)?,
        }
    }
    Ok(Output::Stopped)
}

fn dictate(
    owner: &Control,
    mut surface: impl Surface,
    recognize: impl FnOnce(&Control) -> Result<Output> + Send,
) -> Result<Outcome> {
    if disabled(owner) || surface.sample() != Signal::Held {
        return Ok(Outcome::Cancelled);
    }
    status(owner, Status::Preparing)?;
    let capture = Control::new();
    thread::scope(|scope| {
        let worker = thread::Builder::new()
            .name("speech-hold".into())
            .spawn_scoped(scope, || recognize(&capture))
            .map_err(|_| "worker")?;
        let observed = monitor(owner, &capture, &mut surface, || worker.is_finished());
        let Ok(Some(latest)) = observed else {
            capture.cancel();
            // Remove the overlay and temporary Escape registrations even if
            // synchronous model loading takes longer to relinquish its worker.
            drop(surface);
            let _ = worker.join();
            return observed.map(|_| Outcome::Cancelled);
        };
        let output = worker.join().unwrap_or(Err("worker"))?;
        if !matches!(output, Output::Finished)
            || disabled(owner)
            || surface.sample() == Signal::Cancel
        {
            return Ok(Outcome::Cancelled);
        }
        if latest.kind != "final" {
            return Err("asr");
        }
        if latest.text.trim().is_empty() {
            return Ok(Outcome::Cancelled);
        }
        if !capture.stopping()
            || latest.cleanup_fallback
            || latest.text.chars().any(char::is_control)
        {
            return Ok(Outcome::Draft(latest.text));
        }
        Ok(surface.insert(&latest.text, owner))
    })
}

fn monitor(
    owner: &Control,
    capture: &Control,
    surface: &mut impl Surface,
    finished: impl Fn() -> bool,
) -> Result<Option<Snapshot>> {
    let started = Instant::now();
    let mut latest = Snapshot::default();
    let mut state = Status::Preparing;
    let mut painted = None;
    loop {
        let signal = surface.sample();
        if signal == Signal::Cancel
            || disabled(owner)
            || started.elapsed() >= Duration::from_secs(120)
        {
            return Ok(None);
        }
        if signal == Signal::Released && !capture.stopping() {
            capture.stop();
            state = Status::Finishing;
            status(owner, state)?;
        }
        let done = finished();
        if done || painted.is_none_or(|last: Instant| last.elapsed() >= Duration::from_millis(40)) {
            refresh(capture, owner, surface, &mut latest, &mut state)?;
            painted = Some(Instant::now());
        }
        if done {
            return Ok(Some(latest));
        }
        thread::sleep(Duration::from_millis(8));
    }
}

// Consume the same bounded snapshots and 40 ms meter as editor capture. Never
// post partials or target metadata to the WebView during global dictation.
fn refresh(
    capture: &Control,
    owner: &Control,
    surface: &impl Surface,
    latest: &mut Snapshot,
    state: &mut Status,
) -> Result<()> {
    let (jsonl, levels, listening) = {
        let mut progress = capture.progress.lock().map_err(|_| "worker")?;
        progress.polled = Instant::now();
        (
            std::mem::take(&mut progress.jsonl),
            progress.levels.iter().copied().collect::<Vec<_>>(),
            progress.listening,
        )
    };
    if let Some(last) = jsonl.lines().next_back() {
        *latest = serde_json::from_str(last).map_err(|_| "asr")?;
    }
    if listening && *state == Status::Preparing {
        *state = Status::Listening;
        status(owner, *state)?;
    }
    surface.paint(*state, &latest.text, &levels)
}
