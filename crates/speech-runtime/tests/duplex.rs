use speech_runtime::{
    Event, Policy, RequestId, Scheduler, SegmentId, SessionId, SpeechError,
    dictation::{Dictionary, Entry},
    duplex::DuplexSession,
    reply::{ReplyConfig, ReplyError, ReplyEvent, stream_reply},
    responder::{MockResponder, ResponseError},
    tts::{PcmChunk, TtsEngine, TtsError, TtsEvent, TtsRequest},
    turn::{Action, Evidence, Thresholds},
};

#[derive(Default)]
struct Synth {
    segments: Vec<String>,
    wrong_id: bool,
}

impl TtsEngine for Synth {
    fn synthesize(
        &mut self,
        request: TtsRequest<'_>,
        cancelled: &dyn Fn() -> bool,
        emit: &mut dyn FnMut(TtsEvent) -> Result<(), TtsError>,
    ) -> Result<(), TtsError> {
        assert!(!cancelled());
        self.segments.push(request.text.to_owned());
        emit(TtsEvent::Pcm(PcmChunk {
            request: if self.wrong_id {
                RequestId::new(2, 1)
            } else {
                request.request
            },
            segment: request.segment,
            first_frame: 0,
            samples: vec![0.01; 240],
        }))
    }
}

#[test]
fn only_matching_generated_chunks_reach_the_sink_and_a_partial_tail_is_flushed() {
    let mut scheduler = Scheduler::new(1, 0, 2).unwrap();
    let ticket = scheduler
        .submit(SessionId(1), Policy::Queue)
        .unwrap()
        .ticket;
    let dictionary = Dictionary::new(vec![Entry {
        preferred: "PyTorch".into(),
        pronunciation: Some("pie torch".into()),
        ..Entry::default()
    }])
    .unwrap();
    let config = ReplyConfig {
        language: "zh",
        seed: 1,
        dictionary: &dictionary,
        project: None,
    };
    let mut engine = Synth::default();
    let mut responder = MockResponder("PyTorch。继续".into());
    let mut segments = Vec::new();
    stream_reply(
        &ticket,
        "test",
        &mut responder,
        &mut engine,
        &config,
        || 0,
        |event| {
            if let ReplyEvent::Generated(TtsEvent::Pcm(chunk)) = event {
                segments.push(chunk.segment);
            }
            Ok(())
        },
    )
    .unwrap();
    assert_eq!(segments, [SegmentId(1), SegmentId(2)]);
    assert_eq!(engine.segments, ["pie torch。", "继续"]);
    engine.wrong_id = true;
    let stale = stream_reply(
        &ticket,
        "test",
        &mut responder,
        &mut engine,
        &config,
        || 0,
        |event| {
            assert!(!matches!(event, ReplyEvent::Generated(_)));
            Ok(())
        },
    );
    assert!(matches!(
        stale,
        Err(ReplyError::Synthesis(TtsError::InvalidOutput(_)))
    ));
    scheduler.cancel(ticket.id());
    let cancelled = stream_reply(
        &ticket,
        "test",
        &mut responder,
        &mut engine,
        &config,
        || 0,
        |_| panic!("cancelled reply emitted data"),
    );
    assert!(matches!(
        cancelled,
        Err(ReplyError::Response(ResponseError::Cancelled))
    ));
}

#[test]
fn interruption_does_not_release_the_engine_or_advance_stale_audio() {
    let mut session = DuplexSession::new(SessionId(7), Thresholds::default(), 2).unwrap();
    session.observe(0, true, Evidence::Words, true).unwrap();
    for t in 1..=16 {
        session
            .observe(t * 10, false, Evidence::None, false)
            .unwrap();
    }
    let first = session.active().unwrap().clone();
    let stale = session.queue_pcm(first.id(), SegmentId(1), 240).unwrap();
    for t in 17..=19 {
        session
            .observe(t * 10, true, Evidence::None, false)
            .unwrap();
    }
    assert!(session.paused());
    let step = session.observe(200, true, Evidence::Words, true).unwrap();
    assert_eq!(step.action, Action::Interrupt);
    assert!(first.is_cancelled());
    assert!(!first.is_released());
    assert_eq!(
        session.confirm_cutoff(first.id(), true).unwrap(),
        Some(Event::Cancelled(first.id()))
    );
    assert_eq!(session.report_render(stale), Err(SpeechError::Stale));
    for t in 21..=36 {
        session
            .observe(t * 10, false, Evidence::None, false)
            .unwrap();
    }
    let next = session.active().unwrap().id();
    assert_eq!(
        session.release(first.id()).unwrap(),
        [Event::Released(first.id()), Event::Started(next)]
    );
    assert_eq!(session.accept_token(first.id()), Err(SpeechError::Stale));
    assert_eq!(session.accept_token(next), Ok(Event::TokenAccepted(next)));
    session.release(next).unwrap();
    assert!(session.is_idle());
}

#[test]
fn one_virtual_hour_of_overlap_retires_every_reply() {
    let mut session = DuplexSession::new(SessionId(9), Thresholds::default(), 2).unwrap();
    let mut pending = None;
    let mut responses = 0;
    let mut interruptions = 0;
    let mut acknowledgements = 0;
    for second in 0..3600 {
        let interrupt = second % 2 == 0;
        for tick in 0..100 {
            let at_ms = second * 1000 + tick * 10;
            let voice = tick < 10 || (30..35).contains(&tick);
            let evidence = match tick {
                7 => Evidence::Words,
                34 if interrupt => Evidence::Words,
                34 => Evidence::Backchannel,
                _ => Evidence::None,
            };
            let step = session
                .observe(at_ms, voice, evidence, matches!(tick, 9 | 34))
                .unwrap();
            match step.action {
                Action::Respond { .. } => {
                    assert!(pending.is_none());
                    let request = step.request.unwrap();
                    pending = Some(session.queue_pcm(request, SegmentId(1), 240).unwrap());
                    responses += 1;
                }
                Action::Interrupt => {
                    let old = pending.take().unwrap();
                    session.confirm_cutoff(old.request, true).unwrap();
                    session.release(old.request).unwrap();
                    assert_eq!(session.report_render(old), Err(SpeechError::Stale));
                    interruptions += 1;
                }
                Action::Backchannel => acknowledgements += 1,
                _ => (),
            }
            if tick == 60 {
                assert!(!session.paused());
                let block = pending.take().unwrap();
                session.report_render(block).unwrap();
                session.release(block.request).unwrap();
            }
        }
        assert!(session.is_idle());
    }
    assert_eq!(
        (responses, interruptions, acknowledgements),
        (5400, 1800, 1800)
    );
}

#[test]
fn the_same_endpoint_can_be_retried_when_an_old_cutoff_frees_capacity() {
    let mut session = DuplexSession::new(SessionId(1), Thresholds::default(), 1).unwrap();
    let mut pending = Vec::new();
    for turn in 0..4 {
        let onset = turn * 170;
        session.observe(onset, true, Evidence::Words, true).unwrap();
        for tick in 1..16 {
            session
                .observe(onset + tick * 10, false, Evidence::None, false)
                .unwrap();
        }
        let endpoint = onset + 160;
        if turn == 3 {
            assert!(matches!(
                session.observe(endpoint, false, Evidence::None, false),
                Err(speech_runtime::duplex::DuplexError::Runtime(
                    SpeechError::Busy
                ))
            ));
            session.confirm_cutoff(pending.remove(0), true).unwrap();
        }
        let step = session
            .observe(endpoint, false, Evidence::None, false)
            .unwrap();
        assert!(matches!(step.action, Action::Respond { turn: id, .. } if id.0 == turn + 1));
        let id = step.request.unwrap();
        session.queue_pcm(id, SegmentId(1), 240).unwrap();
        session.cancel_reply();
        session.release(id).unwrap();
        pending.push(id);
    }
    for id in pending {
        session.confirm_cutoff(id, true).unwrap();
    }
    assert!(session.is_idle());
}
