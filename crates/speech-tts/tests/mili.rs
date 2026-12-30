#![cfg(feature = "mili")]

use speech_tts::{MiliTts, MiliVoice, TtsError};
#[cfg(not(target_family = "wasm"))]
use speech_tts::{SAMPLE_RATE, TtsEngine, TtsEvent, TtsRequest};

#[test]
fn voice_ids_are_explicit_and_bytes_are_verified_before_gguf_parsing() {
    for voice in [MiliVoice::Suqing, MiliVoice::Linxi, MiliVoice::Luchuan] {
        assert_eq!(voice.as_str().parse::<MiliVoice>(), Ok(voice));
        assert!(matches!(
            MiliTts::from_bytes(voice, b"GGUF", None),
            Err(TtsError::MiliModel(_))
        ));
    }
    assert!("../custom.gguf".parse::<MiliVoice>().is_err());
    assert!(MiliTts::supports_language("zh-Hant"));
    assert!(!MiliTts::supports_language("en"));
    let corrupt = vec![0u8; 5_054_688];
    assert!(matches!(
        MiliTts::from_bytes(MiliVoice::Suqing, &corrupt, None),
        Err(TtsError::MiliModel("GGUF SHA-256 mismatch"))
    ));
}

#[cfg(not(target_family = "wasm"))]
fn request(text: &str) -> TtsRequest<'_> {
    use speech_core::{RequestId, SegmentId};

    TtsRequest {
        request: RequestId::new(1, 7),
        segment: SegmentId(8),
        text,
        language: "zh",
        seed: 42,
    }
}

#[cfg(not(target_family = "wasm"))]
#[test]
#[ignore = "requires verified Mili-TTS Q8_0 voices and Yomi in SPEECH_MILI_MODELS"]
fn verified_voices_stream_with_alignment_cancellation_and_reuse() {
    use std::{cell::Cell, time::Instant};

    let root = std::path::PathBuf::from(std::env::var_os("SPEECH_MILI_MODELS").unwrap());
    let req = request("你好，欢迎使用本地语音合成。今天的天气很好，我们去公园散步吧。");
    let mut lengths = Vec::new();
    for voice in [MiliVoice::Suqing, MiliVoice::Linxi, MiliVoice::Luchuan] {
        let opened = Instant::now();
        let mut engine = MiliTts::open(&root, voice).unwrap();
        let load = opened.elapsed();
        let stop = Cell::new(false);
        let result = engine.synthesize(req, &|| stop.get(), &mut |event| {
            assert!(!stop.get());
            if matches!(event, TtsEvent::Pcm(_)) {
                stop.set(true);
            }
            Ok(())
        });
        assert!(stop.get());
        assert_eq!(result, Err(TtsError::Cancelled));
        assert_eq!(
            engine.synthesize(req, &|| false, &mut |_| Err(TtsError::Backpressure)),
            Err(TtsError::Backpressure)
        );
        let mut frames = 0;
        let mut chunks = 0;
        let mut words = 0;
        let mut last_end = 0.;
        let mut aligned = String::new();
        let mut peak = 0.0f32;
        let mut first = None;
        let started = Instant::now();
        engine
            .synthesize(req, &|| false, &mut |event| {
                match event {
                    TtsEvent::Pcm(chunk) => {
                        first.get_or_insert_with(|| started.elapsed());
                        assert_eq!((chunk.request, chunk.segment), (req.request, req.segment));
                        assert_eq!(chunk.first_frame, frames);
                        assert!((1..=2400).contains(&chunk.samples.len()));
                        for sample in &chunk.samples {
                            assert!(sample.is_finite());
                            peak = peak.max(sample.abs());
                        }
                        frames += chunk.samples.len() as u64;
                        chunks += 1;
                    }
                    TtsEvent::Word(word) => {
                        assert_eq!((word.request, word.segment), (req.request, req.segment));
                        assert_eq!(word.index, words);
                        assert!(word.start_s >= last_end && word.end_s >= word.start_s);
                        last_end = word.end_s;
                        aligned.push_str(&word.text);
                        words += 1;
                    }
                }
                Ok(())
            })
            .unwrap();
        assert!(
            chunks > 1 && peak > 0.01 && peak < 1.0,
            "{voice} peak {peak}"
        );
        assert!(last_end * f64::from(SAMPLE_RATE) <= frames as f64 + 1e-6);
        assert_eq!(aligned, req.text);
        lengths.push(frames);
        println!(
            "{voice} load={load:?} first={:?} elapsed={:?} {frames} frames {chunks} chunks {words} spans peak={peak}",
            first.unwrap(),
            started.elapsed()
        );
        assert_eq!(
            engine.synthesize(
                TtsRequest {
                    language: "en",
                    ..req
                },
                &|| false,
                &mut |_| unreachable!()
            ),
            Err(TtsError::UnsupportedLanguage)
        );
    }
    lengths.sort_unstable();
    lengths.dedup();
    assert_eq!(lengths.len(), 3);
}

#[cfg(not(target_family = "wasm"))]
#[test]
#[ignore = "requires SPEECH_MILI_MODELS"]
fn host_bytes_can_be_released_before_rules_only_inference() {
    let root = std::path::PathBuf::from(std::env::var_os("SPEECH_MILI_MODELS").unwrap());
    let bytes = std::fs::read(root.join("mili-tts-zh-linxi-q8_0.gguf")).unwrap();
    assert!(MiliTts::from_bytes(MiliVoice::Suqing, &bytes, None).is_err());
    assert!(MiliTts::from_bytes(MiliVoice::Linxi, &bytes, Some(b"bad")).is_err());
    let mut engine = MiliTts::from_bytes(MiliVoice::Linxi, &bytes, None).unwrap();
    drop(bytes);
    let mut frames = 0;
    let request = TtsRequest {
        language: "zh-Hant",
        ..request("今天去銀行。")
    };
    engine
        .synthesize(request, &|| false, &mut |event| {
            if let TtsEvent::Pcm(chunk) = event {
                frames += chunk.samples.len();
            }
            Ok(())
        })
        .unwrap();
    assert!(frames > 0);
}
