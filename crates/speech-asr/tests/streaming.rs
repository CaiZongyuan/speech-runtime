use speech_asr::{AsrDecoder, AsrError, AsrEventKind as Event, AsrSession, Language, Word};
use speech_core::{AudioFrame, ClockId, FramePosition, Pcm, SessionId, StreamError};
use std::collections::VecDeque;

struct Script {
    pushes: VecDeque<Vec<Event>>,
    finish: Vec<Event>,
}

impl AsrDecoder for Script {
    fn push(&mut self, _: &[f32]) -> Result<Vec<Event>, AsrError> {
        self.pushes
            .pop_front()
            .ok_or_else(|| AsrError::Engine("unexpected call".into()))
    }

    fn finish(&mut self) -> Result<Vec<Event>, AsrError> {
        Ok(std::mem::take(&mut self.finish))
    }
}

fn session(pushes: Vec<Vec<Event>>, finish: Vec<Event>) -> AsrSession {
    let decoder = Script {
        pushes: pushes.into(),
        finish,
    };
    AsrSession::new(SessionId(7), Language::ZhHans, decoder, || 1234)
}

#[test]
fn a_long_uncommitted_stream_is_bounded_and_can_still_finish() {
    let mut stream = session((0..375).map(|_| Vec::new()).collect(), vec![]);
    for _ in 0..375 {
        stream.push(&[0.; 5120]).unwrap();
    }
    assert!(matches!(
        stream.push(&[0.]),
        Err(AsrError::Model(speech_models::ModelError::Limit(_)))
    ));
    let final_event = stream.finish().unwrap().pop().unwrap();
    assert_eq!(final_event.source_time_ns, 120_000_000_000);
}

fn word(text: &str, join: bool) -> Word {
    Word {
        text: text.into(),
        start: 0.01,
        end: 0.04,
        join,
    }
}

#[test]
fn partial_commit_eou_and_replacement_keep_the_submitted_snapshot() {
    let mut stream = session(
        vec![
            vec![Event::Partial {
                open: vec![word("你", true)],
                tail: vec![word("好", true)],
            }],
            vec![
                Event::Partial {
                    open: vec![word("您", true)],
                    tail: vec![word("好", true)],
                },
                Event::Eou { at: 0.08, p: 0.75 },
                Event::Commit {
                    words: vec![word("您", true), word("好", true)],
                },
                Event::Partial {
                    open: vec![word("Rust", false)],
                    tail: vec![word("lang", true)],
                },
            ],
        ],
        vec![
            Event::Commit {
                words: vec![word("Rust", false)],
            },
            Event::Replace {
                words: vec![word("您好", true), word("\n", true), word("Rust", true)],
            },
        ],
    );
    let first = stream.push(&[0.0; 640]).unwrap();
    assert_eq!(first[0].raw_text, "你好");
    assert_eq!(first[0].stable_text, "");
    assert_eq!(first[0].source_time_ns, 40_000_000);
    assert_eq!(first[0].observed_time_ns, 1234);
    let events = stream.push(&[0.0; 640]).unwrap();
    assert_eq!(events[0].raw_text, "您好");
    assert_eq!(events[1].revision, events[0].revision);
    assert_eq!(events[2].raw_text, "您好");
    assert_eq!(events[3].stable_text, "您好");
    assert_eq!(events[3].raw_text, "您好 Rustlang");
    assert_eq!(events[3].segment_id.0, 2);
    let submitted = stream.transcript().draft().submit();
    let end = stream.finish().unwrap();
    assert_eq!(end[0].stable_text, "您好 Rust");
    assert_eq!(end[1].raw_text, "您好\nRust");
    assert_eq!(submitted.text(), "您好 Rustlang");
    assert_eq!(end[2].kind, Event::Final);
    assert_eq!(end[2].revision, 6);
    assert_eq!(end[2].sequence, 8);
    let line = serde_json::to_string(&end[1]).unwrap();
    assert_eq!(line.lines().count(), 1);
    let parsed: serde_json::Value = serde_json::from_str(&line).unwrap();
    assert_eq!(parsed["type"], "replace");
    assert_eq!(parsed["words"][1]["join"], true);
    assert_eq!(parsed["words"][1]["start"], 0.01);
    assert_eq!(parsed["raw_text"], "您好\nRust");
    assert!(stream.finish().unwrap().is_empty());
    assert!(stream.cancel().unwrap().is_empty());
    assert!(stream.push(&[0.0]).is_err());
}

#[test]
fn pause_and_cancel_clear_the_draft_once_and_never_flush() {
    let mut stream = session(
        vec![vec![
            Event::Commit {
                words: vec![word("Done", false)],
            },
            Event::Partial {
                open: vec![],
                tail: vec![word("draft", false)],
            },
        ]],
        vec![Event::Commit {
            words: vec![word("late", false)],
        }],
    );
    stream.pause().unwrap();
    assert!(stream.push(&[0.0]).is_err());
    stream.resume().unwrap();
    assert!(stream.push(&[]).unwrap().is_empty());
    assert_eq!(stream.push(&[0.0]).unwrap()[1].raw_text, "Done draft");
    stream.pause().unwrap();
    let event = stream.cancel().unwrap().pop().unwrap();
    assert_eq!(event.kind, Event::Cancelled);
    assert_eq!(event.raw_text, "Done");
    assert!(stream.cancel().unwrap().is_empty());
    assert!(stream.finish().is_err());
    assert!(stream.resume().is_err());
    assert!(stream.push(&[0.0]).is_err());
}

#[test]
fn invalid_blocks_are_retryable_but_decoder_errors_end_the_stream() {
    let mut stream = session(vec![vec![], vec![]], vec![]);
    for bad in [f32::NAN, f32::INFINITY, -1.01] {
        assert!(stream.push(&[bad]).is_err());
    }
    let frame = |offset, discontinuity, rate| {
        AudioFrame::new(
            Pcm::F32(&[0.0]),
            rate,
            1,
            FramePosition {
                clock: ClockId(9),
                first_frame: offset,
                timestamp_ns: offset * 62_500,
                discontinuity,
            },
        )
        .unwrap()
    };
    assert!(stream.push_audio(frame(100, false, 8000)).is_err());
    stream.push_audio(frame(100, false, 16000)).unwrap();
    assert!(matches!(
        stream.push_audio(frame(100, false, 16000)),
        Err(AsrError::Stream(StreamError::OverlappingFrames))
    ));
    assert!(matches!(
        stream.push_audio(frame(102, false, 16000)),
        Err(AsrError::Stream(StreamError::MissingDiscontinuity))
    ));
    assert!(stream.push_audio(frame(102, true, 16000)).is_err());
    stream.push_audio(frame(101, false, 16000)).unwrap();
    assert!(matches!(
        stream.push_audio(frame(102, false, 16000)),
        Err(AsrError::Engine(_))
    ));
    assert!(stream.finish().is_err());
}

#[test]
fn bad_engine_metadata_is_terminal() {
    let mut stream = session(
        vec![vec![Event::Eou {
            at: 0.0,
            p: f32::NAN,
        }]],
        vec![],
    );
    assert!(matches!(stream.push(&[0.0]), Err(AsrError::Engine(_))));
    assert!(stream.push(&[0.0]).is_err());
    assert!(stream.finish().is_err());
}

#[test]
fn session_language_is_explicit() {
    assert_eq!(Language::default(), Language::ZhHans);
    assert_eq!("zh".parse::<Language>().unwrap(), Language::ZhHans);
    assert_eq!("zh-Hant".parse::<Language>().unwrap(), Language::ZhHant);
    assert_eq!("EN".parse::<Language>().unwrap(), Language::En);
    assert!("zh,en".parse::<Language>().is_err());
}
