#![cfg(all(feature = "tinyasr", not(target_family = "wasm")))]

use speech_asr::{AsrEngine, AsrError, AsrEventKind, Language, SessionConfig, TinyAsr};
use speech_models::{ModelError, manifest::Manifest};
use std::path::Path;

#[test]
fn lock_matches_the_registry_and_missing_assets_fail_before_native_load() {
    let root = Path::new(env!("CARGO_MANIFEST_DIR")).join("../../models");
    let lock = Manifest::read(root.join("tinyasr.toml")).unwrap();
    assert_eq!(lock.models().len(), 2);
    for model in lock.models() {
        assert_eq!(model.assets.len(), 3);
        assert!(
            model
                .assets
                .iter()
                .all(|a| a.source_revision == model.engine_revision)
        );
        assert_eq!(model.sample_rate_hz, 16_000);
    }
    assert!(matches!(
        TinyAsr::load(&root, Language::En, 0),
        Err(AsrError::Invalid(_))
    ));
    for language in [Language::ZhHans, Language::ZhHant, Language::En] {
        assert!(matches!(TinyAsr::load(root.join("absent"), language, 1),
            Err(AsrError::Model(ModelError::Load(message))) if message.contains(".tzf")));
    }
}

#[test]
#[ignore = "requires locally built TinyASR and verified public model assets"]
fn real_tinyasr() {
    let dir = std::env::var_os("SPEECH_TINYASR_MODELS").expect("set SPEECH_TINYASR_MODELS");
    for language in [Language::ZhHans, Language::ZhHant, Language::En] {
        let engine = TinyAsr::load(&dir, language, 2).unwrap();
        let mut session = engine
            .create_session(SessionConfig {
                hotwords: vec!["PyTorch".into()],
                context: vec!["Zipformer".into()],
                context_until_frame: Some(700),
                ..SessionConfig::default()
            })
            .unwrap();
        let mut greedy = engine
            .create_session(SessionConfig {
                beam: 1,
                ..SessionConfig::default()
            })
            .unwrap();
        drop(engine);
        greedy.push(&[0.0; 639]).unwrap();
        assert_eq!(greedy.cancel().unwrap()[0].kind, AsrEventKind::Cancelled);
        assert!(greedy.cancel().unwrap().is_empty());
        let mut events = vec![];
        for chunk in [0.0; 16037].chunks(733) {
            events.extend(session.push(chunk).unwrap());
        }
        events.extend(session.finish().unwrap());
        let last = events.last().unwrap();
        assert_eq!(last.kind, AsrEventKind::Final);
        assert_eq!(last.source_time_ns, 16037 * 62500);
        assert!(last.raw_text.is_empty());
        assert!(session.finish().unwrap().is_empty());
        println!(
            "{language}: {} events, final at {} ns, {} raw bytes",
            events.len(),
            last.source_time_ns,
            last.raw_text.len()
        );
    }
}

#[test]
#[ignore = "requires a local 16 kHz mono signed little-endian synthetic speech fixture"]
fn real_synthetic_speech() {
    let dir = std::env::var_os("SPEECH_TINYASR_MODELS").unwrap();
    let language = std::env::var("SPEECH_TEST_LANGUAGE")
        .unwrap()
        .parse()
        .unwrap();
    let bytes = std::fs::read(std::env::var_os("SPEECH_TEST_PCM").unwrap()).unwrap();
    let (pairs, tail) = bytes.as_chunks::<2>();
    assert!(tail.is_empty());
    let pcm: Vec<_> = pairs
        .iter()
        .map(|pair| i16::from_le_bytes(*pair) as f32 / 32768.0)
        .collect();
    let engine = TinyAsr::load(dir, language, 1).unwrap();
    let mut stream = engine.create_session(SessionConfig::default()).unwrap();
    let mut events = Vec::new();
    for block in pcm.chunks(997) {
        events.extend(stream.push(block).unwrap());
    }
    events.extend(stream.finish().unwrap());
    assert!(
        events
            .iter()
            .any(|e| matches!(e.kind, AsrEventKind::Partial { .. }) && !e.raw_text.is_empty())
    );
    assert!(
        events
            .iter()
            .any(|e| matches!(e.kind, AsrEventKind::Commit { .. }))
    );
    let last = events.last().unwrap();
    assert_eq!(last.kind, AsrEventKind::Final);
    assert!(!last.stable_text.is_empty());
    assert_eq!(last.raw_text, last.stable_text);
    println!(
        "{language}: {} samples, {} events, {} stable bytes",
        pcm.len(),
        events.len(),
        last.stable_text.len()
    );
}
