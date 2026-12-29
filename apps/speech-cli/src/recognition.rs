use super::{Result, Terms, print_json};
use clap::Args;
use speech_runtime::asr::{
    AsrEngine, AsrEvent, AsrSession, ContextSelection, Language, SessionConfig, TinyAsr,
};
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
    /// Session hotword. Repeat in priority order, ahead of dictionary hints.
    #[arg(long)]
    hotword: Vec<String>,
    /// Approved text for this session. Repeat in priority order after hotwords.
    #[arg(long)]
    context: Vec<String>,
    /// Shared graph score for hotwords and approved text, greater than 0 and at most 8.
    #[arg(long, default_value_t = SessionConfig::default().context_score)]
    context_score: f32,
    /// Expire approved text at this exclusive 16 kHz session frame (0 expires immediately).
    #[arg(long)]
    context_until_frame: Option<u64>,
    /// Print selected sources, indexes and omission counts to stderr, excluding text.
    #[arg(long)]
    context_report: bool,
    #[command(flatten)]
    pub terms: Terms,
}

impl Decoder {
    fn selection(&self, dict: &Dictionary) -> Result<ContextSelection> {
        let config = SessionConfig {
            beam: self.beam,
            hotwords: self.hotword.clone(),
            context: self.context.clone(),
            context_score: self.context_score,
            context_until_frame: self.context_until_frame,
        };
        Ok(config.select_context(&dict.asr_hints(self.terms.project.as_deref()))?)
    }

    pub fn open(&self, dict: &Dictionary) -> Result<AsrSession> {
        let selection = self.selection(dict)?;
        if self.context_report {
            eprintln!("{}", serde_json::to_string(&selection)?);
        }
        let model = TinyAsr::load(&self.models, self.language, self.threads)?;
        Ok(model.create_session(selection.session_config())?)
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

#[cfg(test)]
mod tests {
    use super::*;
    use crate::{Cli, Command, desktop::DeviceCommand};
    use clap::Parser;

    fn decode(flags: &[&str]) -> Result<Decoder> {
        let args = ["speech", "asr", "--file", "fixture.wav"]
            .into_iter()
            .chain(flags.iter().copied());
        let Command::Desktop(DeviceCommand::Asr(args)) = Cli::try_parse_from(args)?.command else {
            panic!("expected the ASR command");
        };
        Ok(args.decoder)
    }

    #[test]
    fn context_flags_use_the_scoped_dictionary_and_one_session_config() -> Result<()> {
        let decoder = decode(&[
            "--hotword",
            "Zipformer",
            "--hotword",
            "PyTorch",
            "--context",
            "local runtime",
            "--context-score",
            "2.5",
            "--context-until-frame",
            "700",
            "--beam",
            "1",
            "--project",
            "speech",
            "--context-report",
        ])?;
        let dict = Dictionary::from_json(
            r#"{
            "entries": [
                {"preferred":"Global", "asr_hints":["PyTorch", "Rust"]},
                {"preferred":"Local", "asr_hints":["TinyASR"], "project":"speech"},
                {"preferred":"Other", "asr_hints":["Private"], "project":"other"}
            ]
        }"#,
        )?;
        let selection = decoder.selection(&dict)?;
        let config = selection.session_config();
        assert!(decoder.context_report);
        assert_eq!(config.beam, 1);
        assert_eq!(config.hotwords, ["Zipformer", "PyTorch", "Rust", "TinyASR"]);
        assert_eq!(config.context, ["local runtime"]);
        assert_eq!(config.context_score, 2.5);
        assert_eq!(config.context_until_frame, Some(700));
        assert_eq!(selection.duplicates, 1);
        Ok(())
    }

    #[test]
    fn context_flags_default_and_reject_invalid_values_before_loading_a_model() -> Result<()> {
        let dict = Dictionary::default();
        let decoder = decode(&[])?;
        assert!(!decoder.context_report);
        let config = decoder.selection(&dict)?.session_config();
        assert_eq!(config.context_score, 1.3);
        assert_eq!(config.context_until_frame, None);
        assert!(decode(&["--context-until-frame=-1"]).is_err());
        for flag in [
            "--context-score=NaN",
            "--context-score=0",
            "--context-score=8.1",
            "--context-until-frame=57600001",
        ] {
            let error = decode(&[flag])?.open(&dict).err().expect("invalid context");
            assert!(error.to_string().contains("invalid ASR input"));
        }
        Ok(())
    }
}
