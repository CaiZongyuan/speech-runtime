use super::*;
use crate::{Cli, Command};
use clap::Parser;
use control::SinkControl;
use serde_json::Value;
use speech_runtime::{
    SegmentId, SpeechError,
    asr::Word,
    tts::{GeneratedWord, PcmChunk, TtsEngine, TtsError, TtsEvent, TtsRequest},
    turn::{Action, Evidence},
};
use std::cell::Cell;

#[derive(Default)]
struct Sink {
    paused: Cell<bool>,
    cancelled: Cell<bool>,
    cursor: Cell<u64>,
    confirmed: Cell<bool>,
}

impl SinkControl for &Sink {
    fn pause(&self) {
        self.paused.set(true);
    }
    fn resume(&self) {
        self.paused.set(false);
    }
    fn cancel(&self) {
        self.cancelled.set(true);
    }
    fn cursor(&self) -> u64 {
        self.cursor.get()
    }
    fn confirmed(&self) -> bool {
        self.confirmed.get()
    }
}

fn first_reply<S: SinkControl>() -> (Control<S>, Job, Receiver<Job>, Receiver<Value>) {
    let (jobs, requests) = sync_channel(1);
    let (trace, events) = sync_channel(64);
    let mut state = Control::new(jobs, trace).unwrap();
    state
        .observe(0, true, Evidence::Words, false, "first")
        .unwrap();
    for t in 1..=16 {
        state
            .observe(t * 10, false, Evidence::Words, true, "first")
            .unwrap();
    }
    let job = requests.try_recv().unwrap();
    assert_eq!(job.text, "first");
    (state, job, requests, events)
}

#[test]
fn live_backchannel_and_barge_in_with_delayed_engine_release() {
    let sink = Sink::default();
    let (mut state, first, jobs, events) = first_reply();
    let id = first.ticket.id();
    state.attach(&first.ticket, &sink);
    for (part, index, end_s) in [(1, 0, 0.003), (2, 0, 0.0025), (2, 1, 0.010)] {
        state
            .generated(&GeneratedWord {
                request: id,
                segment: SegmentId(part),
                index,
                text: "private".into(),
                start_s: 0.0,
                end_s,
            })
            .unwrap();
    }
    state.reserve(id, SegmentId(1), 240).unwrap();
    state.reserve(id, SegmentId(2), 240).unwrap();
    sink.cursor.set(72);
    let mut actions = Vec::new();
    for tick in 17..=54 {
        let voiced = matches!(tick, 17..=19 | 35..=38);
        let evidence = match tick {
            19 => Evidence::Backchannel,
            38 => Evidence::Words,
            _ => Evidence::None,
        };
        let action = state
            .observe(tick * 10, voiced, evidence, tick == 39, "second")
            .unwrap();
        if action != Action::Wait {
            actions.push(action);
        }
        match tick {
            19 => assert!(sink.paused.get()),
            34 => {
                assert!(!sink.paused.get());
                assert!(!sink.cancelled.get());
                sink.cursor.set(240);
            }
            38 => {
                assert!(sink.cancelled.get());
                assert!(first.ticket.is_cancelled());
                assert!(state.token(id).is_err());
                assert_eq!(
                    state.reserve(id, SegmentId(3), 240),
                    Err(SpeechError::Stale)
                );
                // One additional prefix was already submitted by the callback.
                sink.cursor.set(300);
                sink.confirmed.set(true);
            }
            _ => (),
        }
    }
    assert!(matches!(
        actions.as_slice(),
        [
            Action::Pause,
            Action::Backchannel,
            Action::Pause,
            Action::Interrupt,
            Action::Respond { .. }
        ]
    ));
    assert!(!first.ticket.is_released());
    assert!(jobs.try_recv().is_err());
    let trace: Vec<_> = events.try_iter().collect();
    assert!(
        trace
            .iter()
            .all(|event| !event.to_string().contains("private"))
    );
    let words: Vec<_> = trace
        .iter()
        .filter(|event| event["type"] == "rendered_word")
        .map(|event| event["estimated_end_frame_24k"].as_u64().unwrap())
        .collect();
    assert_eq!(words, [72, 300]);
    let unconfirmed: Vec<_> = trace
        .iter()
        .filter(|event| event["type"] == "unconfirmed_word")
        .collect();
    assert_eq!(unconfirmed.len(), 1);
    assert_eq!(unconfirmed[0]["segment"], 2);
    assert_eq!(unconfirmed[0]["index"], 1);
    assert_eq!(
        trace
            .iter()
            .filter(|e| e["event"]["kind"] == "cancelled")
            .map(|e| e["submitted_source_frames"].as_u64().unwrap())
            .collect::<Vec<_>>(),
        [300]
    );
    let resumed = trace
        .iter()
        .find(|e| e["action"]["kind"] == "backchannel")
        .unwrap();
    assert_eq!(resumed["submitted_source_frames"], 72);
    state.release(id).unwrap();
    state.close_output(true).unwrap();
    let next = jobs.try_recv().unwrap();
    assert_eq!(next.text, "second");
    assert_ne!(next.ticket.id(), id);
    assert!(!next.ticket.is_cancelled());
    state.stop().unwrap();
    state.release(next.ticket.id()).unwrap();
    assert!(state.idle());
}

#[test]
fn stop_while_paused_reports_an_unconfirmed_output_fault_after_release() {
    let sink = Sink::default();
    let (mut state, job, _jobs, events) = first_reply();
    for t in 17..=19 {
        state
            .observe(t * 10, true, Evidence::None, false, "")
            .unwrap();
    }
    state.attach(&job.ticket, &sink);
    assert!(sink.paused.get());
    state.reserve(job.ticket.id(), SegmentId(1), 240).unwrap();
    state.release(job.ticket.id()).unwrap();
    state.stop().unwrap();
    assert!(sink.cancelled.get());
    assert!(!state.idle());
    state.close_output(false).unwrap();
    assert!(state.idle());
    let trace: Vec<_> = events.try_iter().collect();
    assert!(trace.iter().any(|e| e["event"]["kind"] == "output_fault"));
    assert!(!trace.iter().any(|e| e["event"]["kind"] == "cancelled"));
}

#[test]
fn asr_revisions_respect_utterance_boundaries_and_continuation() {
    let word = |text: &str, end| Word {
        text: text.into(),
        start: 0.,
        end,
        join: false,
    };
    let mut input = Utterance::default();
    input.voice(1000, true);
    input.update(AsrEventKind::Commit {
        words: vec![word("old", 0.6)],
    });
    input.update(AsrEventKind::Partial {
        open: vec![word("old", 0.6)],
        tail: vec![word("嗯。", 1.1)],
    });
    assert_eq!(input.observation(), (Evidence::Backchannel, false, "嗯。"));
    input.update(AsrEventKind::Commit {
        words: vec![word("please", 1.2)],
    });
    input.update(AsrEventKind::Partial {
        open: vec![word("stop", 1.3)],
        tail: vec![],
    });
    input.update(AsrEventKind::Eou { at: 1.4, p: 0.9 });
    assert_eq!(input.observation(), (Evidence::Words, true, "please stop"));
    input.voice(1500, false);
    input.update(AsrEventKind::Eou { at: 1.4, p: 0.99 });
    assert_eq!(input.observation(), (Evidence::Words, false, "please stop"));
}

struct FakeVoice;
impl TtsEngine for FakeVoice {
    fn synthesize(
        &mut self,
        request: TtsRequest<'_>,
        _: &dyn Fn() -> bool,
        emit: &mut dyn FnMut(TtsEvent) -> std::result::Result<(), TtsError>,
    ) -> std::result::Result<(), TtsError> {
        emit(TtsEvent::Word(GeneratedWord {
            request: request.request,
            segment: request.segment,
            index: 0,
            text: request.text.to_owned(),
            start_s: 0.,
            end_s: 0.01,
        }))?;
        emit(TtsEvent::Pcm(PcmChunk {
            request: request.request,
            segment: request.segment,
            first_frame: 0,
            samples: vec![0.1; 240],
        }))
    }
}

#[test]
fn cli_requires_mic_and_streams_a_segmented_mock_without_devices() {
    assert!(Cli::try_parse_from(["speech", "talk", "--seconds", "1"]).is_err());
    let cli = Cli::try_parse_from([
        "speech",
        "talk",
        "--mic",
        "--show-text",
        "--reply",
        "好。继续",
    ])
    .unwrap();
    let Command::Talk(args) = cli.command else {
        panic!()
    };
    let (state, job, _jobs, _events) = first_reply();
    let control = Mutex::new(state);
    let mut segments = Vec::new();
    let mut words = Vec::new();
    reply::stream(&job, &mut *args.responder().unwrap(), &control, |deltas| {
        reply::synthesize(&args.voice, &mut FakeVoice, &job.ticket, deltas, |event| {
            match event {
                TtsEvent::Word(word) => words.push(word.text),
                TtsEvent::Pcm(chunk) => segments.push(chunk.segment),
            }
            Ok(())
        })
    })
    .unwrap();
    assert_eq!(segments, [SegmentId(1), SegmentId(2)]);
    assert_eq!(words, ["好。", "继续"]);
    assert!(args.show_text);
    control.lock().unwrap().release(job.ticket.id()).unwrap();
    assert!(control.lock().unwrap().idle());
}

#[test]
fn synthesis_failure_stops_and_joins_a_backpressured_reader() {
    let (state, job, _jobs, _events) = first_reply();
    let control = Mutex::new(state);
    let error = reply::stream(
        &job,
        &mut MockResponder("token ".repeat(100)),
        &control,
        |deltas| {
            deltas.recv().unwrap();
            Err("test output failed".into())
        },
    )
    .unwrap_err();
    assert_eq!(error.to_string(), "test output failed");
    assert!(job.ticket.is_cancelled());
    let mut state = control.lock().unwrap();
    state.release(job.ticket.id()).unwrap();
    assert!(state.idle());
}

#[test]
fn ten_ms_post_echo_input_reports_the_first_unaccepted_asr_frame() {
    let cli = Cli::try_parse_from(["speech", "talk", "--mic"]).unwrap();
    let Command::Talk(mut args) = cli.command else {
        panic!()
    };
    let (audio, input) = sync_channel(1);
    let (_reference, references) = sync_channel(1);
    let (asr, recognition) = sync_channel(1);
    let (jobs, _requests) = sync_channel(1);
    let (trace, events) = sync_channel(8);
    let control = Mutex::new(Control::new(jobs, trace).unwrap());
    let mut capture = Capture {
        echo: EchoCanceller::new().unwrap(),
        reference: None,
        references,
        audio,
        recognition,
        utterance: Utterance::default(),
        frame: 0,
        reference_blocks: 0,
        late_reference_blocks: 0,
    };
    let update = || AsrEventKind::Partial {
        open: vec![Word {
            text: "example".into(),
            start: 0.,
            end: 0.01,
            join: false,
        }],
        tail: Vec::new(),
    };
    asr.send(update()).unwrap();
    capture
        .tick(&args, &control, &[0.; 160], Instant::now())
        .unwrap();
    assert!(events.try_recv().is_err());
    args.show_text = true;
    asr.send(update()).unwrap();
    let error = capture
        .tick(&args, &control, &[0.; 160], Instant::now())
        .unwrap_err();
    assert!(error.to_string().contains("frame 160"));
    let event = events.try_recv().unwrap();
    assert_eq!(event["type"], "recognition");
    assert_eq!(event["update"]["open"][0]["text"], "example");
    assert_eq!(input.try_recv().unwrap(), [0.; 160]);
    assert!(control.lock().unwrap().idle());
}

#[test]
fn withdrawn_provisional_text_never_dispatches_a_reply() {
    let (jobs, requests) = sync_channel(1);
    let (trace, _events) = sync_channel(16);
    let mut state = Control::<&Sink>::new(jobs, trace).unwrap();
    state
        .observe(0, true, Evidence::Words, false, "draft")
        .unwrap();
    for tick in 1..=65 {
        state
            .observe(tick * 10, false, Evidence::Withdrawn, false, "")
            .unwrap();
    }
    assert!(state.idle());
    assert!(requests.try_recv().is_err());
}

#[test]
fn withdrawn_words_cannot_confirm_an_interruption() {
    let (mut state, job, _jobs, _events) = first_reply::<&Sink>();
    for tick in 17..19 {
        state
            .observe(tick * 10, true, Evidence::None, false, "")
            .unwrap();
    }
    assert_eq!(
        state
            .observe(190, true, Evidence::Words, false, "draft")
            .unwrap(),
        Action::Pause
    );
    let mut utterance = Utterance::default();
    utterance.voice(200, true);
    utterance.update(AsrEventKind::Partial {
        open: vec![],
        tail: vec![],
    });
    let (evidence, eou, text) = utterance.observation();
    assert_eq!(
        state.observe(200, true, evidence, eou, text).unwrap(),
        Action::Wait
    );
    assert!(!job.ticket.is_cancelled());
}
