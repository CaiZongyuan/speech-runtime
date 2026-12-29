//! Desktop microphone host. The input visitor owns DSP and the turn clock.
mod control;
mod input;
mod reply;
#[cfg(test)]
mod tests;

use super::{Result, print_json, recognition::Decoder, synthesis::Voice};
use clap::Args;
use control::{Control, Job};
use input::Utterance;
use serde_json::json;
use speech_runtime::{
    asr::AsrEventKind,
    audio::{self, AudioError, EchoCanceller, RenderReference},
    responder::{MockResponder, Responder},
    turn::{BLOCK_MS, voiced_16k},
};
use std::{
    sync::{
        Mutex,
        atomic::{AtomicBool, Ordering},
        mpsc::{Receiver, SyncSender, TrySendError, sync_channel},
    },
    task::Poll,
    thread,
    time::{Duration, Instant},
};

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

fn recognize(
    decoder: &Decoder,
    input: Receiver<[f32; 160]>,
    output: SyncSender<AsrEventKind>,
    ready: SyncSender<()>,
    stop: &AtomicBool,
) -> Result<()> {
    let mut session = decoder.open(&decoder.terms.load()?)?;
    ready.send(())?;
    drop(ready);
    for block in input {
        if stop.load(Ordering::Acquire) {
            break;
        }
        for event in session.push(&block)? {
            match output.try_send(event.kind) {
                Ok(()) => (),
                Err(TrySendError::Full(_)) => return Err("live ASR event queue full".into()),
                Err(TrySendError::Disconnected(_)) => return Ok(()),
            }
        }
    }
    session.cancel()?;
    Ok(())
}

struct Capture {
    echo: EchoCanceller,
    reference: Option<RenderReference>,
    references: Receiver<RenderReference>,
    audio: SyncSender<[f32; 160]>,
    recognition: Receiver<AsrEventKind>,
    utterance: Utterance,
    frame: u64,
    reference_blocks: u64,
    late_reference_blocks: u64,
}

impl Capture {
    fn clean(&mut self, samples: &[f32], capture: Instant) -> Result<[f32; 160]> {
        let mut input = [0.; 160];
        input[..samples.len()].copy_from_slice(samples);
        let mut render = [0.; 160];
        let mut delay = 0;
        loop {
            if self.reference.is_none() {
                self.reference = self.references.try_recv().ok();
            }
            let Some(reference) = &mut self.reference else {
                break;
            };
            match reference.try_next_16k()? {
                Poll::Pending => break,
                Poll::Ready(None) => self.reference = None,
                Poll::Ready(Some(block)) => {
                    if block.predicted_playback < capture {
                        self.late_reference_blocks += 1;
                    }
                    delay = block
                        .predicted_playback
                        .saturating_duration_since(capture)
                        .as_millis()
                        .try_into()?;
                    render = block.samples;
                    self.reference_blocks += 1;
                    break;
                }
            }
        }
        let mut clean = self.echo.process(self.frame, delay, &render, &input)?;
        for sample in &mut clean {
            *sample = sample.clamp(-1., 1.);
        }
        Ok(clean)
    }

    fn tick(
        &mut self,
        args: &Talk,
        control: &Mutex<Control>,
        samples: &[f32],
        captured: Instant,
    ) -> Result<()> {
        let capture = args.mic_delay_ms.map_or(captured, |ms| {
            Instant::now() - Duration::from_millis(u64::from(ms))
        });
        let block = self.clean(samples, capture)?;
        let at_ms = self.frame / 160 * BLOCK_MS;
        let voiced = voiced_16k(&block, args.minimum_rms);
        if voiced {
            self.utterance
                .voice(at_ms, control.lock().unwrap().replying());
        }
        for event in self.recognition.try_iter() {
            if args.show_text {
                control.lock().unwrap().log(json!({
                    "type":"recognition", "at_ms":at_ms, "update":event,
                }));
            }
            self.utterance.update(event);
        }
        let (evidence, eou, text) = self.utterance.observation();
        {
            let mut state = control.lock().unwrap();
            if state.stopped() {
                return Err("reply worker stopped".into());
            }
            if state.trace_failed {
                return Err("live event output unavailable".into());
            }
            let action = state.observe(at_ms, voiced, evidence, eou, text)?;
            self.utterance.advance(action, at_ms, state.replying());
        }
        self.audio
            .try_send(block)
            .map_err(|error| format!("live ASR at frame {}: {error}", self.frame))?;
        self.frame += 160;
        Ok(())
    }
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
    let (audio, input) = sync_channel(100);
    let (output, recognition) = sync_channel(64);
    let (reference_tx, references) = sync_channel(2);
    let (jobs, requests) = sync_channel(1);
    let (trace, events) = sync_channel(128);
    let (ready, startup) = sync_channel(2);
    let mut control = Control::new(jobs, trace)?;
    control.show_text = args.show_text;
    let recorder = args
        .turn_trace
        .as_deref()
        .map(|path| crate::turn_trace::Recorder::new(path, false))
        .transpose()?;
    let control_log = recorder.map(|mut writer| {
        let (sender, receiver) = sync_channel(256);
        control.turns = Some(sender);
        thread::spawn(move || {
            for (observation, action) in receiver {
                writer
                    .append(observation, action)
                    .map_err(|err| err.to_string())?;
            }
            Ok::<_, String>(writer)
        })
    });
    let control = Mutex::new(control);
    let mut capture = Capture {
        echo: EchoCanceller::new()?,
        reference: None,
        references,
        audio,
        recognition,
        utterance: Utterance::default(),
        frame: 0,
        reference_blocks: 0,
        late_reference_blocks: 0,
    };
    let logger = thread::spawn(move || {
        for event in events {
            print_json(&event).map_err(|e| e.to_string())?;
        }
        Ok::<_, String>(())
    });
    let stop_asr = AtomicBool::new(false);
    let (result, stopped, blocks, recognition, playback) = thread::scope(|scope| {
        let asr_ready = ready.clone();
        let stopping = &stop_asr;
        let decoder = &args.decoder;
        let asr = scope.spawn(move || {
            recognize(decoder, input, output, asr_ready, stopping).map_err(|e| e.to_string())
        });
        let controller = &control;
        let voice = &args.voice;
        let device = args.output_device.as_deref();
        let worker = scope.spawn(move || {
            reply::worker(
                voice,
                responder,
                device,
                requests,
                reference_tx,
                controller,
                ready,
            )
            .map_err(|e| e.to_string())
        });
        let result = if startup.recv().is_ok() && startup.recv().is_ok() {
            audio::visit_mic_16k_timed(duration, args.device.as_deref(), |samples, captured| {
                if asr.is_finished() || worker.is_finished() {
                    return Err(AudioError::Visitor("live worker exited".into()));
                }
                capture
                    .tick(&args, &control, samples, captured)
                    .map_err(|e| AudioError::Visitor(e.to_string()))
            })
        } else {
            Err(AudioError::Visitor("live worker failed to start".into()))
        };
        stop_asr.store(true, Ordering::Release);
        let stopped = control.lock().unwrap().stop();
        let blocks = (capture.reference_blocks, capture.late_reference_blocks);
        drop(capture);
        (result, stopped, blocks, asr.join(), worker.join())
    });
    let state = control.into_inner().unwrap();
    let settled = state.idle();
    let trace_failed = state.trace_failed;
    drop(state);
    let recorder = control_log
        .map(|handle| handle.join().map_err(|_| "policy trace worker panicked")?)
        .transpose()?;
    logger.join().map_err(|_| "live trace worker panicked")??;
    recognition.map_err(|_| "live ASR worker panicked")??;
    playback.map_err(|_| "live reply worker panicked")??;
    stopped?;
    let report = result?;
    if !settled || trace_failed {
        return Err("incomplete live shutdown or event stream".into());
    }
    print_json(
        &json!({"type":"capture", "report":report, "reference_blocks":blocks.0,
            "late_reference_blocks":blocks.1,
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
