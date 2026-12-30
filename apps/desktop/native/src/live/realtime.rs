use super::{Control, Host, Output, Result, Terms, recognition, synthesis};
use serde::{Deserialize, Serialize};
use serde_json::Value;
use speech_runtime::{
    Event, RequestId, SpeechError,
    asr::{AsrEngine, Language},
    audio::AudioError,
    dictation::MAX_TEXT_BYTES,
    live::{self, Error, LiveEvent},
    reply::ReplyConfig,
    responder::{EchoResponder, HttpResponder, MockResponder, Responder},
    turn::{Action, BLOCK_MS},
};
use std::{
    collections::VecDeque,
    env,
    sync::atomic::Ordering,
    time::{Duration, Instant},
};

mod monitor;
use monitor::{Monitor, ReplyContext};

#[derive(Default, Clone, Copy, Deserialize, Serialize)]
#[serde(rename_all = "snake_case")]
enum Mode {
    #[default]
    Echo,
    Fixed,
    Http,
    Provider,
}

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
pub(crate) struct Options {
    language: String,
    speech_language: String,
    #[serde(default)]
    tts_engine: synthesis::Engine,
    mili_voice: Option<speech_runtime::tts::MiliVoice>,
    device: Option<u32>,
    output_device: Option<u32>,
    terms: Terms,
    #[serde(default)]
    responder: Mode,
    #[serde(default)]
    reply: String,
    #[serde(default)]
    endpoint: String,
    #[serde(default)]
    model: String,
    #[serde(default)]
    provider: String,
    #[serde(default)]
    voice_mode: bool,
    #[serde(default)]
    remember_turns: bool,
}

// Compare the exact operator-configured destination before even reading a key.
fn api_key(endpoint: &str, read: impl Fn(&str) -> Option<String>) -> Option<String> {
    if read("SPEECH_HTTP_ENDPOINT").as_deref() != Some(endpoint) {
        return None;
    }
    read("SPEECH_HTTP_API_KEY").filter(|key| !key.is_empty())
}

struct Selected {
    client: Box<dyn Responder + Send>,
    context: ReplyContext,
}

impl Options {
    fn responder(&self, catalog: &super::providers::Catalog) -> Result<Selected> {
        let http = |client: HttpResponder| {
            let client = client
                .with_voice_mode(self.voice_mode)
                .with_history(self.remember_turns);
            let mut context = ReplyContext::new(self);
            context.set_http(&client);
            Ok(Selected {
                client: Box::new(client),
                context,
            })
        };
        match self.responder {
            Mode::Echo => Ok(Selected {
                client: Box::new(EchoResponder),
                context: ReplyContext::new(self),
            }),
            Mode::Provider => {
                if !self.endpoint.is_empty() || !self.reply.is_empty() {
                    return Err("provider");
                }
                http(catalog.responder(&self.provider, &self.model)?)
            }
            Mode::Fixed => {
                if self.reply.trim().is_empty()
                    || self.reply.len() > MAX_TEXT_BYTES
                    || self.reply.contains('\0')
                {
                    return Err("text");
                }
                Ok(Selected {
                    client: Box::new(MockResponder(self.reply.clone())),
                    context: ReplyContext::new(self),
                })
            }
            Mode::Http => {
                if self.endpoint.len() > 4096
                    || self.endpoint.contains(['@', '#'])
                    || self.model.len() > 256
                    || self.model.chars().any(char::is_control)
                {
                    return Err("responder");
                }
                let key = api_key(&self.endpoint, |name| env::var(name).ok());
                let client =
                    HttpResponder::new(&self.endpoint, &self.model, key, Duration::from_secs(30))
                        .map_err(|_| "responder")?;
                http(client)
            }
        }
    }

    pub(super) fn start(self, host: &mut Host, id: u32) -> Result<Value> {
        let language: Language = self.language.parse().map_err(|_| "language")?;
        if self.language != language.as_str() {
            return Err("language");
        }
        let voice = self
            .tts_engine
            .select(&self.speech_language, self.mili_voice)?;
        let device = host.device(self.device, true)?;
        let output = host.device(self.output_device, false)?;
        let Selected { client, context } = self.responder(&host.providers)?;
        let speech_language = self.speech_language;
        host.start(id, move |control| {
            {
                let mut progress = control.progress.lock().map_err(|_| "worker")?;
                if control.stopping() {
                    return Ok(Output::Stopped);
                }
                progress.realtime = Some(Snapshot {
                    monitor: Monitor::new(context),
                    ..Snapshot::default()
                });
            }
            let dictionary = self.terms.load()?;
            let project = self.terms.project.as_deref();
            let session = recognition::config(&dictionary, project)?;
            if let Some(snapshot) = &mut control.progress.lock().map_err(|_| "worker")?.realtime {
                snapshot
                    .monitor
                    .context
                    .hotwords
                    .clone_from(&session.hotwords);
            }
            let config = live::Config {
                duration: Duration::from_secs(3600),
                device: device.as_deref(),
                output_device: output.as_deref(),
                minimum_rms: 0.015,
                mic_delay_ms: None,
                reply: ReplyConfig {
                    language: &speech_language,
                    seed: 42,
                    dictionary: &dictionary,
                    project,
                },
            };
            let result = live::run(
                config,
                || {
                    setup_time(control, true, || {
                        let engine =
                            recognition::model(language).map_err(|e| Error::AsrSetup(e.into()))?;
                        engine
                            .create_session(session)
                            .map_err(|_| Error::AsrSetup("asr_model".into()))
                    })
                },
                || {
                    setup_time(control, false, || {
                        voice
                            .open(&speech_language)
                            .map_err(|e| Error::TtsSetup(e.into()))
                    })
                },
                client,
                || control.stopping() || control.disconnected(),
                |event| publish(control, event),
            );
            let mut progress = control.progress.lock().map_err(|_| "worker")?;
            progress.listening = false;
            if let Some(snapshot) = &mut progress.realtime {
                if let Err(error) = &result
                    && !control.stopping()
                {
                    snapshot.monitor.fail(error);
                }
                snapshot.finish();
            }
            match result {
                Ok(report) if report.capture.stats.clock_discontinuities != 0 => Err("device"),
                Ok(_) => Ok(Output::Finished),
                Err(Error::Audio(AudioError::Cancelled)) => Ok(Output::Stopped),
                Err(Error::AsrSetup(_) | Error::TtsSetup(_)) if control.stopping() => {
                    Ok(Output::Stopped)
                }
                Err(error) => Err(fault(&error)),
            }
        })
    }
}

fn setup_time<T>(
    control: &Control,
    asr: bool,
    load: impl FnOnce() -> live::Result<T>,
) -> live::Result<T> {
    let start = Instant::now();
    let result = load();
    let elapsed = start.elapsed().as_millis() as u64;
    if let Ok(mut progress) = control.progress.lock()
        && let Some(snapshot) = &mut progress.realtime
    {
        if asr {
            snapshot.monitor.asr_load_ms = Some(elapsed);
        } else {
            snapshot.monitor.tts_load_ms = Some(elapsed);
        }
    }
    result
}

fn fault(error: &Error) -> &'static str {
    match error {
        Error::AsrSetup(_) => "asr_model",
        Error::TtsSetup(reason) if reason == "language" => "language",
        Error::TtsSetup(reason) if reason == "mili_model" => "mili_model",
        Error::TtsSetup(_) => "tts_model",
        Error::Asr(_) => "asr",
        Error::Tts(error) => synthesis::fault(*error),
        Error::Responder(_) => "responder",
        Error::InputPressure(_) => "pressure",
        Error::Audio(AudioError::Overrun { .. }) => "overrun",
        Error::Audio(AudioError::Visitor(_)) => "realtime",
        Error::Audio(_) => "device",
        _ => "realtime",
    }
}

fn publish(control: &Control, event: LiveEvent<'_>) -> std::result::Result<(), SpeechError> {
    let mut progress = control
        .progress
        .lock()
        .map_err(|_| SpeechError::SchedulerClosed)?;
    if control.cancelled.load(Ordering::Acquire) {
        return Ok(());
    }
    if matches!(event, LiveEvent::Levels { .. }) {
        progress.listening = true;
    }
    if let Some(snapshot) = &mut progress.realtime {
        snapshot.update(event);
    }
    Ok(())
}

const MAX_MESSAGES: usize = 24;
const MAX_MESSAGE_BYTES: usize = 8192;
const MAX_LEVELS: usize = 96;

#[derive(Clone, Copy, Default, PartialEq, Serialize)]
#[serde(rename_all = "snake_case")]
enum Phase {
    #[default]
    Preparing,
    Listening,
    Thinking,
    Speaking,
    Paused,
}

#[derive(Clone, Copy, PartialEq, Serialize)]
#[serde(rename_all = "snake_case")]
enum State {
    Partial,
    Final,
    Interrupted,
}

#[derive(Clone, Serialize)]
struct Message {
    id: u64,
    role: &'static str,
    text: String,
    state: State,
}

impl Message {
    // Limit only presentation. Never rewrite the text sent to the responder or TTS.
    fn append(&mut self, text: &str) {
        let remaining = MAX_MESSAGE_BYTES - self.text.len();
        if text.len() <= remaining {
            self.text.push_str(text);
            return;
        }
        self.text
            .push_str(&text[..text.floor_char_boundary(remaining)]);
        self.text.truncate(
            self.text
                .floor_char_boundary(MAX_MESSAGE_BYTES - '…'.len_utf8()),
        );
        self.text.push('…');
    }
}

#[derive(Clone, Default, Serialize)]
pub(super) struct Snapshot {
    monitor: Monitor,
    phase: Phase,
    elapsed_ms: u64,
    turns: u64,
    interruptions: u64,
    first_pcm_ms: Option<u64>,
    input_levels: VecDeque<f32>,
    output_levels: VecDeque<f32>,
    messages: VecDeque<Message>,
    #[serde(skip)]
    request: Option<RequestId>,
    #[serde(skip)]
    next_id: u64,
    #[serde(skip)]
    peaks: [f32; 2],
}

impl Snapshot {
    pub(super) fn refresh_clock(&mut self) {
        self.monitor.tick();
    }

    fn levels(&mut self, input: f32, output: f32) {
        if self.phase == Phase::Preparing {
            self.phase = Phase::Listening;
        }
        self.elapsed_ms += BLOCK_MS;
        self.peaks[0] = self.peaks[0].max(input);
        self.peaks[1] = self.peaks[1].max(output);
        if self.elapsed_ms.is_multiple_of(4 * BLOCK_MS) {
            if self.input_levels.len() == MAX_LEVELS {
                self.input_levels.pop_front();
                self.output_levels.pop_front();
            }
            self.input_levels.push_back(self.peaks[0]);
            self.output_levels.push_back(self.peaks[1]);
            self.peaks = [0.; 2];
        }
    }

    fn add(&mut self, role: &'static str) -> &mut Message {
        if self.messages.len() == MAX_MESSAGES {
            self.messages.pop_front();
        }
        self.next_id += 1;
        self.messages.push_back_mut(Message {
            id: self.next_id,
            role,
            text: String::new(),
            state: State::Partial,
        })
    }

    fn user(&mut self, text: &str, commit: bool) {
        let draft = self
            .messages
            .back_mut()
            .filter(|m| m.role == "user" && m.state == State::Partial);
        if text.is_empty() {
            if draft.is_some() {
                self.messages.pop_back();
            }
            return;
        }
        let message = match draft {
            Some(message) => message,
            None => self.add("user"),
        };
        if message.text != text {
            message.text.clear();
            message.append(text);
        }
        if commit {
            message.state = State::Final;
        }
    }

    fn assistant(&mut self) -> Option<&mut Message> {
        self.messages
            .iter_mut()
            .rev()
            .find(|m| m.role == "assistant" && m.state == State::Partial)
    }

    fn end_reply(&mut self, state: State) {
        if let Some(message) = self.assistant() {
            message.state = state;
        }
        self.request = None;
        self.phase = Phase::Listening;
    }

    fn decision(&mut self, action: Action, request: Option<RequestId>, text: &str) {
        match action {
            Action::Respond { .. } if !text.is_empty() => {
                self.end_reply(State::Final);
                self.user(text, true);
                self.turns += 1;
                self.first_pcm_ms = None;
                self.request = request;
                self.phase = Phase::Thinking;
                self.add("assistant");
            }
            Action::Backchannel | Action::Resume => {
                self.user("", false);
                self.phase = if self.first_pcm_ms.is_some() {
                    Phase::Speaking
                } else {
                    Phase::Thinking
                };
            }
            Action::Interrupt => {
                self.interruptions += 1;
                self.end_reply(State::Interrupted);
                self.user(text, false);
            }
            _ => {
                if action == Action::Pause {
                    self.phase = Phase::Paused;
                }
                self.user(text, false);
            }
        }
    }

    fn update(&mut self, event: LiveEvent<'_>) {
        self.monitor.observe(&event);
        match event {
            LiveEvent::Levels { input, output } => self.levels(input, output),
            LiveEvent::Decision {
                action,
                request,
                text,
                ..
            } => self.decision(action, request, text),
            LiveEvent::Delta { request, text } if self.request == Some(request) => {
                if let Some(message) = self.assistant() {
                    message.append(text);
                }
            }
            LiveEvent::FirstPcm { request, elapsed } if self.request == Some(request) => {
                self.first_pcm_ms = Some(elapsed.as_millis() as u64);
                if self.phase != Phase::Paused {
                    self.phase = Phase::Speaking;
                }
            }
            LiveEvent::Scheduler {
                event: Event::Invalidated(id),
                ..
            } if self.request == Some(id) => {
                self.end_reply(State::Interrupted);
            }
            LiveEvent::Playback { request, report } if self.request == Some(request) => {
                self.end_reply(if report.stats.cancelled {
                    State::Interrupted
                } else {
                    State::Final
                });
            }
            _ => (),
        }
    }

    fn finish(&mut self) {
        self.monitor.stop();
        self.end_reply(State::Interrupted);
        for message in &mut self.messages {
            if message.state == State::Partial {
                message.state = State::Interrupted;
            }
        }
    }
}

#[cfg(test)]
mod tests;
