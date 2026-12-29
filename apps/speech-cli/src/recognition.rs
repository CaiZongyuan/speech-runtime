use super::{Result, Terms, print_json};
use clap::Args;
use speech_runtime::asr::{AsrEngine, AsrEvent, AsrSession, Language, SessionConfig, TinyAsr};
use speech_runtime::audio::{self, AudioError};
use speech_runtime::dictation::Dictionary;
use std::{path::PathBuf, time::Duration};

#[derive(Args)]
pub struct Input {
    /// WAV file to downmix and resample locally.
    #[arg(long, conflicts_with = "mic", required_unless_present = "mic")]
    pub file: Option<PathBuf>,
    /// Capture a time-limited session without saving a raw recording.
    #[arg(long)]
    pub mic: bool,
    #[arg(long, requires = "mic")]
    pub seconds: Option<f64>,
    #[arg(long, requires = "mic")]
    pub device: Option<String>,
}

impl Input {
    pub fn visit(&self, mut feed: impl FnMut(&[f32]) -> Result<()>) -> Result<()> {
        let call = |block: &[f32]| feed(block).map_err(|e| AudioError::Visitor(e.to_string()));
        if let Some(path) = &self.file {
            audio::visit_wav_16k(path, call)?;
        } else if self.mic {
            let duration = Duration::try_from_secs_f64(self.seconds.unwrap_or(10.0))?;
            let stats = audio::visit_mic_16k(duration, self.device.as_deref(), call)?;
            eprintln!("{}", serde_json::to_string(&stats)?);
        } else {
            return Err("choose --file or --mic".into());
        }
        Ok(())
    }
}

#[derive(Args)]
pub struct Decoder {
    #[arg(long, default_value = "models/cache/tinyasr")]
    models: PathBuf,
    #[arg(long, default_value = "zh-Hans")]
    pub language: Language,
    #[arg(long, default_value_t = 1)]
    threads: u32,
    #[arg(long, default_value_t = 4)]
    beam: u32,
    #[arg(long)]
    hotword: Vec<String>,
    #[arg(long)]
    context: Vec<String>,
    #[command(flatten)]
    pub terms: Terms,
}

impl Decoder {
    pub fn open(&self, dict: &Dictionary) -> Result<AsrSession> {
        let mut hotwords = self.hotword.clone();
        hotwords.extend(dict.asr_hints(self.terms.project.as_deref()));
        let model = TinyAsr::load(&self.models, self.language, self.threads)?;
        Ok(model.create_session(SessionConfig {
            beam: self.beam,
            hotwords,
            context: self.context.clone(),
            ..Default::default()
        })?)
    }
}

#[derive(Args)]
pub struct Recognize {
    #[command(flatten)]
    input: Input,
    #[command(flatten)]
    decoder: Decoder,
    /// Preserve fillers and original spelling in the extra text field.
    #[arg(long)]
    verbatim: bool,
}

pub fn run(args: Recognize) -> Result<()> {
    let dict = args.decoder.terms.load()?;
    let mut session = args.decoder.open(&dict)?;
    let emit = |event: AsrEvent| -> Result<()> {
        let mut json = serde_json::to_value(&event)?;
        if args.verbatim {
            json["text"] = event.raw_text.into();
        } else {
            match dict.clean(&event.raw_text, args.decoder.terms.project.as_deref()) {
                Ok(clean) => json["text"] = clean.into(),
                Err(_) => {
                    json["text"] = event.raw_text.into();
                    json["cleanup_fallback"] = true.into();
                }
            }
        }
        print_json(&json)
    };
    args.input.visit(|samples| {
        for event in session.push(samples)? {
            emit(event)?;
        }
        Ok(())
    })?;
    for event in session.finish()? {
        emit(event)?;
    }
    Ok(())
}
