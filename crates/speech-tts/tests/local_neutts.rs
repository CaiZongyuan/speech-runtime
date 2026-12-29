//! Explicit, local-only smoke test for an authorized installation.
#![cfg(all(feature = "neutts", not(target_family = "wasm")))]

use speech_core::{RequestId, SegmentId};
use speech_tts::{NEUTTS_VERSION, NeuTts, NeuTtsConfig, TtsEngine, TtsError, TtsEvent, TtsRequest};
use std::cell::Cell;
use std::env;
use std::time::Instant;

#[test]
#[ignore = "requires a trusted NeuTTS library and authorized model and voice files"]
fn stream_cancel_restart() -> Result<(), TtsError> {
    let config = NeuTtsConfig {
        library: env::var("TTS_LIBRARY").unwrap().into(),
        backbone: env::var("TTS_BACKBONE").unwrap().into(),
        decoder: env::var("TTS_DECODER").unwrap().into(),
        data_dir: env::var("TTS_DATA").unwrap().into(),
        voice: env::var("TTS_VOICE").unwrap().into(),
        transcript: env::var("TTS_TRANSCRIPT").unwrap(),
        voice_language: env::var("TTS_VOICE_LANGUAGE").unwrap(),
        threads: 4,
    };
    // SAFETY: this ignored test is run explicitly by an operator providing a
    // trusted installation matching the ABI specified in docs/TTS.md.
    let mut engine = unsafe {
        assert_eq!(NeuTts::probe(&config.library)?, NEUTTS_VERSION);
        NeuTts::open(&config)?
    };
    let mut request = TtsRequest {
        request: RequestId::new(1, 1),
        segment: SegmentId(1),
        text: "请说 hello 然后继续。",
        language: "zh",
        seed: 42,
    };
    assert!(engine.supports_language(request.language)?);
    assert!(!engine.normalise(request.text, request.language)?.is_empty());
    let cancelled = Cell::new(false);
    let result = engine.synthesize(request, &|| cancelled.get(), &mut |event| {
        assert!(!cancelled.get());
        if matches!(event, TtsEvent::Pcm(_)) {
            cancelled.set(true);
        }
        Ok(())
    });
    assert!(cancelled.get());
    assert_eq!(result, Err(TtsError::Cancelled));

    let corpus = include_str!("../../../benchmarks/tts/listening-v1.tsv");
    for (i, row) in corpus.lines().skip(1).enumerate() {
        let fields: Vec<_> = row.split('\t').collect();
        request.request = RequestId::new(1, i as u64 + 2);
        request.language = fields[1];
        request.text = fields[5];
        assert!(engine.supports_language(request.language)?);
        assert!(!engine.normalise(request.text, request.language)?.is_empty());
        check_segment(&mut engine, request, fields[0])?;
    }
    Ok(())
}

fn check_segment(engine: &mut NeuTts, request: TtsRequest<'_>, case: &str) -> Result<(), TtsError> {
    let mut frames = 0;
    let mut words = 0;
    let mut chunks = 0;
    let start = Instant::now();
    let mut first_pcm = None;
    engine.synthesize(request, &|| false, &mut |event| {
        match event {
            TtsEvent::Pcm(chunk) => {
                first_pcm.get_or_insert_with(|| start.elapsed());
                assert_eq!(chunk.request, request.request);
                assert_eq!(chunk.segment, request.segment);
                assert_eq!(chunk.first_frame, frames);
                frames += chunk.samples.len() as u64;
                chunks += 1;
            }
            TtsEvent::Word(word) => {
                assert_eq!(word.request, request.request);
                assert_eq!(word.segment, request.segment);
                assert_eq!(word.index, words);
                words += 1;
            }
        }
        Ok(())
    })?;
    assert!(frames > 0 && words > 0 && chunks > 1);
    println!(
        "{case}: {frames} frames, {chunks} chunks, {words} words, first PCM {:?}, total {:?}",
        first_pcm.unwrap(),
        start.elapsed()
    );
    Ok(())
}
