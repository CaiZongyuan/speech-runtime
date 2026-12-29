//! Explicit, local-only smoke test for an authorized installation.
#![cfg(all(feature = "neutts", not(target_family = "wasm")))]

use speech_core::{RequestId, SegmentId};
use speech_tts::{
    NEUTTS_REVISION, NEUTTS_VERSION, NeuTts, NeuTtsConfig, SAMPLE_RATE, TtsEngine, TtsError,
    TtsEvent, TtsRequest,
};
use std::cell::Cell;
use std::env;
use std::time::{Duration, Instant};

const CORPUS: &str = include_str!("../../../benchmarks/tts/listening-v1.tsv");
const SEED: u64 = 42;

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
    let timing = env::var("SPEECH_TTS_TIMING").ok();
    let start = Instant::now();
    // SAFETY: this ignored test is run explicitly by an operator providing a
    // trusted installation matching the ABI specified in docs/TTS.md.
    let mut engine = unsafe { NeuTts::open(&config)? };
    let init = start.elapsed();
    // Probe after the first open so the timed load includes ABI validation.
    // SAFETY: same trusted library as above.
    assert_eq!(unsafe { NeuTts::probe(&config.library)? }, NEUTTS_VERSION);
    if timing.is_some() {
        println!(
            "\ntts.init.v1\t{NEUTTS_VERSION}\t{NEUTTS_REVISION}\t{SAMPLE_RATE}\t{SEED}\t{}\t{}",
            config.threads,
            init.as_nanos()
        );
    } else {
        println!("NeuTTS initial open: {init:?}");
    }
    let mut request = TtsRequest {
        request: RequestId::new(1, 1),
        segment: SegmentId(1),
        text: "请说 hello 然后继续。",
        language: "zh",
        seed: SEED,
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

    let mut overall = Ok(());
    for (i, row) in CORPUS.lines().skip(1).enumerate() {
        let fields: Vec<_> = row.split('\t').collect();
        assert_eq!(fields.len(), 6);
        request.request = RequestId::new(1, i as u64 + 2);
        request.language = fields[1];
        request.text = fields[5];
        let mut sample = Sample::default();
        let result = sample.measure(&mut engine, request);
        let case = fields[0];
        if let Some(mode) = &timing {
            sample.report(case, request, result, mode == "with-text");
        } else if let Err(error) = result {
            eprintln!("{case}: {error}");
        } else {
            println!(
                "{case}: {} frames, {} chunks, {} words, first PCM {:?}, total {:?}",
                sample.frames,
                sample.chunks,
                sample.words,
                sample.first_pcm.unwrap(),
                sample.synthesis.unwrap()
            );
        }
        // Keep the first failure while still observing every remaining prompt.
        overall = overall.and(result);
    }
    overall
}

fn nanos(value: Option<Duration>) -> String {
    value.map(|d| d.as_nanos().to_string()).unwrap_or_default()
}

#[derive(Default)]
struct Sample {
    normalized: String,
    frames: u64,
    chunks: u32,
    words: u32,
    first_pcm: Option<Duration>,
    synthesis: Option<Duration>,
}

impl Sample {
    fn measure(&mut self, engine: &mut NeuTts, request: TtsRequest<'_>) -> Result<(), TtsError> {
        if !engine.supports_language(request.language)? {
            return Err(TtsError::UnsupportedLanguage);
        }
        self.normalized = engine.normalise(request.text, request.language)?;
        if self.normalized.is_empty() {
            return Err(TtsError::InvalidOutput("empty normalization"));
        }
        let start = Instant::now();
        let result = engine.synthesize(request, &|| false, &mut |event| {
            match event {
                TtsEvent::Pcm(chunk) => {
                    self.first_pcm.get_or_insert_with(|| start.elapsed());
                    assert_eq!(chunk.request, request.request);
                    assert_eq!(chunk.segment, request.segment);
                    assert_eq!(chunk.first_frame, self.frames);
                    self.frames += chunk.samples.len() as u64;
                    self.chunks += 1;
                }
                TtsEvent::Word(word) => {
                    assert_eq!(word.request, request.request);
                    assert_eq!(word.segment, request.segment);
                    assert_eq!(word.index, self.words);
                    self.words += 1;
                }
            }
            Ok(())
        });
        self.synthesis = Some(start.elapsed());
        result?;
        if self.frames == 0 || self.words == 0 || self.chunks < 2 {
            return Err(TtsError::InvalidOutput("incomplete stream"));
        }
        Ok(())
    }

    fn report(
        &self,
        case: &str,
        request: TtsRequest<'_>,
        result: Result<(), TtsError>,
        with_text: bool,
    ) {
        // The local runner captures this TSV stream privately. Quote frontend
        // output so tabs, line breaks and double quotes survive the round trip.
        let normalized = if with_text {
            self.normalized.replace('"', "\"\"")
        } else {
            String::new()
        };
        let status = result.map_or_else(|error| error.to_string(), |_| "ok".into());
        let generation = request.request.generation.0;
        let segment = request.segment.0;
        println!(
            "\ntts.case.v1\t{case}\t{generation}\t{segment}\t{}\t{}\t{}\t{}\t{}\t{status}\t\"{normalized}\"",
            self.frames,
            self.chunks,
            self.words,
            nanos(self.first_pcm),
            nanos(self.synthesis),
        );
    }
}
