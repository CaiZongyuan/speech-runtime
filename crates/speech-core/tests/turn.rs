use speech_core::TurnId;
use speech_core::turn::{
    Action, Endpoint, Evidence, InteractionPolicy, Observation, PolicyError, Thresholds, voiced_16k,
};

#[derive(Default)]
struct Driver {
    policy: InteractionPolicy,
    time: u64,
}

impl Driver {
    fn step(&mut self, replying: bool, voiced: bool, evidence: Evidence, eou: bool) -> Action {
        let frame = Observation {
            at_ms: self.time,
            replying,
            voiced,
            evidence,
            eou,
        };
        self.time += 10;
        self.policy.observe(frame).unwrap()
    }

    fn quiet(&mut self, duration: usize, replying: bool) -> Vec<Action> {
        (0..duration / 10)
            .map(|_| self.step(replying, false, Evidence::None, false))
            .filter(|a| *a != Action::Wait)
            .collect()
    }
}

#[test]
fn sentence_boundary_can_be_followed_by_a_continuation() {
    let mut d = Driver::default();
    d.step(false, true, Evidence::Words, true);
    assert!(d.quiet(150, false).is_empty());
    d.step(false, true, Evidence::Words, false);
    assert!(d.quiet(640, false).is_empty());
    assert_eq!(
        d.quiet(1000, false),
        [Action::Respond {
            turn: TurnId(1),
            endpoint: Endpoint::Silence
        }]
    );
    d.step(false, true, Evidence::Words, false);
    d.step(false, false, Evidence::None, true);
    assert_eq!(
        d.quiet(150, false),
        [Action::Respond {
            turn: TurnId(2),
            endpoint: Endpoint::Recognizer
        }]
    );
}

#[test]
fn backchannels_and_noise_resume_but_confirmed_speech_interrupts() {
    for (cue, wanted) in [
        (Evidence::None, Action::Resume),
        (Evidence::Backchannel, Action::Backchannel),
        (Evidence::Words, Action::Interrupt),
    ] {
        let mut d = Driver::default();
        assert_eq!(d.step(true, true, Evidence::None, false), Action::Wait);
        assert_eq!(d.step(true, true, Evidence::None, false), Action::Wait);
        assert_eq!(d.step(true, true, Evidence::None, false), Action::Pause);
        let actions = (0..15)
            .map(|_| d.step(true, false, cue, false))
            .filter(|a| *a != Action::Wait)
            .collect::<Vec<_>>();
        assert_eq!(actions, [wanted]);
    }
}

#[test]
fn sustained_overlap_interrupts_before_the_next_recognizer_update() {
    let mut d = Driver::default();
    let actions: Vec<_> = (0..40)
        .map(|_| d.step(true, true, Evidence::None, false))
        .filter(|a| *a != Action::Wait)
        .collect();
    assert_eq!(actions, [Action::Pause, Action::Interrupt]);
    assert!(d.quiet(1000, false).is_empty());
}

#[test]
fn clock_gaps_require_explicit_reset_and_silence_never_starts_a_turn() {
    let mut d = Driver::default();
    d.step(false, true, Evidence::Words, false);
    let frame = Observation {
        at_ms: 1000,
        replying: false,
        voiced: false,
        evidence: Evidence::None,
        eou: true,
    };
    assert_eq!(d.policy.observe(frame), Err(PolicyError::Discontinuity));
    d.policy.reset_input();
    d.time = 1000;
    assert!(d.quiet(2000, false).is_empty());
    assert!(
        InteractionPolicy::new(Thresholds {
            pause_ms: 0,
            ..Default::default()
        })
        .is_err()
    );
    assert!(voiced_16k(&[0.02; 160], 0.01));
    assert!(!voiced_16k(&[0.0; 160], 0.01));
}
