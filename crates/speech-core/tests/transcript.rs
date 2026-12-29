use speech_core::{RevisionError, SessionId, Transcript, TranscriptUpdate::*};

#[test]
fn replacing_the_tail_or_whole_session_preserves_accepted_wording() {
    let id = SessionId(1);
    let mut raw = Transcript::new(id, 128);
    raw.apply(id, 1, Partial("请使用 R")).unwrap();
    raw.apply(
        id,
        2,
        Commit {
            append: "请使用 ",
            provisional: "Re",
        },
    )
    .unwrap();
    raw.apply(id, 3, Partial("React")).unwrap();
    assert_eq!((raw.stable(), raw.provisional()), ("请使用 ", "React"));
    let mut draft = raw.draft();
    draft.text.push_str(" 19");
    raw.apply(
        id,
        4,
        Commit {
            append: "React",
            provisional: " 和 Rust",
        },
    )
    .unwrap();
    let submitted = draft.submit();
    raw.apply(id, 5, Replace("请使用 React 和 Rust。")).unwrap();
    assert_eq!(submitted.session(), id);
    assert_eq!(submitted.source_revision(), 3);
    assert_eq!(submitted.text(), "请使用 React 19");
    assert_eq!(raw.stable(), "请使用 React 和 Rust。");
    assert!(raw.provisional().is_empty());
}

#[test]
fn rejected_updates_leave_the_revision_and_text_available_for_retry() {
    let id = SessionId(2);
    let mut raw = Transcript::new(id, 6);
    raw.apply(id, 1, Partial("你好")).unwrap();
    assert_eq!(
        raw.apply(id, 1, Replace("")),
        Err(RevisionError::OutOfOrder)
    );
    assert_eq!(
        raw.apply(id, 3, Partial("hi")),
        Err(RevisionError::OutOfOrder)
    );
    assert_eq!(
        raw.apply(SessionId(1), 2, Partial("!")),
        Err(RevisionError::WrongSession)
    );
    assert_eq!(
        raw.apply(id, 2, Replace("你好!")),
        Err(RevisionError::TextLimit)
    );
    assert_eq!(raw.revision(), 1);
    assert_eq!(raw.provisional(), "你好");
    raw.apply(id, 2, Replace("Hello")).unwrap();
    assert_eq!(raw.stable(), "Hello");
}
