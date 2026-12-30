//! Local Mandarin inference with the Mili frontend and layout-2 Chibi GGUF model.
use crate::{GeneratedWord, PcmChunk, SAMPLE_RATE, TtsEngine, TtsError, TtsEvent, TtsRequest};
use chibi_tts::model::{Model, Options};
use serde::{Deserialize, Serialize};
use sha2::{Digest, Sha256};
use std::{
    fmt::{self, Write},
    str::FromStr,
};
use zh_frontend::{MiliYomiZh, ZhFrontend, align_durations, symbols};

const LOCK: &str = include_str!("../../../models/mili-tts.toml");
const SENTENCE_CHARS: usize = 60;
const CHUNK_SAMPLES: usize = 2400;

#[derive(Debug, Default, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "lowercase")]
pub enum MiliVoice {
    #[default]
    Suqing,
    Linxi,
    Luchuan,
}

impl MiliVoice {
    pub const fn as_str(self) -> &'static str {
        match self {
            Self::Suqing => "suqing",
            Self::Linxi => "linxi",
            Self::Luchuan => "luchuan",
        }
    }
}

impl fmt::Display for MiliVoice {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.write_str(self.as_str())
    }
}

impl FromStr for MiliVoice {
    type Err = TtsError;

    fn from_str(value: &str) -> Result<Self, Self::Err> {
        match value {
            "suqing" => Ok(Self::Suqing),
            "linxi" => Ok(Self::Linxi),
            "luchuan" => Ok(Self::Luchuan),
            _ => Err(TtsError::InvalidInput("expected suqing, linxi or luchuan")),
        }
    }
}

#[derive(Deserialize)]
struct Lock {
    models: [Profile; 1],
}

#[derive(Deserialize)]
struct Profile {
    assets: Vec<Asset>,
}

#[derive(Deserialize)]
struct Asset {
    role: String,
    #[cfg(not(target_family = "wasm"))]
    path: String,
    size_bytes: usize,
    sha256: String,
}

impl Profile {
    fn pinned() -> Result<Self, TtsError> {
        let Lock { models: [profile] } =
            toml::from_str(LOCK).map_err(|_| TtsError::MiliModel("invalid embedded lock"))?;
        Ok(profile)
    }

    fn asset(&self, name: &str) -> Result<&Asset, TtsError> {
        self.assets
            .iter()
            .find(|a| a.role == name)
            .ok_or(TtsError::MiliModel("missing asset pin"))
    }
}

impl Asset {
    #[cfg(not(target_family = "wasm"))]
    fn read(&self, dir: &std::path::Path) -> Result<Vec<u8>, TtsError> {
        use std::{fs::File, io::Read};
        let name = self
            .path
            .strip_prefix("cache/mili-tts/")
            .ok_or(TtsError::MiliModel("invalid asset name"))?;
        let file =
            File::open(dir.join(name)).map_err(|_| TtsError::MiliModel("missing GGUF file"))?;
        let mut bytes = Vec::with_capacity(self.size_bytes);
        file.take(self.size_bytes as u64 + 1)
            .read_to_end(&mut bytes)
            .map_err(|_| TtsError::MiliModel("failed to read GGUF file"))?;
        Ok(bytes)
    }

    fn verify(&self, bytes: &[u8]) -> Result<(), TtsError> {
        if bytes.len() != self.size_bytes {
            return Err(TtsError::MiliModel("unexpected GGUF size"));
        }
        let mut digest = String::with_capacity(64);
        for byte in Sha256::digest(bytes) {
            write!(digest, "{byte:02x}").expect("writing to a string");
        }
        if digest != self.sha256 {
            return Err(TtsError::MiliModel("GGUF SHA-256 mismatch"));
        }
        Ok(())
    }
}

// Chibi reads f32 tensors in place. Keep the aligned allocation alive until
// the borrowing model has been dropped, even when the engine moves.
self_cell::self_cell! {
    struct VoiceModel {
        owner: Box<[u32]>,
        #[covariant]
        dependent: Model,
    }
}

/// One verified Q8_0 Mandarin voice. Construct on an inference worker and
/// reuse across segments. The host may release the original bytes after open.
pub struct MiliTts {
    frontend: ZhFrontend,
    yomi: Option<MiliYomiZh>,
    model: VoiceModel,
}

impl MiliTts {
    /// Load only the requested voice and the neural pronunciation model from
    /// the directory populated by `speech models fetch --manifest models/mili-tts.toml`.
    #[cfg(not(target_family = "wasm"))]
    pub fn open(dir: impl AsRef<std::path::Path>, voice: MiliVoice) -> Result<Self, TtsError> {
        let profile = Profile::pinned()?;
        let acoustic = profile.asset(voice.as_str())?.read(dir.as_ref())?;
        let yomi = profile.asset("yomi")?.read(dir.as_ref())?;
        Self::load(&profile, voice, &acoustic, Some(&yomi))
    }

    /// Accept host-supplied GGUF bytes, including on mobile. Passing `None`
    /// for Yomi explicitly selects the rule-only pronunciation frontend.
    pub fn from_bytes(
        voice: MiliVoice,
        acoustic: &[u8],
        yomi: Option<&[u8]>,
    ) -> Result<Self, TtsError> {
        Self::load(&Profile::pinned()?, voice, acoustic, yomi)
    }

    fn load(
        profile: &Profile,
        voice: MiliVoice,
        acoustic: &[u8],
        yomi: Option<&[u8]>,
    ) -> Result<Self, TtsError> {
        profile.asset(voice.as_str())?.verify(acoustic)?;
        let yomi = yomi
            .map(|data| {
                profile.asset("yomi")?.verify(data)?;
                MiliYomiZh::from_bytes(data).map_err(|_| TtsError::MiliModel("invalid Yomi model"))
            })
            .transpose()?;
        let mut aligned = vec![0u32; acoustic.len().div_ceil(4)].into_boxed_slice();
        bytemuck::cast_slice_mut(&mut aligned)[..acoustic.len()].copy_from_slice(acoustic);
        let model = VoiceModel::try_new(aligned, |owner| {
            let file = chibi_core::gguf::read(bytemuck::cast_slice(owner))?;
            Model::new(&file)
        })
        .map_err(|_| TtsError::MiliModel("invalid acoustic model"))?;
        let config = &model.borrow_dependent().config;
        if config.sample_rate != SAMPLE_RATE as f32
            || config.input_layout != "zh-l1-1"
            || config.hop != 256
            || config.voices != [voice.as_str()]
            || config.symbols != symbols::SYMBOLS
        {
            return Err(TtsError::MiliModel("incompatible Mandarin model layout"));
        }
        Ok(Self {
            frontend: ZhFrontend::new(),
            yomi,
            model,
        })
    }

    pub fn supports_language(language: &str) -> bool {
        matches!(language, "zh" | "zh-Hans" | "zh-Hant")
    }
}

fn check(cancelled: &dyn Fn() -> bool) -> Result<(), TtsError> {
    if cancelled() {
        Err(TtsError::Cancelled)
    } else {
        Ok(())
    }
}

impl TtsEngine for MiliTts {
    fn synthesize(
        &mut self,
        request: TtsRequest<'_>,
        cancelled: &dyn Fn() -> bool,
        emit: &mut dyn FnMut(TtsEvent) -> Result<(), TtsError>,
    ) -> Result<(), TtsError> {
        check(cancelled)?;
        if !Self::supports_language(request.language) {
            return Err(TtsError::UnsupportedLanguage);
        }
        if request.text.len() > 65536 {
            return Err(TtsError::InputTooLarge);
        }
        if request.text.contains('\0') || request.text.trim().is_empty() {
            return Err(TtsError::InvalidInput("expected Mandarin text"));
        }
        let model = self.model.borrow_dependent();
        let mut first_frame = 0u64;
        let mut index = 0;
        for sentence in self.frontend.split_sentences(request.text, SENTENCE_CHARS) {
            check(cancelled)?;
            let reading = match &self.yomi {
                Some(yomi) => self
                    .frontend
                    .to_zh_l1_with_spans_and_neural(&sentence, yomi),
                None => self.frontend.to_zh_l1_with_spans(&sentence),
            };
            if reading.symbols.is_empty() {
                continue;
            }
            if reading.symbols.len() > model.config.max_tokens {
                return Err(TtsError::InputTooLarge);
            }
            let ids: Vec<usize> = reading
                .symbols
                .iter()
                .map(|symbol| {
                    symbols::symbol_id(symbol)
                        .map(usize::from)
                        .ok_or(TtsError::MiliInference)
                })
                .collect::<Result<_, _>>()?;
            let tones: Vec<usize> = reading.tones.iter().copied().map(usize::from).collect();
            let options = Options {
                voice: 0,
                speed: 1.,
                pitch_shift: 0.,
                pitch_range: 1.,
                seed: request.seed as u32,
            };
            check(cancelled)?;
            let output =
                model.synthesize::<String>(&ids, &tones, &options, None, None, |durations| {
                    if cancelled() {
                        Err("cancelled".into())
                    } else {
                        Ok(durations)
                    }
                });
            check(cancelled)?;
            let output = output.map_err(|_| TtsError::MiliInference)?;
            if output.audio.is_empty() || output.audio.iter().any(|s| !s.is_finite()) {
                return Err(TtsError::InvalidOutput("invalid Mili PCM"));
            }
            // Preserve the waveform when a vocoder peak exceeds full scale.
            let peak = output.audio.iter().fold(0.0f32, |max, s| max.max(s.abs()));
            let gain = if peak >= 1.0 { 0.99 / peak } else { 1.0 };
            let words = align_durations(
                &sentence,
                &reading.symbol_spans,
                &output.durations,
                SAMPLE_RATE,
                model.config.hop,
            )
            .map_err(|_| TtsError::InvalidOutput("invalid Mili alignment"))?;
            // Alignment is rounded to milliseconds by the upstream frontend.
            let time = |ms: u32| {
                let sample = u64::from(ms) * u64::from(SAMPLE_RATE) / 1000;
                (first_frame + sample.min(output.audio.len() as u64)) as f64
                    / f64::from(SAMPLE_RATE)
            };
            for word in words {
                check(cancelled)?;
                emit(TtsEvent::Word(GeneratedWord {
                    request: request.request,
                    segment: request.segment,
                    index,
                    text: word.text,
                    start_s: time(word.start_ms),
                    end_s: time(word.end_ms),
                }))?;
                index += 1;
            }
            for samples in output.audio.chunks(CHUNK_SAMPLES) {
                check(cancelled)?;
                emit(TtsEvent::Pcm(PcmChunk {
                    request: request.request,
                    segment: request.segment,
                    first_frame,
                    samples: samples.iter().map(|sample| sample * gain).collect(),
                }))?;
                first_frame += samples.len() as u64;
            }
        }
        check(cancelled)?;
        if first_frame == 0 {
            return Err(TtsError::InvalidOutput("empty audio"));
        }
        Ok(())
    }
}
