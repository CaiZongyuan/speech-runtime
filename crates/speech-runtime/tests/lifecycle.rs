use speech_runtime::{
    Event, Policy, Receipt, RequestId, Scheduler, SegmentId, SessionId, SpeechError,
};

const X: SessionId = SessionId(1);
const Y: SessionId = SessionId(2);
const SEGMENT: SegmentId = SegmentId(1);

fn serial() -> Scheduler {
    Scheduler::new(1, 1, 2).unwrap()
}

#[test]
fn cancel_at_the_output_queue_before_a_delayed_engine_returns() {
    let mut model = serial();
    let ticket = model.submit(X, Policy::Queue).unwrap().ticket;
    let a = ticket.id();
    let mut sink = std::collections::VecDeque::new();
    for _ in 0..2 {
        let block = [0.25_f32; 240];
        let range = model.queue_pcm(a, SEGMENT, block.len() as u32).unwrap();
        sink.push_back((range, block));
    }
    let (first, samples) = sink.pop_front().unwrap();
    assert_eq!(model.report_render(first), Ok(Event::Rendered(first)));
    assert_eq!(samples.len(), 240);
    assert_eq!(
        model.cancel(a),
        [Event::Invalidated(a), Event::CutoffRequired(a)]
    );
    assert!(model.cancel(a).is_empty());
    assert!(ticket.is_cancelled());
    sink.retain(|(range, _)| range.request != a);
    assert!(sink.is_empty());
    assert_eq!(model.confirm_cutoff(a, true), Ok(Some(Event::Cancelled(a))));
    assert_eq!(model.confirm_cutoff(a, true), Ok(None));
    assert!(!ticket.is_released());

    let b = model.submit(X, Policy::Queue).unwrap();
    let next = b.ticket.id();
    assert_eq!(b.events, [Event::Queued(next)]);
    assert_eq!(model.accept_token(a), Err(SpeechError::Stale));
    assert_eq!(model.queue_pcm(a, SEGMENT, 240), Err(SpeechError::Stale));
    assert_eq!(
        model.queue_pcm(next, SEGMENT, 240),
        Err(SpeechError::InvalidState)
    );
    let waiter = std::thread::spawn(move || ticket.wait_released());
    assert_eq!(
        model.release(a).unwrap(),
        [Event::Released(a), Event::Started(next)]
    );
    waiter.join().unwrap().unwrap();
    let block = model.queue_pcm(next, SEGMENT, 240).unwrap();
    assert_eq!(block.first_frame, 0);
    assert_eq!(model.report_render(block), Ok(Event::Rendered(block)));
    assert_eq!(
        model.report_render(block),
        Ok(Event::DuplicateReceipt(block))
    );
    assert_eq!(model.release(next).unwrap(), [Event::Released(next)]);
}

#[test]
fn dropping_the_scheduler_wakes_waiters_without_claiming_an_engine_return() {
    let mut model = serial();
    let active = model.submit(X, Policy::Queue).unwrap().ticket;
    let pending = model.submit(Y, Policy::Queue).unwrap().ticket;
    drop(model);
    assert!(active.is_cancelled());
    assert_eq!(active.wait_released(), Err(SpeechError::SchedulerClosed));
    assert!(pending.is_cancelled());
    assert_eq!(pending.wait_released(), Ok(()));
}

#[test]
fn release_before_cutoff_preserves_the_pending_ack_and_the_next_session() {
    let mut model = serial();
    let ticket = model.submit(X, Policy::Queue).unwrap().ticket;
    let a = ticket.id();
    let receipt = model.queue_pcm(a, SEGMENT, 8).unwrap();
    model.cancel(a);
    assert_eq!(model.release(a).unwrap(), [Event::Released(a)]);
    assert!(ticket.is_released());
    let b = model.submit(Y, Policy::Reject).unwrap().ticket;
    // The last pre-cutoff receipt can arrive after the engine has exited.
    assert_eq!(model.report_render(receipt), Ok(Event::Rendered(receipt)));
    assert_eq!(model.confirm_cutoff(a, true), Ok(Some(Event::Cancelled(a))));
    assert_eq!(model.confirm_cutoff(a, true), Ok(None));
    assert!(!b.is_cancelled());
}

#[test]
fn a_queued_request_can_be_cancelled_without_consuming_an_engine_slot() {
    let mut model = serial();
    let a = model.submit(X, Policy::Queue).unwrap().ticket.id();
    assert_eq!(
        model.submit(Y, Policy::Reject).unwrap_err(),
        SpeechError::Busy
    );
    let b = model.submit(Y, Policy::Queue).unwrap().ticket;
    assert_eq!(
        model.submit(Y, Policy::Queue).unwrap_err(),
        SpeechError::Busy
    );
    assert_eq!(
        model.cancel(b.id()),
        [
            Event::Invalidated(b.id()),
            Event::Cancelled(b.id()),
            Event::Released(b.id())
        ]
    );
    assert!(b.is_released());
    let c = model.submit(Y, Policy::Queue).unwrap().ticket.id();
    assert_eq!(
        model.release(a).unwrap(),
        [Event::Released(a), Event::Started(c)]
    );
}

#[test]
fn replacement_is_atomic_and_scoped_to_one_session() {
    let mut model = serial();
    let a = model.submit(X, Policy::Queue).unwrap().ticket;
    let b = model.submit(Y, Policy::Queue).unwrap().ticket;
    assert_eq!(
        model.submit(X, Policy::Replace).unwrap_err(),
        SpeechError::Busy
    );
    assert!(!a.is_cancelled());
    assert!(!b.is_cancelled());
    let c = model.submit(Y, Policy::Replace).unwrap();
    assert!(b.is_cancelled());
    assert!(!a.is_cancelled());
    assert_eq!(model.waiting(), 1);
    assert_eq!(
        model.release(a.id()).unwrap(),
        [Event::Released(a.id()), Event::Started(c.ticket.id())]
    );
}

#[test]
fn replacing_an_active_reply_waits_for_engine_exit_and_handles_output_fault() {
    let mut model = serial();
    let a = model.submit(X, Policy::Queue).unwrap().ticket;
    let id = a.id();
    model.queue_pcm(id, SEGMENT, 240).unwrap();
    let b = model.submit(X, Policy::Replace).unwrap();
    assert_eq!(
        b.events,
        [
            Event::Invalidated(id),
            Event::CutoffRequired(id),
            Event::Queued(b.ticket.id())
        ]
    );
    assert_eq!(
        model.confirm_cutoff(id, false),
        Ok(Some(Event::OutputFault(id)))
    );
    assert_eq!(model.confirm_cutoff(id, true), Ok(None));
    assert!(!a.is_released());
    assert_eq!(
        model.release(id).unwrap().last(),
        Some(&Event::Started(b.ticket.id()))
    );
}

#[test]
fn pending_receipts_are_bounded_and_partial_receipts_preserve_offsets() {
    let mut model = serial();
    let a = model.submit(X, Policy::Queue).unwrap().ticket.id();
    let first = model.queue_pcm(a, SEGMENT, 240).unwrap();
    let next = model.queue_pcm(a, SegmentId(2), 240).unwrap();
    assert_eq!(
        model.queue_pcm(a, SEGMENT, 1),
        Err(SpeechError::Backpressure)
    );
    assert_eq!(model.report_render(next), Err(SpeechError::InvalidRange));
    assert_eq!(
        model.report_render(Receipt {
            segment: SegmentId(2),
            ..first
        }),
        Err(SpeechError::InvalidRange)
    );
    let prefix = Receipt {
        frames: 100,
        ..first
    };
    model.report_render(prefix).unwrap();
    assert_eq!(model.report_render(first), Err(SpeechError::InvalidRange));
    model
        .report_render(Receipt {
            first_frame: 100,
            frames: 140,
            ..first
        })
        .unwrap();
    let third = model.queue_pcm(a, SegmentId(3), 1).unwrap();
    assert_eq!(third.first_frame, 480);
    assert_eq!(
        model.accept_token(RequestId::new(Y.0, a.generation.0)),
        Err(SpeechError::Stale)
    );
    model.release(a).unwrap();
    model.report_render(next).unwrap();
    model.report_render(third).unwrap();
}
