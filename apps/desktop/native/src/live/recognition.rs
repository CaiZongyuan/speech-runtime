use super::{Control, Output, Result, Terms};
use speech_runtime::{
    asr::{AsrEngine, AsrEvent, AsrSession, Language, SessionConfig, TinyAsr},
    audio::{self, AudioError},
    dictation::Dictionary,
};
use std::sync::atomic::Ordering;
use std::{env, path::PathBuf, time::Duration};

pub(super) fn config(dictionary: &Dictionary, project: Option<&str>) -> Result<SessionConfig> {
    let hotwords = dictionary.asr_hints(project);
    if hotwords.len() > 32 {
        return Err("dictionary");
    }
    Ok(SessionConfig {
        hotwords,
        ..Default::default()
    })
}

pub(super) fn model(language: Language) -> Result<TinyAsr> {
    let models = env::var_os("SPEECH_TINYASR_MODELS")
        .map(PathBuf::from)
        .filter(|p| p.is_absolute())
        .ok_or("asr_model")?;
    TinyAsr::load(models, language, 1).map_err(|_| "asr_model")
}

pub(super) fn run(
    control: &Control,
    language: Language,
    device: Option<String>,
    terms: Terms,
    clean: bool,
) -> Result<Output> {
    let dictionary = terms.load()?;
    let project = terms.project.as_deref();
    let config = config(&dictionary, project)?;
    if control.stopping() || control.disconnected() {
        return Ok(Output::Stopped);
    }
    let engine = model(language)?;
    if control.stopping() || control.disconnected() {
        return Ok(Output::Stopped);
    }
    let session = engine.create_session(config).map_err(|_| "asr_model")?;
    let mut capture = Capture::new(control, session, clean.then_some(&dictionary), project);
    if control.stopping() || control.disconnected() {
        return capture.cancel();
    }
    let mut failure = None;
    let result = audio::visit_mic_16k(Duration::from_secs(3600), device.as_deref(), |samples| {
        if control.stopping() || control.disconnected() {
            return Err(AudioError::Cancelled);
        }
        capture.push(samples).map_err(|reason| {
            failure = Some(reason);
            AudioError::Cancelled
        })
    });
    if control.disconnected() {
        return capture.cancel();
    }
    if let Some(reason) = failure {
        return Err(reason);
    }
    match result {
        Ok(_) | Err(AudioError::Cancelled) => capture.finish(),
        Err(AudioError::Overrun { .. }) => Err("overrun"),
        Err(_) => Err("device"),
    }
}

struct Capture<'a> {
    control: &'a Control,
    session: AsrSession,
    clean: Option<&'a Dictionary>,
    project: Option<&'a str>,
    peak: f32,
    blocks: u8,
    bytes: usize,
}

impl<'a> Capture<'a> {
    fn new(
        control: &'a Control,
        session: AsrSession,
        clean: Option<&'a Dictionary>,
        project: Option<&'a str>,
    ) -> Self {
        Self {
            control,
            session,
            clean,
            project,
            peak: 0.,
            blocks: 0,
            bytes: 0,
        }
    }

    fn push(&mut self, samples: &[f32]) -> Result<()> {
        self.peak = samples.iter().map(|x| x.abs()).fold(self.peak, f32::max);
        self.blocks += 1;
        if self.blocks == 4 {
            let mut progress = self.control.progress.lock().unwrap();
            progress.listening = true;
            if progress.levels.len() == 96 {
                progress.levels.pop_front();
            }
            progress.levels.push_back(self.peak.min(1.));
            self.peak = 0.;
            self.blocks = 0;
        }
        let events = self.session.push(samples).map_err(|_| "asr")?;
        self.publish(events)
    }

    fn publish(&mut self, events: Vec<AsrEvent>) -> Result<()> {
        for event in events {
            if self.control.disconnected() {
                break;
            }
            let mut row = serde_json::to_value(&event).map_err(|_| "asr")?;
            let text = match self.clean {
                Some(dict) => dict
                    .clean(&event.raw_text, self.project)
                    .unwrap_or_else(|_| {
                        row["cleanup_fallback"] = true.into();
                        event.raw_text
                    }),
                None => event.raw_text,
            };
            row["text"] = text.into();
            let line = row.to_string();
            self.bytes += line.len() + 1;
            if event.sequence > 4096 || line.len() > 65536 || self.bytes > crate::MAX_BYTES {
                return Err("trace_limit");
            }
            let mut progress = self.control.progress.lock().unwrap();
            if self.control.cancelled.load(Ordering::Acquire) {
                break;
            }
            if progress.jsonl.len() + line.len() + 1 > 256 * 1024 {
                return Err("pressure");
            }
            progress.jsonl.push_str(&line);
            progress.jsonl.push('\n');
        }
        Ok(())
    }

    fn finish(mut self) -> Result<Output> {
        let events = self.session.finish().map_err(|_| "asr")?;
        self.publish(events)?;
        Ok(Output::Finished)
    }

    fn cancel(mut self) -> Result<Output> {
        self.session.cancel().map_err(|_| "asr")?;
        Ok(Output::Stopped)
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::live::{Host, tests::wait_for_worker};
    use serde_json::{Value, json};
    use speech_runtime::{
        SessionId,
        asr::{AsrDecoder, AsrError, AsrEventKind, Word},
    };

    struct Decoder(usize);

    fn word(text: &str) -> Word {
        Word {
            text: text.into(),
            start: 0.,
            end: 0.03125,
            join: true,
        }
    }

    impl AsrDecoder for Decoder {
        fn push(&mut self, pcm: &[f32]) -> std::result::Result<Vec<AsrEventKind>, AsrError> {
            self.0 += pcm.len();
            if self.0 == 640 {
                Ok(vec![AsrEventKind::Partial {
                    open: vec![word("rust")],
                    tail: vec![],
                }])
            } else {
                Ok(vec![])
            }
        }

        fn finish(&mut self) -> std::result::Result<Vec<AsrEventKind>, AsrError> {
            Ok(vec![
                AsrEventKind::Commit {
                    words: vec![word("rust")],
                },
                AsrEventKind::Replace {
                    words: vec![word("New")],
                },
            ])
        }
    }

    fn session() -> AsrSession {
        AsrSession::new(SessionId(2), Language::En, Decoder(0), || 45_000_000)
    }

    #[test]
    fn one_stream_produces_the_ui_fixture_and_meter() {
        let mut host = Host::default();
        host.start(11, |control| {
            let dict = Dictionary::from_json(
                r#"{"entries":[{"preferred":"Rust","aliases":["rust"],"project":"sdk"}]}"#,
            )
            .unwrap();
            let mut capture = Capture::new(control, session(), Some(&dict), Some("sdk"));
            for sample in [0.25, -0.75, 0.5, 0.] {
                capture.push(&[sample; 160])?;
            }
            capture.finish()
        })
        .unwrap();
        wait_for_worker(&host);
        let reply = host.poll(11).unwrap();
        assert_eq!(reply["done"], true);
        assert_eq!(reply["levels"], json!([0.75]));
        let parse = |text: &str| {
            text.lines()
                .map(|line| serde_json::from_str::<Value>(line).unwrap())
                .collect::<Vec<_>>()
        };
        let fixture = include_str!("../../../src/test/recognition-v1.jsonl");
        assert_eq!(parse(reply["jsonl"].as_str().unwrap()), parse(fixture));
        assert_eq!(host.poll(11), Err("stale"));
    }

    #[test]
    fn slow_consumers_get_bounded_levels_and_explicit_trace_pressure() {
        let control = Control::new();
        let mut capture = Capture::new(&control, session(), None, None);
        for _ in 0..400 {
            capture.push(&[0.5; 160]).unwrap();
        }
        assert_eq!(control.progress.lock().unwrap().levels.len(), 96);
        control.progress.lock().unwrap().jsonl = "x".repeat(256 * 1024);
        assert!(matches!(capture.finish(), Err("pressure")));
    }
}
