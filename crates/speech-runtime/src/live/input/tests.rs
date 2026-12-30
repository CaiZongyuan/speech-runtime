use super::*;
use crate::{
    SessionId, TurnId,
    duplex::DuplexSession,
    turn::{Endpoint, InteractionPolicy},
};

fn word(text: &str, end: f32) -> Word {
    Word {
        text: text.into(),
        start: end - 0.01,
        end,
        join: false,
    }
}

fn commit(text: &str, end: f32) -> AsrEventKind {
    AsrEventKind::Commit {
        words: vec![word(text, end)],
    }
}

fn eou(at: f32) -> AsrEventKind {
    AsrEventKind::Eou { at, p: 0.9 }
}

// Drive real session admission and check the same observations with the CLI's replay policy.
fn drive(
    until_ms: u64,
    voiced: impl Fn(u64) -> bool,
    mut update: impl FnMut(u64, &mut Utterance, &mut DuplexSession),
) -> Vec<(u64, Action, String)> {
    let mut input = Utterance::default();
    let mut session = DuplexSession::new(SessionId(1), Thresholds::default(), 8).unwrap();
    let mut replay = InteractionPolicy::default();
    let mut actions = Vec::new();
    for at_ms in (0..=until_ms).step_by(BLOCK_MS as usize) {
        let voiced = voiced(at_ms);
        if voiced {
            input.voice(at_ms, session.active().is_some());
        }
        update(at_ms, &mut input, &mut session);
        let (evidence, eou, text) = input.policy_observation(at_ms);
        let step = session.observe(at_ms, voiced, evidence, eou).unwrap();
        assert_eq!(step.action, replay.observe(step.observation).unwrap());
        if step.action != Action::Wait {
            actions.push((at_ms, step.action, text.to_owned()));
        }
        input.advance(step.action, at_ms, session.active().is_some());
    }
    actions
}

fn respond(turn: u64) -> Action {
    Action::Respond {
        turn: TurnId(turn),
        endpoint: Endpoint::Recognizer,
    }
}

#[test]
fn withdrawn_draft_does_not_close_the_turn_before_late_words_arrive() {
    let actions = drive(
        1000,
        |ms| ms == 0,
        |ms, input, _| match ms {
            20 => {
                input.update(AsrEventKind::Partial {
                    open: vec![word("draft", 0.01)],
                    tail: vec![],
                });
                input.update(eou(0.02));
            }
            120 => input.update(AsrEventKind::Partial {
                open: vec![],
                tail: vec![],
            }),
            320 => input.update(commit("confirmed", 0.01)),
            _ => (),
        },
    );
    assert_eq!(actions, [(320, respond(1), "confirmed".into())]);
}

#[test]
fn the_last_silence_block_accepts_words_but_a_retired_turn_cannot_reopen() {
    let actions = drive(
        1500,
        |ms| matches!(ms, 0 | 700),
        |ms, input, _| match ms {
            100 => input.update(eou(0.1)),
            660 => input.update(commit("expired", 0.01)),
            720 => input.update(eou(0.65)),
            1350 => input.update(commit("current", 0.71)),
            _ => (),
        },
    );
    let reply = Action::Respond {
        turn: TurnId(1),
        endpoint: Endpoint::Silence,
    };
    assert_eq!(actions, [(1350, reply, "current".into())]);
}

#[test]
fn a_late_acknowledgement_still_belongs_to_the_overlap_after_playback_ends() {
    let actions = drive(
        1100,
        |ms| matches!(ms, 0 | 170..=190 | 900),
        |ms, input, session| match ms {
            10 => {
                input.update(commit("first", 0.01));
                input.update(eou(0.01));
            }
            200 => {
                let reply = session.active().unwrap().id();
                session.release(reply).unwrap();
            }
            320 => {
                input.update(commit("ok", 0.2));
                input.update(eou(0.25));
            }
            920 => {
                input.update(commit("ok", 0.91));
                input.update(eou(0.91));
            }
            _ => (),
        },
    );
    assert_eq!(
        actions,
        [
            (160, respond(1), "first".into()),
            (190, Action::Pause, String::new()),
            (1060, respond(2), "ok".into()),
        ]
    );
}

#[test]
fn late_words_at_the_resume_boundary_can_confirm_only_their_own_overlap() {
    let actions = drive(
        1200,
        |ms| matches!(ms, 0 | 170..=190 | 350..=370),
        |ms, input, _| match ms {
            10 => {
                input.update(commit("first", 0.01));
                input.update(eou(0.01));
            }
            380 => {
                input.update(commit("stale", 0.2));
                input.update(eou(0.34));
            }
            520 => input.update(commit("stop", 0.38)),
            600 => input.update(eou(0.56)),
            _ => (),
        },
    );
    assert_eq!(
        actions,
        [
            (160, respond(1), "first".into()),
            (190, Action::Pause, String::new()),
            (340, Action::Resume, String::new()),
            (370, Action::Pause, String::new()),
            (520, Action::Interrupt, "stop".into()),
            (600, respond(2), "stop".into()),
        ]
    );
}
