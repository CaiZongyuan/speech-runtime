use speech_core::{RequestId, SegmentId};
use speech_tts::{
    GeneratedWord, PcmChunk, SAMPLE_RATE, Segmenter, TtsEngine, TtsError, TtsEvent, TtsRequest,
};
use std::cell::Cell;

// Independent public API consumer with a synthetic word followed by 10 ms PCM.
struct Fixture;

impl TtsEngine for Fixture {
    fn synthesize(
        &mut self,
        request: TtsRequest<'_>,
        cancelled: &dyn Fn() -> bool,
        emit: &mut dyn FnMut(TtsEvent) -> Result<(), TtsError>,
    ) -> Result<(), TtsError> {
        if cancelled() {
            return Err(TtsError::Cancelled);
        }
        emit(TtsEvent::Word(GeneratedWord {
            request: request.request,
            segment: request.segment,
            index: 0,
            text: request.text.to_owned(),
            start_s: 0.0,
            end_s: 0.01,
        }))?;
        if cancelled() {
            return Err(TtsError::Cancelled);
        }
        emit(TtsEvent::Pcm(PcmChunk {
            request: request.request,
            segment: request.segment,
            first_frame: 0,
            samples: vec![0.0; (SAMPLE_RATE / 100) as usize],
        }))
    }
}

#[test]
fn independent_engine_can_stop_after_word_before_pcm_and_restart() {
    let engine: &mut dyn TtsEngine = &mut Fixture;
    let segment = Segmenter::default().push("你好。", 0).unwrap().remove(0);
    let mut request = TtsRequest {
        request: RequestId::new(3, 1),
        segment: segment.id,
        text: &segment.text,
        language: "zh",
        seed: 0,
    };
    let cancelled = Cell::new(false);
    let result = engine.synthesize(request, &|| cancelled.get(), &mut |event| {
        let TtsEvent::Word(word) = event else {
            panic!("stale audio")
        };
        assert_eq!(word.request, RequestId::new(3, 1));
        assert_eq!(word.segment, SegmentId(1));
        cancelled.set(true);
        Ok(())
    });
    assert_eq!(result, Err(TtsError::Cancelled));
    request.request = RequestId::new(3, 2);
    let mut frames = 0;
    engine
        .synthesize(request, &|| false, &mut |event| {
            if let TtsEvent::Pcm(chunk) = event {
                assert_eq!(chunk.request, RequestId::new(3, 2));
                assert_eq!(chunk.first_frame, frames);
                frames += chunk.samples.len() as u64;
            }
            Ok(())
        })
        .unwrap();
    assert_eq!(frames, 240);
}
