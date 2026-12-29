use speech_asr::{AsrError, ContextSource, SAMPLE_RATE, SessionConfig};

#[test]
fn one_config_preserves_priority_provenance_and_exclusive_expiry() -> Result<(), AsrError> {
    let inputs = SessionConfig {
        beam: 7,
        hotwords: vec![
            " Zipformer ".into(),
            "Zipformer".into(),
            "Alpha Fold".into(),
        ],
        context: vec!["PyTorch".into(), "语音识别".into(), "Zipformer".into()],
        context_score: 2.5,
        context_until_frame: Some(700),
    };
    let dictionary = ["Alpha Fold".into(), "PyTorch".into()];
    let selection = inputs.select_context(&dictionary)?;
    let entries = selection
        .entries_at(699)
        .map(|entry| (entry.source, entry.source_index, entry.text.as_str()))
        .collect::<Vec<_>>();
    assert_eq!(
        entries,
        [
            (ContextSource::Hotword, 0, "Zipformer"),
            (ContextSource::Hotword, 2, "Alpha Fold"),
            (ContextSource::Dictionary, 1, "PyTorch"),
            (ContextSource::Approved, 1, "语音识别"),
        ]
    );
    assert_eq!(selection.duplicates, 4);
    let config = selection.session_config();
    assert_eq!(config.beam, 7);
    assert_eq!(config.hotwords, ["Zipformer", "Alpha Fold", "PyTorch"]);
    assert_eq!(config.context, ["语音识别"]);
    assert_eq!(config.context_score, 2.5);
    assert_eq!(config.context_until_frame, Some(700));
    for frame in [700, 701, u64::MAX] {
        let active = selection.entries_at(frame).map(|entry| &entry.text);
        assert!(active.eq(&config.hotwords));
    }
    let report = serde_json::to_value(&selection).unwrap();
    assert_eq!(
        report["entries"][2],
        serde_json::json!({"source":"dictionary", "source_index":1})
    );
    assert_eq!(report["context_until_frame"], 700);
    assert_eq!(report["context_score"], 2.5);
    for (_, _, text) in entries {
        assert!(!report.to_string().contains(text));
    }
    Ok(())
}

#[test]
fn a_large_dictionary_fills_only_the_remaining_slots_in_order() -> Result<(), AsrError> {
    let inputs = SessionConfig {
        hotwords: vec!["manual".into()],
        context: vec!["lower priority".into()],
        context_until_frame: Some(700),
        ..SessionConfig::default()
    };
    let hints = (0..4096).map(|i| format!("hint{i}")).collect::<Vec<_>>();
    let selection = inputs.select_context(&hints)?;
    let config = selection.session_config();
    assert_eq!(config.hotwords[0], "manual");
    assert_eq!(config.hotwords[1..], hints[..31]);
    assert!(config.context.is_empty());
    assert_eq!(config.context_until_frame, None);
    assert_eq!(selection.limited, hints.len() - 31 + 1);
    assert_eq!(selection.entries_at(0).count(), 32);
    Ok(())
}

#[test]
fn utf8_byte_budgets_are_independent_and_skip_whole_hints() -> Result<(), AsrError> {
    let inputs = SessionConfig {
        hotwords: vec!["字".repeat(1365)],
        context: vec!["词".repeat(1365) + "x"],
        ..SessionConfig::default()
    };
    let selection = inputs.select_context(&["语".into(), "x".into()])?;
    let config = selection.session_config();
    assert_eq!(config.hotwords, [inputs.hotwords[0].as_str(), "x"]);
    assert_eq!(config.context, inputs.context);
    assert_eq!(selection.limited, 1);
    Ok(())
}

#[test]
fn only_approved_text_can_expire_at_frame_zero() -> Result<(), AsrError> {
    let mut inputs = SessionConfig {
        context: vec!["approved".into()],
        ..SessionConfig::default()
    };
    let selection = inputs.select_context(&[])?;
    assert_eq!(selection.entries_at(u64::MAX).count(), 1);
    inputs.context_until_frame = Some(0);
    let selection = inputs.select_context(&["permanent".into()])?;
    assert_eq!(selection.expired, 1);
    assert_eq!(selection.entries_at(0).count(), 1);
    let config = selection.session_config();
    assert!(config.context.is_empty());
    assert_eq!(config.context_until_frame, None);
    assert_eq!(config.hotwords, ["permanent"]);
    Ok(())
}

#[test]
fn reject_invalid_entries_even_when_expired_or_over_budget() {
    for terms in [
        vec![String::new()],
        vec![" \t".into()],
        vec!["embedded\0nul".into()],
        vec!["字".repeat(1365), "xx".into()],
        vec!["repeat".into(); 33],
    ] {
        let mut inputs = SessionConfig {
            hotwords: terms,
            context_until_frame: Some(0),
            ..SessionConfig::default()
        };
        assert!(matches!(
            inputs.select_context(&[]),
            Err(AsrError::Invalid(_))
        ));
        inputs.context = std::mem::take(&mut inputs.hotwords);
        assert!(matches!(
            inputs.select_context(&[]),
            Err(AsrError::Invalid(_))
        ));
    }
    let mut hints = (0..32).map(|i| format!("hint{i}")).collect::<Vec<_>>();
    hints.push("bad\0hint".into());
    let inputs = SessionConfig::default();
    assert!(inputs.select_context(&hints).is_err());
    assert!(inputs.select_context(&vec!["hint".into(); 4097]).is_err());
    assert!(
        inputs
            .select_context(&["a".repeat(256 * 1024 + 1)])
            .is_err()
    );
}

#[test]
fn validate_graph_score_and_session_frame_range_without_a_model() {
    let mut inputs = SessionConfig::default();
    for score in [
        f32::NEG_INFINITY,
        -1.0,
        -0.0,
        0.0,
        8.01,
        f32::INFINITY,
        f32::NAN,
    ] {
        inputs.context_score = score;
        assert!(matches!(
            inputs.select_context(&[]),
            Err(AsrError::Invalid(_))
        ));
    }
    let last = u64::from(SAMPLE_RATE) * 3600;
    inputs.context_score = 8.0;
    inputs.context_until_frame = Some(last);
    assert!(inputs.select_context(&[]).is_ok());
    for frame in [last + 1, u64::MAX] {
        inputs.context_until_frame = Some(frame);
        assert!(matches!(
            inputs.select_context(&[]),
            Err(AsrError::Invalid(_))
        ));
    }
}
