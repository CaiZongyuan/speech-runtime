use super::*;
use crate::{
    SegmentId, SpeechError,
    asr::Word,
    dictation::Dictionary,
    responder::{EchoResponder, MockResponder},
    tts::{GeneratedWord, PcmChunk, TtsEngine, TtsError, TtsEvent, TtsRequest},
    turn::{Action, Evidence},
};
use control::SinkControl;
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

#[derive(Debug, PartialEq)]
enum Seen {
    Action(Action, Option<u64>),
    Scheduler(Event, Option<u64>),
    Word(WordDelivery),
    FirstPcm(RequestId),
    Delta(String),
    Stage(Stage),
    NoSpeech,
    Segment(String),
}

fn first_reply<S: SinkControl>() -> (Control<'static, S>, Job, Receiver<Job>, Receiver<Seen>) {
    let (jobs, requests) = sync_channel(1);
    let (trace, events) = sync_channel(64);
    let mut state = Control::new(jobs, move |event| {
        let seen = match event {
            LiveEvent::Decision {
                action,
                submitted_source_frames,
                ..
            } if action != Action::Wait => Seen::Action(action, submitted_source_frames),
            LiveEvent::Scheduler {
                event,
                submitted_source_frames,
                ..
            } => Seen::Scheduler(event, submitted_source_frames),
            LiveEvent::Delivery { word, .. } => Seen::Word(word),
            LiveEvent::FirstPcm { request, .. } => Seen::FirstPcm(request),
            LiveEvent::Delta { text, .. } => Seen::Delta(text.to_owned()),
            LiveEvent::Stage { stage, .. } => Seen::Stage(stage),
            LiveEvent::NoSpeech { .. } => Seen::NoSpeech,
            LiveEvent::Segment { text, .. } => Seen::Segment(text.to_owned()),
            _ => return Ok(()),
        };
        trace.try_send(seen).map_err(|_| SpeechError::Backpressure)
    })
    .unwrap();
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
fn potential_backchannels_require_a_real_playout_cursor() {
    let sink = Sink::default();
    let (mut state, job, _jobs, _events) = first_reply();
    assert!(state.replying() && !state.playing());
    state.attach(&job, &sink);
    state.reserve(job.ticket.id(), SegmentId(1), 240).unwrap();
    assert!(!state.playing());
    sink.cursor.set(120);
    assert!(state.playing());
    state.stop().unwrap();
    assert!(!state.playing());
}

#[test]
fn live_backchannel_and_barge_in_with_delayed_engine_release() {
    let sink = Sink::default();
    let (mut state, first, jobs, events) = first_reply();
    let id = first.ticket.id();
    state.attach(&first, &sink);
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
                assert!(state.token(id, "stale").is_err());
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
    assert_eq!(
        trace
            .iter()
            .filter(|e| **e == Seen::Stage(Stage::FirstRender))
            .count(),
        1
    );
    let words: Vec<_> = trace
        .iter()
        .filter_map(|event| match event {
            Seen::Word(word) => Some((word.segment.0, word.index, word.rendered_end_frame)),
            _ => None,
        })
        .collect();
    assert_eq!(words, [(1, 0, Some(72)), (2, 0, Some(300)), (2, 1, None)]);
    assert!(trace.contains(&Seen::Action(Action::Backchannel, Some(72))));
    assert_eq!(
        trace
            .iter()
            .filter(|e| **e == Seen::Scheduler(Event::Cancelled(id), Some(300)))
            .count(),
        1
    );
    assert_eq!(
        trace.iter().filter(|e| **e == Seen::FirstPcm(id)).count(),
        1
    );
    assert!(!trace.contains(&Seen::Delta("stale".into())));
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
    state.attach(&job, &sink);
    assert!(sink.paused.get());
    state.reserve(job.ticket.id(), SegmentId(1), 240).unwrap();
    state.release(job.ticket.id()).unwrap();
    state.stop().unwrap();
    assert!(sink.cancelled.get());
    assert!(!state.idle());
    state.close_output(false).unwrap();
    assert!(state.idle());
    let trace: Vec<_> = events.try_iter().collect();
    assert!(trace.contains(&Seen::Scheduler(
        Event::OutputFault(job.ticket.id()),
        Some(0)
    )));
    assert!(
        !trace
            .iter()
            .any(|e| matches!(e, Seen::Scheduler(Event::Cancelled(_), _)))
    );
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

fn config(dictionary: &Dictionary) -> Config<'_> {
    Config {
        duration: Duration::from_secs(3600),
        device: None,
        output_device: None,
        minimum_rms: 0.015,
        mic_delay_ms: None,
        reply: ReplyConfig {
            language: "zh",
            seed: 42,
            dictionary,
            project: Some("sdk"),
        },
    }
}

#[test]
#[ignore = "wall clock latency probe, run on an idle host"]
fn first_speakable_phrase_does_not_wait_half_a_second_for_punctuation() {
    let dictionary = Dictionary::default();
    let (state, job, _jobs, _events) = first_reply();
    let control = Mutex::new(state);
    let (send, receive) = sync_channel(1);
    send.send("这是一个没有标点的完整短句".into()).unwrap();
    let (finished, done) = sync_channel(1);
    let release = thread::spawn(move || {
        let _ = done.recv_timeout(Duration::from_secs(2));
        drop(send);
    });
    let start = Instant::now();
    let mut first = None;
    reply::synthesize(
        &config(&dictionary).reply,
        &mut FakeVoice,
        &job,
        &control,
        &receive,
        &mut None,
        |event| {
            if matches!(event, TtsEvent::Pcm(_)) {
                first.get_or_insert_with(|| start.elapsed());
                let _ = finished.try_send(());
            }
            Ok(())
        },
    )
    .unwrap();
    release.join().unwrap();
    let elapsed = first.expect("missing speech");
    println!("first PCM after {elapsed:?}");
    assert!(
        elapsed < Duration::from_millis(400),
        "first PCM after {elapsed:?}"
    );
}

#[test]
fn silent_reply_ends_only_the_current_turn_and_never_calls_the_engine() {
    let dictionary = Dictionary::default();
    let (state, job, _jobs, events) = first_reply();
    let control = Mutex::new(state);
    reply::stream(
        &job,
        &mut MockResponder("😊！".into()),
        &control,
        |deltas| {
            reply::synthesize(
                &config(&dictionary).reply,
                &mut FakeVoice,
                &job,
                &control,
                deltas,
                &mut None,
                |_| panic!("symbol reached synthesis"),
            )
        },
    )
    .unwrap();
    let trace = events.try_iter().collect::<Vec<_>>();
    assert!(trace.contains(&Seen::NoSpeech));
    assert!(!trace.contains(&Seen::Stage(Stage::FirstRender)));
    let mut state = control.lock().unwrap();
    state.release(job.ticket.id()).unwrap();
    assert!(state.idle() && !state.stopped());
}

#[test]
fn streams_a_segmented_mock_without_devices() {
    let dictionary = Dictionary::default();
    let (state, job, _jobs, _events) = first_reply();
    let control = Mutex::new(state);
    let mut segments = Vec::new();
    let mut words = Vec::new();
    reply::stream(
        &job,
        &mut MockResponder("好。继续".into()),
        &control,
        |deltas| {
            reply::synthesize(
                &config(&dictionary).reply,
                &mut FakeVoice,
                &job,
                &control,
                deltas,
                &mut None,
                |event| {
                    match event {
                        TtsEvent::Word(word) => words.push(word.text),
                        TtsEvent::Pcm(chunk) => segments.push(chunk.segment),
                    }
                    Ok(())
                },
            )
        },
    )
    .unwrap();
    assert_eq!(segments, [SegmentId(1), SegmentId(2)]);
    assert_eq!(words, ["好。", "继续"]);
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
    let dictionary = Dictionary::default();
    let args = config(&dictionary);
    let (audio, input) = sync_channel(1);
    let (_reference, references) = sync_channel(1);
    let (asr, recognition) = sync_channel(1);
    let (jobs, _requests) = sync_channel(1);
    let (trace, events) = sync_channel(8);
    let control = Mutex::new(
        Control::new(jobs, move |event| {
            if let LiveEvent::Recognition {
                update: AsrEventKind::Partial { open, .. },
                ..
            } = event
            {
                trace.try_send(open[0].text.clone()).unwrap();
            }
            Ok(())
        })
        .unwrap(),
    );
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
    assert_eq!(events.try_recv().unwrap(), "example");
    asr.send(update()).unwrap();
    let error = capture
        .tick(&args, &control, &[0.; 160], Instant::now())
        .unwrap_err();
    assert!(error.to_string().contains("frame 160"));
    assert_eq!(events.try_recv().unwrap(), "example");
    assert_eq!(input.try_recv().unwrap(), [0.; 160]);
    assert!(control.lock().unwrap().idle());
}

#[test]
fn withdrawn_provisional_text_never_dispatches_a_reply() {
    let (jobs, requests) = sync_channel(1);
    let mut state = Control::<&Sink>::new(jobs, |_| Ok(())).unwrap();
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

#[test]
fn echo_preserves_the_utterance_and_applies_scoped_pronunciation_only_to_speech() {
    let dictionary = Dictionary::from_json(
        r#"{"entries":[{"preferred":"first","pronunciation":"one","project":"sdk"}]}"#,
    )
    .unwrap();
    let (state, job, _jobs, events) = first_reply();
    let control = Mutex::new(state);
    let mut spoken = String::new();
    let mut exchange = Some(crate::responder::Exchange {
        user: job.text.clone(),
        assistant: String::new(),
    });
    reply::stream(&job, &mut EchoResponder, &control, |deltas| {
        reply::synthesize(
            &config(&dictionary).reply,
            &mut FakeVoice,
            &job,
            &control,
            deltas,
            &mut exchange,
            |event| {
                if let TtsEvent::Word(word) = event {
                    spoken.push_str(&word.text);
                }
                Ok(())
            },
        )
    })
    .unwrap();
    assert_eq!(spoken, "one");
    assert_eq!(exchange.unwrap().assistant, "first");
    let seen = events.try_iter().collect::<Vec<_>>();
    assert!(seen.contains(&Seen::Delta("first".into())));
    assert!(seen.contains(&Seen::Segment("one".into())));
    for stage in [
        Stage::Request,
        Stage::FirstText,
        Stage::ResponseEnd,
        Stage::SynthesisEnd,
    ] {
        assert_eq!(seen.iter().filter(|e| **e == Seen::Stage(stage)).count(), 1);
    }
    control.lock().unwrap().release(job.ticket.id()).unwrap();
}

#[test]
fn cancellation_during_setup_joins_workers_before_opening_devices() {
    use crate::{
        SessionId,
        asr::{AsrDecoder, Language},
    };
    struct Silent;
    impl AsrDecoder for Silent {
        fn push(&mut self, _: &[f32]) -> std::result::Result<Vec<AsrEventKind>, AsrError> {
            unreachable!()
        }
        fn finish(&mut self) -> std::result::Result<Vec<AsrEventKind>, AsrError> {
            unreachable!()
        }
    }
    let stop = AtomicBool::new(false);
    let result = run(
        config(&Dictionary::default()),
        || Ok(AsrSession::new(SessionId(1), Language::En, Silent, || 0)),
        || {
            stop.store(true, Ordering::Release);
            Ok(FakeVoice)
        },
        Box::new(EchoResponder),
        || stop.load(Ordering::Acquire),
        |_| Ok(()),
    );
    assert!(matches!(result, Err(Error::Audio(AudioError::Cancelled))));
}
