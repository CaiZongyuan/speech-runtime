use super::{Control, Output, Result, Terms};
use serde::{Deserialize, Serialize};
use speech_runtime::{
    RequestId,
    audio::{AudioError, PcmPlayer},
    tts::{
        MiliTts, MiliVoice, NeuTts, NeuTtsConfig, Segment, Segmenter, TtsEngine, TtsError,
        TtsEvent, TtsRequest,
    },
};
use std::{env, path::PathBuf};

#[derive(Default, Clone, Copy, Deserialize, Serialize)]
#[serde(rename_all = "lowercase")]
pub(crate) enum Engine {
    #[default]
    Neutts,
    Mili,
}

#[derive(Clone, Copy)]
pub(super) enum Voice {
    Neutts,
    Mili(MiliVoice),
}

impl Engine {
    pub(super) fn select(self, language: &str, voice: Option<MiliVoice>) -> Result<Voice> {
        match (self, language, voice) {
            (Self::Neutts, "zh" | "en", None) => Ok(Voice::Neutts),
            (Self::Neutts, _, Some(_)) => Err("invalid_request"),
            (Self::Mili, "zh", voice) => Ok(Voice::Mili(voice.unwrap_or_default())),
            _ => Err("language"),
        }
    }
}

impl Voice {
    pub(super) fn open(self, language: &str) -> Result<Box<dyn TtsEngine>> {
        match self {
            Self::Neutts => Ok(Box::new(open_neutts(language)?)),
            Self::Mili(voice) => Ok(Box::new(MiliTts::open(mili_dir()?, voice).map_err(fault)?)),
        }
    }
}

fn mili_dir() -> Result<PathBuf> {
    if let Some(dir) = env::var_os("SPEECH_MILI_MODELS") {
        let dir = PathBuf::from(dir);
        return dir.is_absolute().then_some(dir).ok_or("mili_model");
    }
    let cwd = env::current_dir().map_err(|_| "mili_model")?;
    let root = if cwd.ends_with("apps/desktop/native") {
        cwd.join("../../..")
    } else {
        cwd
    };
    Ok(root.join("models/cache/mili-tts"))
}

fn path(name: &str) -> Result<PathBuf> {
    env::var_os(name)
        .map(PathBuf::from)
        .filter(|p| p.is_absolute())
        .ok_or("tts_model")
}

#[allow(unsafe_code)]
fn open_neutts(language: &str) -> Result<NeuTts> {
    let config = NeuTtsConfig {
        library: path("TTS_LIBRARY")?,
        backbone: path("TTS_BACKBONE")?,
        decoder: path("TTS_DECODER")?,
        data_dir: path("TTS_DATA")?,
        voice: path("TTS_VOICE")?,
        transcript: env::var("TTS_TRANSCRIPT").map_err(|_| "tts_model")?,
        voice_language: env::var("TTS_VOICE_LANGUAGE").map_err(|_| "tts_model")?,
        threads: 4,
    };
    // SAFETY: the operator supplies a trusted NeuTTS 2.0.1 build with synchronous,
    // non-overlapping callbacks. Only this worker opens and drives it.
    let engine = unsafe { NeuTts::open(&config) }.map_err(|_| "tts_model")?;
    if !engine
        .supports_language(language)
        .map_err(|_| "tts_model")?
    {
        return Err("language");
    }
    Ok(engine)
}

pub(super) fn run(
    control: &Control,
    id: u32,
    voice: Voice,
    language: String,
    device: Option<String>,
    text: String,
    terms: Terms,
) -> Result<Output> {
    let spoken = terms
        .load()?
        .spoken_input(&text, terms.project.as_deref())
        .map_err(|_| "text")?;
    let mut segmenter = Segmenter::default();
    let mut segments = segmenter.push(&spoken, 0).map_err(|_| "text")?;
    segments.extend(segmenter.finish());
    if segments.is_empty() {
        return Err("tts_empty");
    }
    if control.stopping() || control.disconnected() {
        return Ok(Output::Stopped);
    }
    let mut engine = voice.open(&language)?;
    if control.stopping() || control.disconnected() {
        return Ok(Output::Stopped);
    }
    let mut player = PcmPlayer::open(device.as_deref()).map_err(|_| "device")?;
    let playback = control.playback.get_or_init(|| player.cancellation());
    let result = stream(
        &mut engine,
        control,
        RequestId::new(1, id.into()),
        &language,
        segments,
        |samples| player.push(samples),
    );
    if result.is_err() || control.stopping() || control.disconnected() {
        playback.cancel();
    }
    let report = player.finish().map_err(|_| "device")?;
    match result {
        Err(TtsError::Cancelled) | Ok(()) if report.stats.cancelled => Ok(Output::Stopped),
        Err(error) => Err(fault(error)),
        Ok(()) if report.wav_frames == 0 => Err("tts_empty"),
        Ok(()) => Ok(Output::Finished),
    }
}

pub(super) fn fault(error: TtsError) -> &'static str {
    match error {
        TtsError::MiliModel(_) => "mili_model",
        TtsError::MiliInference => "mili",
        TtsError::Truncated | TtsError::InputTooLarge => "tts_truncated",
        TtsError::Native { status: 1, .. } | TtsError::InvalidInput(_) => "tts_input",
        TtsError::Native { status: 2..=4, .. }
        | TtsError::Library
        | TtsError::VoiceMismatch
        | TtsError::AbiMismatch => "tts_model",
        TtsError::Native { status: 5, .. } | TtsError::UnsupportedLanguage => "language",
        TtsError::Native { status: 6, .. } => "tts_memory",
        TtsError::InvalidOutput("empty audio") => "tts_empty",
        TtsError::InvalidOutput(_) => "tts_output",
        TtsError::Backpressure => "pressure",
        TtsError::Sink => "device",
        _ => "tts",
    }
}

fn stream(
    engine: &mut impl TtsEngine,
    control: &Control,
    request: RequestId,
    language: &str,
    segments: Vec<Segment>,
    mut submit: impl FnMut(&[f32]) -> std::result::Result<(), AudioError>,
) -> std::result::Result<(), TtsError> {
    let stopped = || control.stopping() || control.disconnected();
    for segment in segments {
        if stopped() {
            return Err(TtsError::Cancelled);
        }
        let input = TtsRequest {
            request,
            segment: segment.id,
            text: &segment.text,
            language,
            seed: 42,
        };
        let mut next = 0;
        engine.synthesize(input, &stopped, &mut |event| {
            if stopped() {
                return Err(TtsError::Cancelled);
            }
            if let TtsEvent::Pcm(chunk) = event {
                if chunk.request != request
                    || chunk.segment != segment.id
                    || chunk.first_frame != next
                {
                    return Err(TtsError::InvalidOutput("stale or discontinuous PCM"));
                }
                submit(&chunk.samples).map_err(|error| match error {
                    AudioError::Cancelled => TtsError::Cancelled,
                    _ => TtsError::Sink,
                })?;
                next += chunk.samples.len() as u64;
            }
            Ok(())
        })?;
    }
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;
    use speech_runtime::tts::PcmChunk;

    struct Engine {
        stale: bool,
    }

    impl TtsEngine for Engine {
        fn synthesize(
            &mut self,
            input: TtsRequest<'_>,
            _cancelled: &dyn Fn() -> bool,
            emit: &mut dyn FnMut(TtsEvent) -> std::result::Result<(), TtsError>,
        ) -> std::result::Result<(), TtsError> {
            let request = if self.stale {
                RequestId::new(1, 1)
            } else {
                input.request
            };
            for first_frame in [0, 240] {
                emit(TtsEvent::Pcm(PcmChunk {
                    request,
                    segment: input.segment,
                    first_frame,
                    samples: vec![0.; 240],
                }))?;
            }
            Ok(())
        }
    }

    #[test]
    fn sink_checks_cancellation_and_generation_even_for_a_late_callback() {
        for stale in [true, false] {
            let control = Control::new();
            let mut segmenter = Segmenter::default();
            let mut segments = segmenter.push("One. Two.", 0).unwrap();
            segments.extend(segmenter.finish());
            let mut accepted = 0;
            let result = stream(
                &mut Engine { stale },
                &control,
                RequestId::new(1, 2),
                "en",
                segments,
                |samples| {
                    accepted += samples.len();
                    control.stop();
                    Ok(())
                },
            );
            if stale {
                assert!(matches!(result, Err(TtsError::InvalidOutput(_))));
                assert_eq!(accepted, 0);
            } else {
                assert_eq!(result, Err(TtsError::Cancelled));
                assert_eq!(accepted, 240);
            }
        }
    }
}
