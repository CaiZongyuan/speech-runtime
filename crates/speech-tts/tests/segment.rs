use speech_core::SegmentId;
use speech_tts::{Boundary, Segmenter, TtsError};

fn segments(deltas: &[&str]) -> Vec<String> {
    let mut s = Segmenter::default();
    let mut result = Vec::new();
    for delta in deltas {
        result.extend(s.push(delta, 0).unwrap());
    }
    result.extend(s.finish());
    assert!(s.finish().is_none());
    assert!(matches!(s.push("late", 1), Err(TtsError::Closed)));
    for (i, segment) in result.iter().enumerate() {
        assert_eq!(segment.id, SegmentId(i as u64 + 1));
    }
    result.into_iter().map(|s| s.text).collect()
}

#[test]
fn segments_consistently_at_every_token_split() {
    let cases: &[(&str, &[&str])] = &[
        ("好呀！！没问题。", &["好呀！", "没问题。"]),
        ("你好！😊\n继续。", &["你好！", "继续。"]),
        ("你好！\n---\n继续。", &["你好！", "继续。"]),
        ("😊你好！\n---继续。", &["😊你好！", "---继续。"]),
        ("... , : ，；？！\n**👩🏽‍💻**", &[]),
        ("！", &[]),
        ("😊", &[]),
        ("   \r\n", &[]),
        (
            "**café**，C++！٣。𠮷👋",
            &["**café**，", "C++！", "٣。", "𠮷👋"],
        ),
        (
            "先说 hello，再读 API。好了吗？好了！",
            &["先说 hello，", "再读 API。", "好了吗？", "好了！"],
        ),
        (
            "Dr. A. Wu paid 1,234.50. Next, try U.S.A. or e.g. v2.1!",
            &[
                "Dr. A. Wu paid 1,234.50.",
                "Next,",
                "try U.S.A. or e.g. v2.1!",
            ],
        ),
        (
            "Use `foo.bar(1, 2); a?`: done.\r\nOK",
            &["Use `foo.bar(1, 2); a?`:", "done.", "OK"],
        ),
        (
            "代码：```rs\nlet a = `!`;\n```。完成。",
            &["代码：", "```rs\nlet a = `!`;\n```。", "完成。"],
        ),
        (
            "Time 09:30; see std::io and https://example.org. Bye",
            &["Time 09:30;", "see std::io and https://example.org.", "Bye"],
        ),
    ];
    for &(text, expected) in cases {
        for (offset, _) in text.char_indices() {
            assert_eq!(segments(&[&text[..offset], &text[offset..]]), expected);
        }
        let tokens = text
            .char_indices()
            .map(|(i, c)| &text[i..i + c.len_utf8()])
            .collect::<Vec<_>>();
        assert_eq!(segments(&tokens), expected);
    }
}

#[test]
fn live_first_phrase_uses_a_shorter_budget_without_splitting_identifiers() {
    let mut s = Segmenter::live();
    assert!(s.push("这是一个没有标点的完整短句", 20).unwrap().is_empty());
    assert!(s.push("", 199).unwrap().is_empty());
    let first = s.push("接下来还有一句话", 200).unwrap();
    assert_eq!(first[0].text, "这是一个没有标点的完整短句");
    assert_eq!(first[0].reason, Boundary::Timeout);
    assert!(s.push("", 380).unwrap().is_empty());
    assert_eq!(s.push("", 700).unwrap()[0].text, "接下来还有一句话");
    let mut english = Segmenter::live();
    english.push("Call getUser", 0).unwrap();
    assert!(english.push("ID ", 180).unwrap().is_empty());
    assert_eq!(english.push("now", 190).unwrap()[0].text, "Call getUserID");
}

#[test]
fn skipped_timeout_and_tail_do_not_repeat_or_renumber_speech() {
    let mut s = Segmenter::new(20, 100).unwrap();
    let first = s.push("你好！😊", 0).unwrap();
    assert_eq!(first.len(), 1);
    assert_eq!(first[0].id, SegmentId(1));
    assert!(s.push("", 100).unwrap().is_empty());
    let next = s.push("继续。---", 101).unwrap();
    assert_eq!(next.len(), 1);
    assert_eq!(next[0].text, "继续。");
    assert_eq!(next[0].id, SegmentId(2));
    assert!(s.finish().is_none());
    assert!(s.finish().is_none());
}

#[test]
fn skips_symbol_only_length_splits_and_keeps_the_suffix_and_code_state() {
    let full = "字".repeat(96);
    assert_eq!(segments(&[&full, "。"]), [full]);

    let mut s = Segmenter::new(4, 100).unwrap();
    let ready = s.push("----** hi!`---a?b`", 0).unwrap();
    assert_eq!(ready.len(), 1);
    assert_eq!(ready[0].text, "hi!");
    assert_eq!(ready[0].id, SegmentId(1));
    let tail = s.finish().unwrap();
    assert_eq!(tail.text, "a?b`");
    assert_eq!(tail.id, SegmentId(2));
}

#[test]
fn bounds_unicode_and_keeps_code_state_across_forced_splits() {
    let mut s = Segmenter::new(7, 10).unwrap();
    let mut result = s.push("hi `a;b?c!d`。后面还有很长很长的句子", 1).unwrap();
    result.extend(s.finish());
    assert_eq!(result[0].text, "hi");
    assert_eq!(result[1].text, "`a;b?c!");
    assert_eq!(result[1].reason, Boundary::Length);
    assert_eq!(result[2].text, "d`。");
    assert_eq!(result[2].reason, Boundary::Sentence);
    assert!(
        result
            .iter()
            .all(|s| (1..=7).contains(&s.text.chars().count()))
    );
    assert_eq!(
        result.iter().map(|s| s.text.as_str()).collect::<String>(),
        "hi`a;b?c!d`。后面还有很长很长的句子"
    );
}

#[test]
fn uses_oldest_pending_input_and_an_explicit_clock() {
    let mut s = Segmenter::new(20, 100).unwrap();
    assert!(s.push("   ", 0).unwrap().is_empty());
    assert!(s.push("first", 50).unwrap().is_empty());
    assert!(s.push(" token", 149).unwrap().is_empty());
    let due = s.push("", 150).unwrap();
    assert_eq!(due.len(), 1);
    assert_eq!(due[0].reason, Boundary::Timeout);
    assert_eq!(due[0].text, "first token");
    assert!(s.push("next", 151).unwrap().is_empty());
    assert_eq!(s.push("new", 251).unwrap()[0].text, "next");
    assert_eq!(s.finish().unwrap().text, "new");
}

#[test]
fn invalid_input_is_retryable_without_mutating_the_buffer_or_clock() {
    assert!(Segmenter::new(0, 1).is_err());
    assert!(Segmenter::new(601, 1).is_err());
    assert!(Segmenter::new(1, 0).is_err());
    let mut s = Segmenter::default();
    s.push("v2.", 80).unwrap();
    assert!(matches!(s.push("x", 79), Err(TtsError::ClockRegression)));
    assert!(matches!(
        s.push("x\0y", 5000),
        Err(TtsError::InvalidInput(_))
    ));
    assert!(matches!(
        s.push(&"x".repeat(65537), 5000),
        Err(TtsError::InputTooLarge)
    ));
    let result = s.push("1。", 81).unwrap();
    assert_eq!(result[0].text, "v2.1。");
    assert_eq!(result[0].id, SegmentId(1));
    assert!(s.finish().is_none());
}

#[test]
fn each_listening_case_keeps_its_target_in_one_segment() {
    let corpus = include_str!("../../../benchmarks/tts/listening-v1.tsv");
    let mut ids = std::collections::HashSet::new();
    for row in corpus.lines().skip(1) {
        let fields: Vec<_> = row.split('\t').collect();
        assert_eq!(fields.len(), 6);
        assert!(fields.iter().all(|f| !f.is_empty()));
        assert!(ids.insert(fields[0]));
        assert!(matches!(fields[1], "zh" | "en"));
        assert!(fields[5].contains(fields[3]));
        assert_eq!(segments(&[fields[5]]), [fields[5]]);
    }
    assert_eq!(ids.len(), 14);
}
