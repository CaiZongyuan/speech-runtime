//! CLI presentation and opt-in trace recording for the managed duplex session.
use super::{Result, print_json, recognition::Decoder, synthesis::Voice};
use clap::Args;
use serde_json::{Value, json};
use speech_runtime::{
    SpeechError,
    live::{self, LiveEvent},
    reply::ReplyConfig,
    responder::{MockResponder, Responder},
    turn::{Action, POLICY_VERSION},
};
use std::{sync::mpsc::sync_channel, thread, time::Duration};

#[derive(Args)]
pub struct Talk {
    /// Include live recognition revisions and generated words in JSONL stdout.
    #[arg(long)]
    show_text: bool,
    /// Opt in to a new local file containing policy observations without PCM or text.
    #[arg(long)]
    turn_trace: Option<std::path::PathBuf>,
    /// Capture microphone audio and play replies for this session.
    #[arg(long, required = true)]
    mic: bool,
    /// Stop capture and cancel any outstanding reply after this many seconds.
    #[arg(long, default_value_t = 30.)]
    seconds: f64,
    /// Input device ID. Defaults to the system microphone.
    #[arg(long)]
    device: Option<String>,
    /// Output device ID. Defaults to the system speaker.
    #[arg(long)]
    output_device: Option<String>,
    /// Post-AEC voice threshold in normalized RMS units.
    #[arg(long, default_value_t = 0.015)]
    minimum_rms: f32,
    /// Optional calibration override for the age of capture at the DSP worker.
    #[arg(long, value_parser = clap::value_parser!(u16).range(0..=500))]
    mic_delay_ms: Option<u16>,
    /// Offline mock reply for each committed turn.
    #[arg(long)]
    reply: Option<String>,
    /// Send each committed turn to this OpenAI-compatible streaming URL.
    #[cfg(feature = "http-responder")]
    #[arg(long, requires = "http_model", conflicts_with = "reply")]
    http_endpoint: Option<String>,
    #[cfg(feature = "http-responder")]
    #[arg(long, requires = "http_endpoint")]
    http_model: Option<String>,
    #[command(flatten)]
    decoder: Decoder,
    #[command(flatten)]
    voice: Voice,
}

impl Talk {
    fn responder(&self) -> Result<Box<dyn Responder + Send>> {
        #[cfg(feature = "http-responder")]
        if let Some(url) = &self.http_endpoint {
            return Ok(Box::new(speech_runtime::responder::HttpResponder::new(
                url,
                self.http_model.as_deref().ok_or("missing --http-model")?,
                std::env::var("SPEECH_HTTP_API_KEY").ok(),
                Duration::from_secs(30),
            )?));
        }
        let default = if self.voice.lang.starts_with("zh") {
            "收到。请继续。"
        } else {
            "I heard you. Please continue."
        };
        let text = self.reply.as_deref().unwrap_or(default);
        if text.trim().is_empty() || text.len() > 65536 {
            return Err("expected 1–65536 bytes of mock reply text".into());
        }
        Ok(Box::new(MockResponder(text.into())))
    }
}

fn trace_row(event: LiveEvent<'_>, show_text: bool) -> Option<Value> {
    Some(match event {
        LiveEvent::ReasoningTokens { request, count } => json!({
            "type":"reasoning_tokens", "request":request, "count":count,
        }),
        LiveEvent::Stage {
            request,
            stage,
            elapsed,
        } => json!({
            "type":"stage", "request":request, "stage":stage, "elapsed_ms":elapsed.as_millis(),
        }),
        LiveEvent::FirstPcm { request, elapsed } => json!({
            "type":"stage", "request":request, "stage":"first_pcm", "elapsed_ms":elapsed.as_millis(),
        }),
        LiveEvent::Segment {
            request,
            segment,
            reason,
            text,
            elapsed,
        } => {
            let mut row = json!({"type":"segment","request":request,"segment":segment,
                "reason":format!("{reason:?}"),"elapsed_ms":elapsed.as_millis(),"characters":text.chars().count()});
            if show_text {
                row["text"] = json!(text);
            }
            row
        }
        LiveEvent::NoSpeech { request } => json!({"type":"no_speech","request":request}),
        LiveEvent::Recognition { at_ms, update } if show_text => json!({
            "type":"recognition", "at_ms":at_ms, "update":update,
        }),
        LiveEvent::Decision {
            observation,
            action,
            request,
            submitted_source_frames,
            ..
        } if action != Action::Wait => json!({
            "type":"action", "at_ms":observation.at_ms, "policy":POLICY_VERSION,
            "action":action, "request":request, "submitted_source_frames":submitted_source_frames,
        }),
        LiveEvent::Scheduler {
            at_ms,
            event,
            submitted_source_frames,
        } => json!({
            "type":"scheduler", "at_ms":at_ms, "event":event,
            "submitted_source_frames":submitted_source_frames,
        }),
        LiveEvent::Generated { at_ms, word } => {
            let mut row = json!({
                "type":"generated_word", "at_ms":at_ms, "request":word.request,
                "segment":word.segment, "index":word.index, "start_s":word.start_s, "end_s":word.end_s,
            });
            if show_text {
                row["text"] = Value::String(word.text.clone());
            }
            row
        }
        LiveEvent::Delivery { at_ms, word } => {
            let kind = if word.rendered_end_frame.is_some() {
                "rendered_word"
            } else {
                "unconfirmed_word"
            };
            json!({
                "type":kind, "at_ms":at_ms, "request":word.request,
                "segment":word.segment, "index":word.index,
                "estimated_end_frame_24k":word.rendered_end_frame,
            })
        }
        LiveEvent::Playback { request, report } => {
            json!({"type":"playback", "request":request, "report":report})
        }
        _ => return None,
    })
}

pub fn run(args: Talk) -> Result<()> {
    if !args.mic || !(0.01..=3600.).contains(&args.seconds) {
        return Err("talk requires --mic and 0.01–3600 seconds".into());
    }
    if !(0.0 < args.minimum_rms && args.minimum_rms < 1.0) {
        return Err("--minimum-rms must lie between 0 and 1".into());
    }
    let duration = Duration::try_from_secs_f64(args.seconds)?;
    let responder = args.responder()?;
    let dictionary = args.decoder.terms.load()?;
    let (trace, events) = sync_channel(128);
    let recorder = args
        .turn_trace
        .as_deref()
        .map(|path| crate::turn_trace::Recorder::new(path, false))
        .transpose()?;
    let mut turns = None;
    let control_log = recorder.map(|mut writer| {
        let (sender, receiver) = sync_channel(256);
        turns = Some(sender);
        thread::spawn(move || {
            for (observation, action) in receiver {
                writer
                    .append(observation, action)
                    .map_err(|err| err.to_string())?;
            }
            Ok::<_, String>(writer)
        })
    });
    let logger = thread::spawn(move || {
        for event in events {
            print_json(&event).map_err(|e| e.to_string())?;
        }
        Ok::<_, String>(())
    });
    let result = live::run(
        live::Config {
            duration,
            device: args.device.as_deref(),
            output_device: args.output_device.as_deref(),
            minimum_rms: args.minimum_rms,
            mic_delay_ms: args.mic_delay_ms,
            reply: ReplyConfig {
                language: &args.voice.lang,
                seed: args.voice.seed,
                dictionary: &dictionary,
                project: args.decoder.terms.project.as_deref(),
            },
        },
        || {
            args.decoder
                .open(&dictionary)
                .map_err(|e| live::Error::AsrSetup(e.to_string()))
        },
        || {
            args.voice
                .open()
                .map_err(|e| live::Error::TtsSetup(e.to_string()))
        },
        responder,
        || false,
        move |event| {
            if let LiveEvent::Decision {
                observation,
                action,
                ..
            } = &event
                && let Some(sender) = &turns
            {
                sender
                    .try_send((*observation, *action))
                    .map_err(|_| SpeechError::Backpressure)?;
            }
            if let Some(row) = trace_row(event, args.show_text) {
                trace.try_send(row).map_err(|_| SpeechError::Backpressure)?;
            }
            Ok(())
        },
    );
    let recorder = control_log
        .map(|handle| handle.join().map_err(|_| "policy trace worker panicked")?)
        .transpose()?;
    logger.join().map_err(|_| "live trace worker panicked")??;
    let live::Report {
        capture: report,
        reference_blocks,
        late_reference_blocks,
    } = result?;
    print_json(
        &json!({"type":"capture", "report":report, "reference_blocks":reference_blocks,
            "late_reference_blocks":late_reference_blocks,
            "estimated_mic_delay_ms":args.mic_delay_ms}),
    )?;
    if report.stats.clock_discontinuities != 0 {
        return Err("live capture clock discontinuity".into());
    }
    if let Some(writer) = recorder {
        writer.finish()?;
    }
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::{Cli, Command};
    use clap::Parser;
    use speech_runtime::{RequestId, SegmentId, asr::AsrEventKind, tts::GeneratedWord};

    #[test]
    fn talk_requires_mic_and_accepts_a_local_reply() {
        assert!(Cli::try_parse_from(["speech", "talk", "--seconds", "1"]).is_err());
        let cli = Cli::try_parse_from([
            "speech",
            "talk",
            "--mic",
            "--show-text",
            "--reply",
            "好。继续",
        ])
        .unwrap();
        let Command::Talk(args) = cli.command else {
            panic!()
        };
        assert!(args.responder().is_ok());
        assert!(args.show_text);
        assert_eq!(args.reply.as_deref(), Some("好。继续"));
    }

    #[test]
    fn trace_text_requires_explicit_opt_in() {
        let segment = || LiveEvent::Segment {
            request: RequestId::new(1, 1),
            segment: SegmentId(1),
            reason: speech_runtime::tts::Boundary::End,
            text: "private",
            elapsed: Duration::from_millis(75),
        };
        let numbers = trace_row(segment(), false).unwrap();
        assert_eq!(numbers["elapsed_ms"], 75);
        assert!(!numbers.to_string().contains("private"));
        assert_eq!(trace_row(segment(), true).unwrap()["text"], "private");
        let word = GeneratedWord {
            request: RequestId::new(1, 1),
            segment: SegmentId(1),
            index: 0,
            text: "private".into(),
            start_s: 0.,
            end_s: 0.2,
        };
        let generated = || LiveEvent::Generated {
            at_ms: 10,
            word: &word,
        };
        assert!(trace_row(generated(), false).unwrap().get("text").is_none());
        assert_eq!(trace_row(generated(), true).unwrap()["text"], "private");
        let recognition = || LiveEvent::Recognition {
            at_ms: 20,
            update: &AsrEventKind::Final,
        };
        assert!(trace_row(recognition(), false).is_none());
        assert_eq!(
            trace_row(recognition(), true).unwrap()["type"],
            "recognition"
        );
        assert!(
            trace_row(
                LiveEvent::Delta {
                    request: word.request,
                    text: "private"
                },
                true
            )
            .is_none()
        );
    }
}
