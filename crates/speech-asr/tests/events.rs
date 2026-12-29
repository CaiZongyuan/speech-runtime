#![cfg(feature = "async-events")]

use speech_asr::{AsrDecoder, AsrError, AsrEventKind, AsrSession, DeliveryError, Language, Word};
use speech_core::SessionId;
use std::{
    future::Future,
    pin::pin,
    sync::{
        Arc,
        atomic::{AtomicBool, Ordering},
    },
    task::{Context, Poll, Wake, Waker},
};

struct Decoder;
impl AsrDecoder for Decoder {
    fn push(&mut self, _: &[f32]) -> Result<Vec<AsrEventKind>, AsrError> {
        let word = Word {
            text: "你好".to_owned(),
            start: 0.0,
            end: 0.01,
            join: true,
        };
        Ok(vec![
            AsrEventKind::Partial {
                open: vec![word.clone()],
                tail: vec![],
            },
            AsrEventKind::Commit { words: vec![word] },
        ])
    }
    fn finish(&mut self) -> Result<Vec<AsrEventKind>, AsrError> {
        Ok(vec![])
    }
}
fn session() -> AsrSession {
    AsrSession::new(SessionId(9), Language::ZhHans, Decoder, || 1)
}

#[test]
fn a_full_queue_rejects_before_consumption_and_keeps_space_for_finish() {
    let (mut driver, mut events) = session().into_event_stream().unwrap();
    assert!(events.try_next_event().is_pending());
    driver.push(&[0.; 160]).unwrap();
    assert!(matches!(
        driver.push(&[0.; 160]),
        Err(DeliveryError::Backpressure)
    ));
    let Poll::Ready(Ok(Some(first))) = events.try_next_event() else {
        panic!("missing first event")
    };
    assert_eq!(first.sequence, 1);
    driver.push(&[0.; 160]).unwrap();
    driver.finish().unwrap();
    driver.finish().unwrap();
    for expected in 2..=5 {
        let Poll::Ready(Ok(Some(event))) = events.try_next_event() else {
            panic!("lost revision")
        };
        assert_eq!(event.sequence, expected);
        if expected == 5 {
            assert_eq!(event.kind, AsrEventKind::Final);
            assert_eq!(event.source_time_ns, 20_000_000);
        }
    }
    assert!(matches!(events.try_next_event(), Poll::Ready(Ok(None))));
}

#[derive(Default)]
struct Flag(AtomicBool);
impl Wake for Flag {
    fn wake(self: Arc<Self>) {
        self.0.store(true, Ordering::Release);
    }
}

#[test]
fn cancellation_wakes_the_async_reader_and_remaining_events_drain_once() {
    let (mut driver, mut events) = session().into_event_stream().unwrap();
    let flag = Arc::new(Flag::default());
    let waker = Waker::from(flag.clone());
    let mut context = Context::from_waker(&waker);
    {
        let mut next = pin!(events.next_event());
        assert!(next.as_mut().poll(&mut context).is_pending());
        driver.push(&[0.; 160]).unwrap();
        assert!(flag.0.load(Ordering::Acquire));
        driver.cancel().unwrap();
        driver.cancel().unwrap();
        let Poll::Ready(Ok(Some(first))) = next.as_mut().poll(&mut context) else {
            panic!("missing active event")
        };
        assert_eq!(first.sequence, 1);
    }
    let Poll::Ready(Ok(Some(second))) = events.try_next_event() else {
        panic!("missing commit")
    };
    assert_eq!(second.sequence, 2);
    let Poll::Ready(Ok(Some(end))) = pin!(events.next_event()).poll(&mut context) else {
        panic!("missing cancellation")
    };
    assert_eq!(end.kind, AsrEventKind::Cancelled);
    assert_eq!(end.sequence, 3);
    assert!(matches!(events.try_next_event(), Poll::Ready(Ok(None))));
}

#[test]
fn dropping_either_side_signals_shutdown_without_a_false_final() {
    let (driver, mut events) = session().into_event_stream().unwrap();
    drop(driver);
    assert!(matches!(
        events.try_next_event(),
        Poll::Ready(Err(DeliveryError::Abandoned))
    ));
    let (mut driver, events) = session().into_event_stream().unwrap();
    drop(events);
    assert!(matches!(
        driver.push(&[0.; 160]),
        Err(DeliveryError::Closed)
    ));
}

#[test]
fn the_reader_gets_a_terminal_decoder_failure_after_queued_events() {
    struct FailingFlush;
    impl AsrDecoder for FailingFlush {
        fn push(&mut self, samples: &[f32]) -> Result<Vec<AsrEventKind>, AsrError> {
            Decoder.push(samples)
        }
        fn finish(&mut self) -> Result<Vec<AsrEventKind>, AsrError> {
            Err(AsrError::Engine("flush failed".into()))
        }
    }

    let session = AsrSession::new(SessionId(10), Language::ZhHans, FailingFlush, || 1);
    let (mut driver, mut events) = session.into_event_stream().unwrap();
    assert!(matches!(
        driver.push(&[f32::NAN]),
        Err(DeliveryError::Recognition(AsrError::Invalid(_)))
    ));
    assert!(events.try_next_event().is_pending());
    driver.push(&[0.; 160]).unwrap();
    assert!(matches!(
        driver.finish(),
        Err(DeliveryError::Recognition(AsrError::Engine(message))) if message == "flush failed"
    ));
    std::thread::spawn(move || {
        for sequence in 1..=2 {
            let Poll::Ready(Ok(Some(event))) = events.try_next_event() else {
                panic!("missing queued event")
            };
            assert_eq!(event.sequence, sequence);
        }
        assert!(matches!(
            events.try_next_event(),
            Poll::Ready(Err(DeliveryError::Recognition(AsrError::Engine(message))))
                if message == "flush failed"
        ));
        assert!(matches!(events.try_next_event(), Poll::Ready(Ok(None))));
    })
    .join()
    .unwrap();
}
