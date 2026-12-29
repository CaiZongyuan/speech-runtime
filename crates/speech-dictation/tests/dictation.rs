use speech_core::{RevisionError, SessionId, TranscriptUpdate::*};
use speech_dictation::{
    ComposeProvider, Dictation, Dictionary, Error, HISTORY_LIMIT, MAX_PROTECTED_SPANS,
    MAX_TEXT_BYTES, Mode, PreviewKind, State,
};

const ID: SessionId = SessionId(17);

#[test]
fn late_recognition_preserves_user_wording_and_updates_the_untouched_clause() -> Result<(), Error> {
    let words = Dictionary::default();
    let mut d = Dictation::new(ID, Mode::default(), &words, None)?;
    d.apply(ID, 1, Partial("使用 R"))?;
    d.apply(
        ID,
        2,
        Commit {
            append: "使用 ",
            provisional: "React",
        },
    )?;
    let start = d.text().find("React").unwrap();
    d.edit(d.revision(), start..start + 5, "React 19")?;
    d.apply(
        ID,
        3,
        Commit {
            append: "React，",
            provisional: "打开旧文件。",
        },
    )?;
    assert_eq!(d.raw().stable(), "使用 React，");
    assert_eq!(d.raw().provisional(), "打开旧文件。");
    assert_eq!(d.text(), "使用 React 19，打开旧文件。");

    let update = d.apply(ID, 4, Replace("使用 Vue，保存新文件。"))?;
    assert_eq!(d.raw().stable(), "使用 Vue，保存新文件。");
    assert!(d.raw().provisional().is_empty());
    assert_eq!(d.text(), "使用 React 19，保存新文件。");
    assert_eq!(update.suggestions.len(), 1);
    let proposal = &update.suggestions[0];
    assert_eq!(proposal.kind(), PreviewKind::Conflict);
    assert_eq!(proposal.before(), "React 19");
    assert_eq!(proposal.replacement(), "Vue");
    assert_eq!(&d.text()[proposal.range()], "React 19");

    d.undo(update.draft_revision)?;
    assert_eq!(d.text(), "使用 Vue，保存新文件。");
    d.redo(d.revision())?;
    assert_eq!(d.text(), "使用 React 19，保存新文件。");
    assert_eq!(d.accept(proposal), Err(Error::StaleRevision));
    let fresh = d.suggestions().pop().unwrap();
    d.accept(&fresh)?;
    assert_eq!(d.text(), "使用 Vue，保存新文件。");
    assert!(d.suggestions().is_empty());
    assert_eq!(d.accept(&fresh), Err(Error::StaleRevision));
    d.undo(d.revision())?;
    assert_eq!(d.text(), "使用 React 19，保存新文件。");

    let revision = d.revision();
    let pending = d.suggestions().pop().unwrap();
    let submitted = d.submit(revision)?;
    assert_eq!(d.accept(&pending), Err(Error::StaleRevision));
    assert!(matches!(d.submit(revision), Err(Error::AlreadySubmitted)));
    assert_eq!(submitted.session(), ID);
    assert_eq!(submitted.source_revision(), 4);
    let late = d.apply(ID, 5, Replace("改用 Svelte，删除文件。"))?;
    assert_eq!(d.revision(), revision);
    assert_eq!(d.text(), submitted.text());
    assert_eq!(late.suggestions.len(), 1);
    let correction = &late.suggestions[0];
    assert_eq!(correction.kind(), PreviewKind::Submitted);
    assert_eq!(correction.before(), submitted.text());
    d.accept(correction)?;
    assert_eq!(d.text(), "改用 Svelte，删除文件。");
    d.undo(d.revision())?;
    assert_eq!(d.text(), submitted.text());
    d.redo(d.revision())?;
    let revised = d.submit(d.revision())?;
    assert_eq!(revised.source_revision(), 5);
    assert_eq!(revised.text(), "改用 Svelte，删除文件。");
    assert_eq!(submitted.text(), "使用 React 19，保存新文件。");
    Ok(())
}

#[test]
fn typing_a_version_suffix_protects_the_word_across_partial_and_full_changes() -> Result<(), Error>
{
    let words = Dictionary::default();
    let mut d = Dictation::new(ID, Mode::Verbatim, &words, None)?;
    d.apply(ID, 1, Partial("React，旧"))?;
    d.edit(d.revision(), 5..5, " 19")?;
    let update = d.apply(ID, 2, Partial("React 18，新"))?;
    assert_eq!(d.text(), "React 19，新");
    assert_eq!(update.suggestions[0].replacement(), "React 18");
    let next = d.apply(ID, 3, Replace("Vue，替换完成"))?;
    assert_eq!(d.text(), "React 19，替换完成");
    assert_eq!(next.suggestions[0].replacement(), "Vue");
    assert_eq!(d.accept(&update.suggestions[0]), Err(Error::StaleRevision));
    d.undo(d.revision())?;
    d.apply(ID, 4, Replace("Vue，继续"))?;
    d.redo(d.revision())?;
    assert_eq!(d.text(), "React 19，继续");
    Ok(())
}

#[test]
fn disjoint_edits_deletion_and_insertions_rebase_across_utf8_prefix_changes() -> Result<(), Error> {
    let words = Dictionary::default();
    let mut d = Dictation::new(ID, Mode::Verbatim, &words, None)?;
    d.apply(ID, 1, Partial("甲，乙，丙，丁"))?;
    let initial = d.revision();
    assert_eq!(d.edit(initial, 1..3, ""), Err(Error::InvalidRange));
    assert_eq!(d.edit(initial, 3..usize::MAX, ""), Err(Error::InvalidRange));
    d.edit(initial, 6..9, "🦀 Rust")?;
    assert_eq!(d.edit(initial, 0..0, ""), Err(Error::StaleRevision));
    assert!(matches!(d.submit(initial), Err(Error::StaleRevision)));
    let at = d.text().find('丙').unwrap();
    d.edit(d.revision(), at..at + 3, "")?;
    let result = d.apply(ID, 2, Replace("新前言，梯，群，末尾"))?;
    assert_eq!(d.text(), "新前言，🦀 Rust，，末尾");
    assert_eq!(result.suggestions.len(), 2);
    assert_eq!(result.suggestions[0].replacement(), "梯");
    assert_eq!(result.suggestions[1].before(), "");
    d.accept(&result.suggestions[1])?;
    assert_eq!(d.text(), "新前言，🦀 Rust，群，末尾");
    let start = d.text().find("Rust").unwrap();
    d.edit(d.revision(), start..start + 4, "Rust 2024")?;
    d.apply(ID, 3, Replace("前言，阶，群，再见"))?;
    assert_eq!(d.text(), "前言，🦀 Rust 2024，群，再见");
    assert_eq!(d.suggestions()[0].before(), "🦀 Rust 2024");
    Ok(())
}

#[test]
fn accepting_a_deleted_span_resolves_the_caret_once() -> Result<(), Error> {
    let words = Dictionary::default();
    let mut d = Dictation::new(ID, Mode::Verbatim, &words, None)?;
    d.apply(ID, 1, Partial("A甲乙，后文"))?;
    d.edit(d.revision(), 1..4, "")?;
    d.edit(d.revision(), 1..4, "")?;
    let update = d.apply(ID, 2, Replace("A丙丁，新后文"))?;
    assert_eq!(d.text(), "A，新后文");
    assert_eq!(update.suggestions.len(), 1);
    d.accept(&update.suggestions[0])?;
    assert_eq!(d.text(), "A丙丁，新后文");
    assert!(d.suggestions().is_empty());
    Ok(())
}

#[test]
fn oversized_diff_preserves_intersecting_edits_as_one_reviewable_change() -> Result<(), Error> {
    let words = Dictionary::default();
    let mut d = Dictation::new(ID, Mode::Verbatim, &words, None)?;
    d.apply(ID, 1, Partial(&"甲".repeat(1024)))?;
    d.edit(d.revision(), 3..6, "保留")?;
    let before = d.text().to_owned();
    let after = "乙".repeat(1024);
    let update = d.apply(ID, 2, Replace(&after))?;
    assert_eq!(d.text(), before);
    assert_eq!(update.suggestions[0].before(), before);
    assert_eq!(update.suggestions[0].replacement(), after);
    assert_eq!(update.suggestions[0].changes().len(), 1);
    d.accept(&update.suggestions[0])?;
    assert_eq!(d.text(), after);
    Ok(())
}

#[test]
fn duplicate_gap_wrong_session_overload_and_lifecycle_are_retry_safe() -> Result<(), Error> {
    let words = Dictionary::default();
    let oversized = "!".repeat(MAX_TEXT_BYTES + 1);
    for id in [SessionId(1), SessionId(2)] {
        let mut d = Dictation::new(id, Mode::default(), &words, None)?;
        d.apply(
            id,
            1,
            Commit {
                append: "甲",
                provisional: "乙",
            },
        )?;
        let revision = d.revision();
        for index in [0, 1, 3] {
            assert_eq!(
                d.apply(
                    id,
                    index,
                    Commit {
                        append: "甲",
                        provisional: "乙"
                    }
                ),
                Err(Error::Recognition(RevisionError::OutOfOrder))
            );
        }
        assert_eq!(
            d.apply(ID, 2, Replace("stale")),
            Err(Error::Recognition(RevisionError::WrongSession))
        );
        assert_eq!(
            d.apply(id, 2, Partial(&oversized)),
            Err(Error::Recognition(RevisionError::TextLimit))
        );
        assert_eq!(d.edit(revision, 0..0, &oversized), Err(Error::TextLimit));
        d.pause()?;
        d.pause()?;
        assert_eq!(
            d.apply(id, 2, Partial("丙")),
            Err(Error::InvalidState(State::Paused))
        );
        assert_eq!(
            (d.raw().revision(), d.revision(), d.text()),
            (1, revision, "甲乙")
        );
        d.resume()?;
        d.resume()?;
        d.apply(id, 2, Partial("丙"))?;
        d.apply(
            id,
            3,
            Commit {
                append: "丙",
                provisional: "",
            },
        )?;
        assert_eq!(d.text(), "甲丙");
        assert_eq!(d.raw().stable(), "甲丙");
        d.finish()?;
        d.finish()?;
        assert_eq!(
            d.apply(id, 4, Replace("晚")),
            Err(Error::InvalidState(State::Finished))
        );
        assert_eq!(d.resume(), Err(Error::InvalidState(State::Finished)));
        d.edit(d.revision(), 0..3, "终")?;
        let receipt = d.submit(d.revision())?;
        assert_eq!(receipt.text(), "终丙");
    }
    let mut d = Dictation::new(ID, Mode::Clean, &words, None)?;
    d.apply(ID, 1, Partial("原文"))?;
    d.pause()?;
    d.cancel()?;
    d.cancel()?;
    let cancelled = Error::InvalidState(State::Cancelled);
    assert_eq!(d.apply(ID, 2, Replace("晚")), Err(cancelled));
    assert_eq!(d.resume(), Err(cancelled));
    assert_eq!(d.finish(), Err(cancelled));
    assert_eq!(d.undo(d.revision()), Err(cancelled));
    assert_eq!(d.edit(d.revision(), 0..0, "晚"), Err(cancelled));
    assert_eq!(d.submit(d.revision()).err(), Some(cancelled));
    assert_eq!(d.raw().stable(), "");
    assert_eq!(d.text(), "原文");
    Ok(())
}

struct Provider(Result<String, ()>);
impl ComposeProvider for Provider {
    type Error = ();
    fn compose(&mut self, draft: &str) -> Result<String, ()> {
        assert_eq!(draft, "请使用 Rust。");
        self.0.clone()
    }
}

#[test]
fn compose_is_explicit_fallible_and_bound_to_both_revisions_and_the_session() -> Result<(), Error> {
    let words = Dictionary::default();
    let mut d = Dictation::new(ID, Mode::Clean, &words, None)?;
    d.apply(ID, 1, Partial("嗯，请使用 Rust。"))?;
    let version = d.revision();
    assert_eq!(
        d.compose(version, &mut Provider(Err(()))),
        Err(Error::CompositionFailed)
    );
    assert_eq!(
        d.compose(version, &mut Provider(Ok("  ".into()))),
        Err(Error::CompositionFailed)
    );
    assert_eq!(
        d.compose(version, &mut Provider(Ok("a".repeat(MAX_TEXT_BYTES + 1)))),
        Err(Error::TextLimit)
    );
    let mut provider = Provider(Ok("请改用 Rust。".into()));
    let preview = d.compose(version, &mut provider)?;
    assert_eq!(preview.kind(), PreviewKind::Compose);
    assert_eq!(preview.before(), "请使用 Rust。");
    assert_eq!(preview.replacement(), "请改用 Rust。");
    let changes = preview.changes();
    assert_eq!(changes.len(), 1);
    assert_eq!(&preview.before()[changes[0].old.clone()], "使");
    assert_eq!(&preview.replacement()[changes[0].new.clone()], "改");
    assert_eq!(d.text(), preview.before());
    assert_eq!(d.revision(), version);
    let mut other = Dictation::new(SessionId(2), Mode::Clean, &words, None)?;
    other.apply(SessionId(2), 1, Partial("请使用 Rust。"))?;
    assert_eq!(other.accept(&preview), Err(Error::StaleRevision));
    d.apply(ID, 2, Replace("请使用 Rust。"))?;
    assert_eq!(d.accept(&preview), Err(Error::StaleRevision));
    drop(d.compose(version, &mut provider)?);
    assert_eq!(d.text(), "请使用 Rust。");
    let fresh = d.compose(version, &mut provider)?;
    d.accept(&fresh)?;
    assert_eq!(d.text(), "请改用 Rust。");
    assert_eq!(d.raw().stable(), "请使用 Rust。");
    d.undo(d.revision())?;
    assert_eq!(d.text(), "请使用 Rust。");
    d.edit(d.revision(), 0..3, "麻烦")?;
    assert_eq!(d.redo(d.revision()), Err(Error::NoHistory));
    Ok(())
}

#[test]
fn bounded_history_protection_and_merge_pressure_keep_prior_text() -> Result<(), Error> {
    let words = Dictionary::default();
    let mut d = Dictation::new(ID, Mode::Clean, &words, None)?;
    let initial = "字".repeat(MAX_PROTECTED_SPANS + 1);
    d.apply(ID, 1, Replace(&initial))?;
    for i in 0..MAX_PROTECTED_SPANS {
        d.edit(d.revision(), 3 * i..3 * i + 3, "改")?;
    }
    let revision = d.revision();
    assert_eq!(
        d.edit(revision, initial.len() - 3..initial.len(), "末"),
        Err(Error::SpanLimit)
    );
    assert_eq!(d.protected_ranges().count(), MAX_PROTECTED_SPANS);
    assert_eq!(d.revision(), revision);
    for _ in 0..HISTORY_LIMIT {
        d.undo(d.revision())?;
    }
    assert_eq!(d.undo(d.revision()), Err(Error::NoHistory));
    let mut d = Dictation::new(ID, Mode::Verbatim, &words, None)?;
    d.apply(ID, 1, Partial("A"))?;
    let long = "x".repeat(MAX_TEXT_BYTES);
    d.edit(d.revision(), 0..1, &long)?;
    let update = d.apply(ID, 2, Partial("A!"))?;
    assert_eq!(d.text(), long);
    assert_eq!(update.suggestions[0].replacement(), "A!");
    d.accept(&update.suggestions[0])?;
    assert_eq!(d.text(), "A!");
    Ok(())
}
