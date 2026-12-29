use speech_runtime::{
    Event, Policy, Receipt, RequestId, Scheduler, SegmentId, SessionId, SpeechError, Ticket,
    tts::GeneratedWord, words::WordPlayback,
};

fn start() -> (Scheduler, Ticket, WordPlayback) {
    let mut scheduler = Scheduler::new(1, 0, 4).unwrap();
    let ticket = scheduler
        .submit(SessionId(1), Policy::Queue)
        .unwrap()
        .ticket;
    let playback = WordPlayback::new(ticket.clone());
    (scheduler, ticket, playback)
}

fn word(segment: u64, index: u32, end_s: f64) -> GeneratedWord {
    GeneratedWord {
        request: RequestId::new(1, 1),
        segment: SegmentId(segment),
        index,
        text: "speech".into(),
        start_s: 0.,
        end_s,
    }
}

#[test]
fn late_timings_and_partial_receipts_share_the_same_segment_clock() {
    let (mut scheduler, ticket, mut words) = start();
    let first = scheduler.queue_pcm(ticket.id(), SegmentId(1), 240).unwrap();
    let next = scheduler.queue_pcm(ticket.id(), SegmentId(2), 240).unwrap();
    let rendered = scheduler.report_render(first).unwrap();
    assert!(words.observe(rendered).unwrap().is_empty());
    assert_eq!(
        words.generated(&word(1, 0, 0.01)).unwrap()[0].rendered_end_frame,
        Some(240)
    );
    assert!(words.generated(&word(1, 1, 0.02)).unwrap().is_empty());
    assert!(words.generated(&word(2, 0, 0.005)).unwrap().is_empty());
    scheduler.release(ticket.id()).unwrap();
    let prefix = Receipt {
        frames: 119,
        ..next
    };
    let incomplete = words
        .observe(scheduler.report_render(prefix).unwrap())
        .unwrap();
    assert_eq!(incomplete.len(), 1);
    assert_eq!(incomplete[0].segment, SegmentId(1));
    assert_eq!(incomplete[0].rendered_end_frame, None);
    assert!(
        words
            .observe(scheduler.report_render(prefix).unwrap())
            .unwrap()
            .is_empty()
    );
    let tail = Receipt {
        first_frame: 359,
        frames: 121,
        ..next
    };
    let done = words
        .observe(scheduler.report_render(tail).unwrap())
        .unwrap();
    assert_eq!(done.len(), 1);
    assert_eq!(done[0].segment, SegmentId(2));
    assert_eq!(done[0].rendered_end_frame, Some(360));
    assert!(words.finish().is_empty());
    assert!(scheduler.is_idle());
}

#[test]
fn a_cancelled_generation_can_still_confirm_its_last_submitted_prefix() {
    let (mut scheduler, ticket, mut words) = start();
    for index in 0..2 {
        words
            .generated(&word(1, index, f64::from(index + 1) * 0.005))
            .unwrap();
    }
    let receipt = scheduler.queue_pcm(ticket.id(), SegmentId(1), 240).unwrap();
    for event in scheduler.cancel(ticket.id()) {
        assert!(words.observe(event).unwrap().is_empty());
    }
    assert_eq!(words.generated(&word(1, 2, 0.015)), Err(SpeechError::Stale));
    let prefix = scheduler
        .report_render(Receipt {
            frames: 120,
            ..receipt
        })
        .unwrap();
    assert_eq!(
        words.observe(prefix).unwrap()[0].rendered_end_frame,
        Some(120)
    );
    let cutoff = scheduler
        .confirm_cutoff(ticket.id(), true)
        .unwrap()
        .unwrap();
    let rest = words.observe(cutoff).unwrap();
    assert_eq!(rest.len(), 1);
    assert_eq!(rest[0].index, 1);
    assert_eq!(rest[0].rendered_end_frame, None);
    assert_eq!(
        words.observe(Event::Rendered(receipt)),
        Err(SpeechError::Stale)
    );
    assert!(words.finish().is_empty());
}

#[test]
fn rejected_marks_and_receipt_gaps_leave_state_retryable() {
    let (mut scheduler, ticket, mut words) = start();
    assert_eq!(
        words.generated(&word(1, 0, f64::NAN)),
        Err(SpeechError::InvalidRange)
    );
    assert_eq!(
        words.generated(&word(1, 1, 0.01)),
        Err(SpeechError::InvalidRange)
    );
    let mut stale = word(1, 0, 0.01);
    stale.request = RequestId::new(2, 1);
    assert_eq!(words.generated(&stale), Err(SpeechError::Stale));
    let limit = WordPlayback::CAPACITY as u32;
    for index in 0..limit {
        assert!(words.generated(&word(1, index, 0.01)).unwrap().is_empty());
    }
    let extra = word(1, limit, 0.02);
    assert_eq!(words.generated(&extra), Err(SpeechError::Backpressure));
    let block = scheduler.queue_pcm(ticket.id(), SegmentId(1), 240).unwrap();
    let gap = Receipt {
        first_frame: 10,
        ..block
    };
    assert_eq!(
        words.observe(Event::Rendered(gap)),
        Err(SpeechError::InvalidRange)
    );
    let updates = words
        .observe(scheduler.report_render(block).unwrap())
        .unwrap();
    assert_eq!(updates.len(), WordPlayback::CAPACITY);
    assert!(words.generated(&extra).unwrap().is_empty());
    let last = words.finish();
    assert_eq!(last.len(), 1);
    assert_eq!(last[0].rendered_end_frame, None);
}
