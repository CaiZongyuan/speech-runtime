use super::{Error, HttpResponder, LiveEvent, Mode, Options, fault, synthesis::Engine};
use serde::Serialize;
use speech_runtime::{
    RequestId,
    live::Stage,
    responder::{Exchange, HttpProtocol},
    tts::{MiliVoice, TtsError},
    turn::{Action, BLOCK_MS, Endpoint, Observation, Thresholds},
};
use std::{
    collections::{BTreeMap, VecDeque},
    time::Instant,
};

const MAX_TURNS: usize = 10;
const MAX_PREVIEW: usize = 4096;

#[derive(Clone, Default, Serialize)]
pub(super) struct ReplyContext {
    mode: Mode,
    model: Option<String>,
    provider: Option<String>,
    origin: Option<String>,
    protocol: Option<&'static str>,
    instructions: Option<&'static str>,
    requested_effort: Option<&'static str>,
    language: String,
    speech_language: String,
    tts_engine: Engine,
    mili_voice: Option<MiliVoice>,
    pub hotwords: Vec<String>,
}

impl ReplyContext {
    pub fn new(options: &Options) -> Self {
        Self {
            mode: options.responder,
            model: matches!(options.responder, Mode::Provider | Mode::Http)
                .then(|| options.model.clone()),
            provider: matches!(options.responder, Mode::Provider).then(|| options.provider.clone()),
            language: options.language.clone(),
            speech_language: options.speech_language.clone(),
            tts_engine: options.tts_engine,
            mili_voice: matches!(options.tts_engine, Engine::Mili)
                .then(|| options.mili_voice.unwrap_or_default()),
            ..Self::default()
        }
    }

    pub fn set_http(&mut self, client: &HttpResponder) {
        self.origin = Some(client.origin());
        self.instructions = client.instructions();
        self.requested_effort = client.requested_effort();
        self.protocol = Some(match client.protocol() {
            HttpProtocol::ChatCompletions => "Chat Completions",
            HttpProtocol::Responses => "OpenAI Responses",
            HttpProtocol::AnthropicMessages => "Anthropic Messages",
        });
    }
}

#[derive(Clone, Copy, PartialEq, Serialize)]
#[serde(rename_all = "snake_case")]
enum Status {
    Running,
    Completed,
    Interrupted,
    Failed,
    Silent,
}

#[derive(Clone, Serialize)]
struct Turn {
    #[serde(skip)]
    request: RequestId,
    #[serde(skip)]
    started: Instant,
    number: u64,
    status: Status,
    elapsed_ms: u64,
    endpoint: Endpoint,
    speech_ms: Option<u64>,
    asr_ms: Option<u64>,
    endpoint_ms: Option<u64>,
    offsets: BTreeMap<Stage, u64>,
    first_segment_ms: Option<u64>,
    first_pcm_ms: Option<u64>,
    input: String,
    reply: String,
    spoken: String,
    segments: u64,
    first_boundary: Option<String>,
    failed_segment: Option<u64>,
    fault: Option<&'static str>,
    status_code: Option<i32>,
    reasoning_tokens: Option<u64>,
    history: Vec<Exchange>,
}

fn append(target: &mut String, part: &str) {
    if target.len() >= MAX_PREVIEW {
        return;
    }
    let remaining = MAX_PREVIEW - target.len();
    if part.len() <= remaining {
        target.push_str(part);
    } else {
        target.push_str(&part[..part.floor_char_boundary(remaining)]);
        target.truncate(target.floor_char_boundary(MAX_PREVIEW - '…'.len_utf8()));
        target.push('…');
    }
}

#[derive(Default, Clone)]
struct Speech {
    start: Option<u64>,
    end: Option<u64>,
    partial: Option<u64>,
}

#[derive(Default, Clone, Serialize)]
pub(super) struct Monitor {
    pub context: ReplyContext,
    pub asr_load_ms: Option<u64>,
    pub tts_load_ms: Option<u64>,
    turns: VecDeque<Turn>,
    #[serde(skip)]
    speech: Speech,
}

impl Monitor {
    pub fn new(context: ReplyContext) -> Self {
        Self {
            context,
            ..Self::default()
        }
    }

    fn decision(
        &mut self,
        obs: &Observation,
        action: Action,
        request: Option<RequestId>,
        text: &str,
    ) {
        let now = obs.at_ms + BLOCK_MS;
        if obs.voiced {
            self.speech.start.get_or_insert(obs.at_ms);
            self.speech.end = Some(now);
        }
        if !text.is_empty() && self.speech.start.is_some() {
            self.speech.partial.get_or_insert(now);
        }
        match action {
            Action::Respond { turn, endpoint } => {
                let speech = std::mem::take(&mut self.speech);
                let Some(request) = request.filter(|_| !text.is_empty()) else {
                    return;
                };
                if self.turns.len() == MAX_TURNS {
                    self.turns.pop_front();
                }
                let mut input = String::new();
                append(&mut input, text);
                self.turns.push_back(Turn {
                    request,
                    number: turn.0,
                    status: Status::Running,
                    started: Instant::now(),
                    elapsed_ms: 0,
                    endpoint,
                    speech_ms: speech
                        .start
                        .zip(speech.end)
                        .map(|(start, end)| end.saturating_sub(start)),
                    asr_ms: speech
                        .start
                        .zip(speech.partial)
                        .map(|(start, first)| first.saturating_sub(start)),
                    endpoint_ms: speech.end.map(|end| now.saturating_sub(end)),
                    offsets: BTreeMap::new(),
                    first_segment_ms: None,
                    first_pcm_ms: None,
                    input,
                    reply: String::new(),
                    spoken: String::new(),
                    segments: 0,
                    first_boundary: None,
                    failed_segment: None,
                    fault: None,
                    status_code: None,
                    reasoning_tokens: None,
                    history: Vec::new(),
                });
            }
            Action::Interrupt => self.stop(),
            Action::Resume | Action::Backchannel => self.speech = Speech::default(),
            Action::Wait
                if self.speech.end.is_some_and(|end| {
                    now.saturating_sub(end) >= u64::from(Thresholds::default().silence_ms)
                }) =>
            {
                self.speech = Speech::default();
            }
            _ => (),
        }
    }

    pub fn observe(&mut self, event: &LiveEvent<'_>) {
        if let LiveEvent::Decision {
            observation,
            action,
            request,
            text,
            ..
        } = event
        {
            self.decision(observation, *action, *request, text);
            return;
        }
        let request = match event {
            LiveEvent::Stage { request, .. }
            | LiveEvent::History { request, .. }
            | LiveEvent::ReasoningTokens { request, .. }
            | LiveEvent::Segment { request, .. }
            | LiveEvent::FirstPcm { request, .. }
            | LiveEvent::Delta { request, .. }
            | LiveEvent::NoSpeech { request } => request,
            _ => return,
        };
        let Some(turn) = self
            .turns
            .iter_mut()
            .rev()
            .find(|t| t.request == *request && t.status == Status::Running)
        else {
            return;
        };
        match event {
            LiveEvent::Stage { stage, elapsed, .. } => {
                let ms = elapsed.as_millis() as u64;
                turn.offsets.entry(*stage).or_insert(ms);
                if *stage == Stage::PlaybackEnd {
                    turn.status = Status::Completed;
                    turn.elapsed_ms = ms;
                }
            }
            LiveEvent::History { exchanges, .. } => turn.history = exchanges.to_vec(),
            LiveEvent::ReasoningTokens { count, .. } => turn.reasoning_tokens = Some(*count),
            LiveEvent::Delta { text, .. } => append(&mut turn.reply, text),
            LiveEvent::Segment {
                segment,
                text,
                reason,
                elapsed,
                ..
            } => {
                if turn.segments == 0 {
                    turn.first_segment_ms = Some(elapsed.as_millis() as u64);
                    turn.first_boundary = Some(format!("{reason:?}"));
                } else {
                    append(&mut turn.spoken, "\n");
                }
                turn.segments = segment.0;
                append(&mut turn.spoken, text);
            }
            LiveEvent::FirstPcm { elapsed, .. } => {
                turn.first_pcm_ms = Some(elapsed.as_millis() as u64)
            }
            LiveEvent::NoSpeech { .. } => {
                turn.status = Status::Silent;
                turn.elapsed_ms = turn.started.elapsed().as_millis() as u64;
            }
            _ => (),
        }
    }

    pub fn tick(&mut self) {
        for turn in &mut self.turns {
            if turn.status == Status::Running {
                turn.elapsed_ms = turn.started.elapsed().as_millis() as u64;
            }
        }
    }

    pub fn stop(&mut self) {
        self.tick();
        if let Some(last) = self.turns.back_mut()
            && last.status == Status::Running
        {
            last.status = Status::Interrupted;
        }
    }

    pub fn fail(&mut self, error: &Error) {
        self.tick();
        if let Some(turn) = self.turns.back_mut()
            && turn.status == Status::Running
        {
            turn.status = Status::Failed;
            turn.fault = Some(fault(error));
            if let Error::Tts(reason) = error {
                turn.failed_segment = (turn.segments > 0).then_some(turn.segments);
                if let TtsError::Native { status, .. } = reason {
                    turn.status_code = Some(*status);
                }
            }
        }
    }
}
