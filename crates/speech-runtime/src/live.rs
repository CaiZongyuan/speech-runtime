//! Managed desktop duplex. The capture worker drives the 10 ms clock and DSP.
//! Model handles are opened, used and dropped on their respective workers.
mod control;
mod input;
mod reply;
#[cfg(test)]
mod tests;

use crate::{
    Event, RequestId, SegmentId, SpeechError,
    asr::{AsrError, AsrEventKind, AsrSession},
    audio::{self, AudioError, AudioReport, EchoCanceller, RenderReference},
    duplex::DuplexError,
    reply::ReplyConfig,
    responder::{Exchange, Responder, ResponseError},
    tts::{Boundary, GeneratedWord, TtsEngine, TtsError},
    turn::{Action, BLOCK_MS, Observation, voiced_16k},
    words::WordDelivery,
};
use control::{Control, Job};
use input::Utterance;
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

#[derive(Debug, thiserror::Error)]
pub enum Error {
    #[error("{0}")]
    State(&'static str),
    #[error("live ASR queue unavailable at frame {0}")]
    InputPressure(u64),
    #[error("ASR setup: {0}")]
    AsrSetup(String),
    #[error("TTS setup: {0}")]
    TtsSetup(String),
    #[error(transparent)]
    Asr(#[from] AsrError),
    #[error(transparent)]
    Tts(#[from] TtsError),
    #[error(transparent)]
    Responder(#[from] ResponseError),
    #[error(transparent)]
    Audio(#[from] AudioError),
    #[error(transparent)]
    Policy(#[from] DuplexError),
    #[error(transparent)]
    Runtime(#[from] SpeechError),
}

impl From<&'static str> for Error {
    fn from(reason: &'static str) -> Self {
        Self::State(reason)
    }
}

pub type Result<T> = std::result::Result<T, Error>;

pub struct Config<'a> {
    pub duration: Duration,
    pub device: Option<&'a str>,
    pub output_device: Option<&'a str>,
    pub minimum_rms: f32,
    pub mic_delay_ms: Option<u16>,
    pub reply: ReplyConfig<'a>,
}

pub struct Report {
    pub capture: AudioReport,
    pub reference_blocks: u64,
    pub late_reference_blocks: u64,
}

/// Monotonic offsets from a committed reply. The model and output workers can overlap.
#[derive(Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord)]
#[cfg_attr(
    feature = "serde",
    derive(serde::Serialize),
    serde(rename_all = "snake_case")
)]
pub enum Stage {
    Worker,
    OutputReady,
    Request,
    ResponseHeaders,
    FirstEvent,
    FirstReasoning,
    FirstText,
    ResponseEnd,
    SynthesisEnd,
    FirstRender,
    PlaybackEnd,
}

/// Ordered worker observations. Text is borrowed for this call only. A decision
/// carries the current utterance, including provisional revisions. Only Respond
/// commits it to a responder. Reply deltas are generated text, not render proof.
pub enum LiveEvent<'a> {
    /// The exact prior exchanges selected for this committed request.
    History {
        request: RequestId,
        exchanges: &'a [Exchange],
    },
    ReasoningTokens {
        request: RequestId,
        count: u64,
    },
    Stage {
        request: RequestId,
        stage: Stage,
        elapsed: Duration,
    },
    /// Exact segment after dictionary expansion. Keep it local and opt in to text logging.
    Segment {
        request: RequestId,
        segment: SegmentId,
        reason: Boundary,
        text: &'a str,
        elapsed: Duration,
    },
    /// The model ended its reply with no pronounceable segment.
    NoSpeech {
        request: RequestId,
    },
    Recognition {
        at_ms: u64,
        update: &'a AsrEventKind,
    },
    /// Raw capture and final device output peaks for one block, in [0, 1].
    Levels {
        input: f32,
        output: f32,
    },
    Decision {
        observation: Observation,
        action: Action,
        request: Option<RequestId>,
        submitted_source_frames: Option<u64>,
        text: &'a str,
    },
    Scheduler {
        at_ms: u64,
        event: Event,
        submitted_source_frames: Option<u64>,
    },
    Delta {
        request: RequestId,
        text: &'a str,
    },
    /// Time from the turn decision to the first accepted PCM for this generation.
    FirstPcm {
        request: RequestId,
        elapsed: Duration,
    },
    Generated {
        at_ms: u64,
        word: &'a GeneratedWord,
    },
    Delivery {
        at_ms: u64,
        word: WordDelivery,
    },
    Playback {
        request: RequestId,
        report: &'a AudioReport,
    },
}

fn recognize(
    mut session: AsrSession,
    input: Receiver<[f32; 160]>,
    output: SyncSender<AsrEventKind>,
    ready: SyncSender<()>,
    stop: &AtomicBool,
) -> Result<()> {
    ready.send(()).map_err(|_| "startup cancelled")?;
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

fn peak(samples: &[f32]) -> f32 {
    samples.iter().map(|v| v.abs()).fold(0., f32::max).min(1.)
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
    fn clean(&mut self, samples: &[f32], capture: Instant) -> Result<([f32; 160], f32)> {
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
                        .try_into()
                        .map_err(|_| Error::State("render delay out of range"))?;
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
        Ok((clean, peak(&render)))
    }

    fn tick(
        &mut self,
        args: &Config<'_>,
        control: &Mutex<Control<'_>>,
        samples: &[f32],
        captured: Instant,
    ) -> Result<()> {
        let capture = args.mic_delay_ms.map_or(captured, |ms| {
            Instant::now() - Duration::from_millis(u64::from(ms))
        });
        let (block, output_peak) = self.clean(samples, capture)?;
        let at_ms = self.frame / 160 * BLOCK_MS;
        let voiced = voiced_16k(&block, args.minimum_rms);
        if voiced {
            self.utterance
                .voice(at_ms, control.lock().unwrap().playing());
        }
        for event in self.recognition.try_iter() {
            control.lock().unwrap().log(LiveEvent::Recognition {
                at_ms,
                update: &event,
            });
            self.utterance.update(event);
        }
        let (evidence, eou, text) = self.utterance.policy_observation(at_ms);
        {
            let mut state = control.lock().unwrap();
            if state.stopped() {
                return Err("reply worker stopped".into());
            }
            if state.trace_failed {
                return Err("live event output unavailable".into());
            }
            state.log(LiveEvent::Levels {
                input: peak(samples),
                output: output_peak,
            });
            let action = state.observe(at_ms, voiced, evidence, eou, text)?;
            self.utterance.advance(action, at_ms, state.replying());
        }
        self.audio
            .try_send(block)
            .map_err(|_| Error::InputPressure(self.frame))?;
        self.frame += 160;
        Ok(())
    }
}

/// Run until the duration elapses, the host requests cancellation, or a worker
/// fails. Both models must be ready before capture opens. The observer runs on
/// serialized control workers, never on audio callbacks. It must return promptly
/// (e.g. try_send into a bounded channel). An observer error stops the session.
/// Cancellation returns AudioError::Cancelled after joining all workers.
pub fn run<T: TtsEngine>(
    config: Config<'_>,
    open_asr: impl FnOnce() -> Result<AsrSession> + Send,
    open_tts: impl FnOnce() -> Result<T> + Send,
    responder: Box<dyn Responder + Send>,
    stopped: impl Fn() -> bool,
    observe: impl FnMut(LiveEvent<'_>) -> std::result::Result<(), SpeechError> + Send,
) -> Result<Report> {
    if !(Duration::from_millis(10)..=Duration::from_secs(3600)).contains(&config.duration)
        || !(0. < config.minimum_rms && config.minimum_rms < 1.)
        || config.mic_delay_ms.is_some_and(|ms| ms > 500)
    {
        return Err("invalid live capture configuration".into());
    }
    if stopped() {
        return Err(AudioError::Cancelled.into());
    }
    let (audio, input) = sync_channel(100);
    let (output, recognition) = sync_channel(64);
    let (reference_tx, references) = sync_channel(2);
    let (jobs, requests) = sync_channel(1);
    let (ready, startup) = sync_channel(2);
    let control = Mutex::new(Control::new(jobs, observe)?);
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
    let stop_asr = AtomicBool::new(false);
    thread::scope(|scope| {
        let asr_ready = ready.clone();
        let stopping = &stop_asr;
        let asr = scope.spawn(move || recognize(open_asr()?, input, output, asr_ready, stopping));
        let controller = &control;
        let settings = &config;
        let worker = scope.spawn(move || {
            let engine = open_tts()?;
            ready.send(()).map_err(|_| "startup cancelled")?;
            drop(ready);
            reply::worker(
                settings,
                engine,
                responder,
                requests,
                reference_tx,
                controller,
            )
        });
        let result = if startup.recv().is_ok() && startup.recv().is_ok() {
            audio::visit_mic_16k_until(
                config.duration,
                config.device,
                stopped,
                |samples, captured| {
                    if asr.is_finished() || worker.is_finished() {
                        return Err(AudioError::Visitor("live worker exited".into()));
                    }
                    capture
                        .tick(&config, &control, samples, captured)
                        .map_err(|e| AudioError::Visitor(e.to_string()))
                },
            )
        } else {
            Err(AudioError::Visitor("live worker failed to start".into()))
        };
        stop_asr.store(true, Ordering::Release);
        let shutdown = control.lock().unwrap().stop();
        let reference_blocks = capture.reference_blocks;
        let late_reference_blocks = capture.late_reference_blocks;
        drop(capture);
        let recognition = asr.join();
        let playback = worker.join();
        recognition.map_err(|_| "live ASR worker panicked")??;
        playback.map_err(|_| "live reply worker panicked")??;
        shutdown?;
        let capture = result?;
        let state = control.lock().unwrap();
        if !state.idle() || state.trace_failed {
            return Err("incomplete live shutdown or event stream".into());
        }
        Ok(Report {
            capture,
            reference_blocks,
            late_reference_blocks,
        })
    })
}
