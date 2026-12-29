use super::*;
use crate::live::{Host, tests::wait_for_worker};
use serde_json::json;
use std::{collections::VecDeque, sync::mpsc};

struct Fake<'a> {
    signals: VecDeque<Signal>,
    destination: Option<&'a mut Vec<String>>,
}

impl Surface for Fake<'_> {
    fn sample(&mut self) -> Signal {
        self.signals.pop_front().unwrap_or(Signal::Released)
    }

    fn paint(&self, _: Status, _: &str, _: &[f32]) -> Result<()> {
        Ok(())
    }

    fn insert(self, text: &str, _: &Control) -> Outcome {
        if let Some(sink) = self.destination {
            sink.push(text.to_owned());
            Outcome::Inserted
        } else {
            Outcome::Draft(text.to_owned())
        }
    }
}

fn finish(control: &Control, rows: &str) -> Result<Output> {
    let deadline = Instant::now() + Duration::from_secs(3);
    while !control.stopping() {
        assert!(Instant::now() < deadline);
        thread::yield_now();
    }
    control.progress.lock().unwrap().jsonl = rows.to_owned();
    Ok(Output::Finished)
}

const FIXTURE: &str = include_str!("../../../../src/test/recognition-v1.jsonl");

#[test]
fn either_key_releases_once_and_only_the_cleaned_final_can_be_sent() {
    for (shift, key) in [(true, false), (false, true), (false, false)] {
        let mut sent = Vec::new();
        let held = Signal::from_keys(true, true, false);
        let released = Signal::from_keys(shift, key, false);
        assert!(held == Signal::Held);
        assert!(released == Signal::Released);
        let surface = Fake {
            signals: [held, held, released, released].into(),
            destination: Some(&mut sent),
        };
        let rows = FIXTURE.replace(r#""text":"New""#, r#""text":"Clean final""#);
        let outcome = dictate(&Control::new(), surface, |control| finish(control, &rows)).unwrap();
        assert!(matches!(outcome, Outcome::Inserted));
        assert_eq!(sent, ["Clean final"]);
    }
}

#[test]
fn uncertain_destination_returns_exactly_one_draft_through_the_bounded_job() {
    let mut host = Host::default();
    host.start(9, |owner| {
        let surface = Fake {
            signals: [Signal::Held, Signal::Released].into(),
            destination: None,
        };
        match dictate(owner, surface, |control| finish(control, FIXTURE))? {
            Outcome::Draft(text) => Ok(Output::Draft(text)),
            _ => panic!("expected a draft"),
        }
    })
    .unwrap();
    wait_for_worker(&host);
    let result = host.poll(9).unwrap();
    assert_eq!(result["draft"], "New");
    assert_eq!(result["jsonl"], "");
    assert_eq!(result["done"], true);
    assert_eq!(host.poll(9), Err("stale"));
}

#[test]
fn partials_and_cleanup_failures_never_reach_the_destination() {
    for (kind, fallback) in [("partial", false), ("final", true)] {
        let mut sent = Vec::new();
        let surface = Fake {
            signals: [Signal::Held, Signal::Released].into(),
            destination: Some(&mut sent),
        };
        let row = json!({"type":kind, "text":"raw", "cleanup_fallback":fallback}).to_string();
        let outcome = dictate(&Control::new(), surface, |control| finish(control, &row));
        if fallback {
            assert!(matches!(outcome, Ok(Outcome::Draft(text)) if text == "raw"));
        } else {
            assert!(matches!(outcome, Err("asr")));
        }
        assert!(sent.is_empty());
    }
}

#[test]
fn escape_during_hold_or_flush_discards_even_a_late_final() {
    for key in [true, false] {
        let mut sent = Vec::new();
        let surface = Fake {
            signals: [
                Signal::Held,
                Signal::from_keys(true, key, false),
                Signal::from_keys(true, key, true),
            ]
            .into(),
            destination: Some(&mut sent),
        };
        let outcome =
            dictate(&Control::new(), surface, |control| finish(control, FIXTURE)).unwrap();
        assert!(matches!(outcome, Outcome::Cancelled));
        assert!(sent.is_empty());
    }
}

#[test]
fn short_tap_or_expired_owner_cannot_open_the_microphone() {
    for expired in [true, false] {
        let owner = Control::new();
        if expired {
            owner.progress.lock().unwrap().polled -= Duration::from_secs(11);
        }
        let signal = if expired {
            Signal::Held
        } else {
            Signal::Released
        };
        let surface = Fake {
            signals: [signal].into(),
            destination: None,
        };
        let result = dictate(&owner, surface, |_| panic!("unexpected capture"));
        assert!(matches!(result, Ok(Outcome::Cancelled)));
    }
}

#[test]
fn shutdown_joins_the_armed_job_and_its_capture_before_returning() {
    let (started, ready) = mpsc::channel();
    let (finished, joined) = mpsc::channel();
    let mut host = Host::default();
    host.start(12, move |owner| {
        let mut sent = Vec::new();
        let surface = Fake {
            signals: [Signal::Held, Signal::Released].into(),
            destination: Some(&mut sent),
        };
        let outcome = dictate(owner, surface, |control| {
            started.send(()).unwrap();
            while !control.disconnected() {
                thread::yield_now();
            }
            finish(control, FIXTURE)
        })?;
        assert!(matches!(outcome, Outcome::Cancelled));
        assert!(sent.is_empty());
        finished.send(()).unwrap();
        Ok(Output::Stopped)
    })
    .unwrap();
    ready.recv_timeout(Duration::from_secs(3)).unwrap();
    assert_eq!(host.start(13, |_| unreachable!()), Err("busy"));
    host.shutdown();
    joined.try_recv().unwrap();
    assert!(host.active.is_none());
}

#[test]
fn bridge_accepts_only_a_preset_and_never_accepts_insertion_text_or_a_target() {
    let arm = json!({"type":"shortcut", "key":"F8", "language":"en", "terms":{"dictionary":""}});
    assert!(serde_json::from_value::<crate::live::Action>(arm.clone()).is_ok());
    for (field, value) in [
        ("key", json!("A")),
        ("text", json!("private")),
        ("target", json!(123)),
    ] {
        let mut invalid = arm.clone();
        invalid[field] = value;
        assert!(serde_json::from_value::<crate::live::Action>(invalid).is_err());
    }
}
