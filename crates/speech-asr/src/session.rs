use super::{AsrDecoder, AsrError, AsrEvent, AsrEventKind, Language, SAMPLE_RATE, Word};
use speech_core::{
    AudioFrame, ClockId, FramePosition, HostAudioStream, Pcm, SegmentId, SessionId, Transcript,
    TranscriptUpdate,
};

const SAMPLE_NS: u64 = 1_000_000_000 / SAMPLE_RATE as u64;
const MAX_TRANSCRIPT_BYTES: usize = 1 << 20;
const MAX_BATCH_BYTES: usize = 16 << 20;
const MAX_SAMPLES: u64 = 60 * 60 * SAMPLE_RATE as u64;
// TinyASR retains input since its last freeze, including long spans of silence.
// Bound the open window to 7.68 MB of f32 samples per session before allocation.
const OPEN_WINDOW: u64 = 120 * SAMPLE_RATE as u64;

#[derive(PartialEq)]
enum State {
    Active,
    Paused,
    Finished,
    Cancelled,
    Failed,
}

pub struct AsrSession {
    id: SessionId,
    language: Language,
    decoder: Option<Box<dyn AsrDecoder>>,
    state: State,
    stream: Option<HostAudioStream>,
    samples: u64,
    last_commit: u64,
    now_ns: Box<dyn Fn() -> u64>,
    sequence: u64,
    segment: SegmentId,
    transcript: Transcript,
}

impl AsrSession {
    /// Supply a monotonic observation clock, or a virtual clock for a fixture.
    pub fn new(
        id: SessionId,
        language: Language,
        decoder: impl AsrDecoder + 'static,
        now_ns: impl Fn() -> u64 + 'static,
    ) -> Self {
        Self {
            id,
            language,
            decoder: Some(Box::new(decoder)),
            state: State::Active,
            stream: None,
            samples: 0,
            last_commit: 0,
            now_ns: Box::new(now_ns),
            sequence: 0,
            segment: SegmentId(1),
            transcript: Transcript::new(id, MAX_TRANSCRIPT_BYTES),
        }
    }

    pub fn transcript(&self) -> &Transcript {
        &self.transcript
    }

    #[cfg(feature = "async-events")]
    pub(crate) fn is_terminal(&self) -> bool {
        matches!(
            self.state,
            State::Finished | State::Cancelled | State::Failed
        )
    }

    pub fn pause(&mut self) -> Result<(), AsrError> {
        self.require_active()?;
        self.state = State::Paused;
        Ok(())
    }

    pub fn resume(&mut self) -> Result<(), AsrError> {
        if self.state != State::Paused {
            return Err(AsrError::State("cannot resume outside a pause"));
        }
        self.state = State::Active;
        Ok(())
    }

    fn require_active(&self) -> Result<(), AsrError> {
        match self.state {
            State::Active => Ok(()),
            State::Paused => Err(AsrError::State("paused")),
            _ => Err(AsrError::State("closed")),
        }
    }

    /// Contiguous 16 kHz mono PCM with a sample-derived host clock. An empty slice is a no-op.
    pub fn push(&mut self, samples: &[f32]) -> Result<Vec<AsrEvent>, AsrError> {
        self.require_active()?;
        if samples.is_empty() {
            return Ok(Vec::new());
        }
        let position = FramePosition {
            clock: ClockId(0),
            first_frame: self.samples,
            timestamp_ns: self.samples * SAMPLE_NS,
            discontinuity: false,
        };
        let frame = AudioFrame::new(Pcm::F32(samples), SAMPLE_RATE, 1, position)
            .map_err(AsrError::Frame)?;
        self.push_audio(frame)
    }

    /// Timestamped host input. Validation errors reject the entire block before inference.
    /// A gap requires a fresh session so word times never silently bridge lost audio.
    pub fn push_audio(&mut self, frame: AudioFrame<'_>) -> Result<Vec<AsrEvent>, AsrError> {
        self.require_active()?;
        let Pcm::F32(samples) = frame.pcm() else {
            return Err(AsrError::Invalid("expected float PCM"));
        };
        if frame.format().sample_rate != SAMPLE_RATE || frame.format().channels != 1 {
            return Err(AsrError::Invalid("expected 16 kHz mono audio"));
        }
        if self.samples + u64::from(frame.frame_count()) > MAX_SAMPLES {
            return Err(AsrError::Invalid(
                "finish this session before exceeding one hour",
            ));
        }
        if self.samples - self.last_commit + u64::from(frame.frame_count()) > OPEN_WINDOW {
            return Err(AsrError::Model(speech_models::ModelError::Limit(
                "120 seconds without a commit, finish this session and start another",
            )));
        }
        if frame.position().discontinuity && self.samples != 0 {
            return Err(AsrError::Invalid(
                "start a new session after a discontinuity",
            ));
        }
        if samples.iter().any(|sample| !(-1.0..=1.0).contains(sample)) {
            return Err(AsrError::Invalid("expected finite samples in [-1, 1]"));
        }
        self.stream
            .get_or_insert_with(|| HostAudioStream::new(frame.position().clock))
            .accept(frame)
            .map_err(AsrError::Stream)?;

        let mut batch = Vec::new();
        let mut remaining = MAX_BATCH_BYTES;
        for block in samples.chunks(5120) {
            let output = self.decoder.as_mut().unwrap().push(block);
            self.samples += block.len() as u64;
            self.drain(output, &mut batch, &mut remaining)?;
        }
        Ok(self.publish(batch))
    }

    /// Flush the decoder once, including the final sub-frame tail and any paragraph replacement.
    pub fn finish(&mut self) -> Result<Vec<AsrEvent>, AsrError> {
        if self.state == State::Finished {
            return Ok(Vec::new());
        }
        let mut decoder = self.decoder.take().ok_or(AsrError::State("closed"))?;
        let mut batch = Vec::new();
        let mut remaining = MAX_BATCH_BYTES;
        self.drain(decoder.finish(), &mut batch, &mut remaining)?;
        drop(decoder);
        self.state = State::Finished;
        batch.push(self.apply(AsrEventKind::Final)?);
        Ok(self.publish(batch))
    }

    /// Discard uncommitted audio and text. The decoder releases synchronously between calls.
    pub fn cancel(&mut self) -> Result<Vec<AsrEvent>, AsrError> {
        if self.decoder.take().is_none() {
            return Ok(Vec::new());
        }
        self.state = State::Cancelled;
        let event = self.apply(AsrEventKind::Cancelled)?;
        Ok(self.publish(vec![event]))
    }

    fn publish(&self, mut batch: Vec<AsrEvent>) -> Vec<AsrEvent> {
        // For a large push, early decoder results only become observable when the
        // whole synchronous call returns. Sequence breaks ties within the batch.
        let observed = (self.now_ns)();
        for event in &mut batch {
            event.observed_time_ns = observed;
        }
        batch
    }

    fn drain(
        &mut self,
        output: Result<Vec<AsrEventKind>, AsrError>,
        batch: &mut Vec<AsrEvent>,
        remaining: &mut usize,
    ) -> Result<(), AsrError> {
        // A decoder may already have advanced when it fails. Never replay that PCM into it.
        let result = output.and_then(|kinds| {
            for kind in kinds {
                if matches!(kind, AsrEventKind::Final | AsrEventKind::Cancelled) {
                    return Err(AsrError::Engine("unexpected decoder terminal event".into()));
                }
                let event = self.apply(kind)?;
                *remaining = remaining
                    .checked_sub(
                        event.raw_text.len() + event.stable_text.len() + size_of::<AsrEvent>(),
                    )
                    .ok_or_else(|| {
                        AsrError::Engine(
                            "event batch limit exceeded, use smaller PCM blocks".into(),
                        )
                    })?;
                batch.push(event);
            }
            Ok(())
        });
        if result.is_err() {
            self.decoder = None;
            self.state = State::Failed;
        }
        result
    }

    fn apply(&mut self, kind: AsrEventKind) -> Result<AsrEvent, AsrError> {
        let stable = self.transcript.stable();
        let text;
        let update = match &kind {
            AsrEventKind::Partial { open, tail } => {
                text = render(stable, open.iter().chain(tail))?;
                Some(TranscriptUpdate::Partial(&text))
            }
            AsrEventKind::Commit { words } => {
                text = render(stable, words.iter())?;
                Some(TranscriptUpdate::Commit {
                    append: &text,
                    provisional: "",
                })
            }
            AsrEventKind::Replace { words } => {
                text = render("", words.iter())?;
                Some(TranscriptUpdate::Replace(&text))
            }
            AsrEventKind::Eou { at, p } => {
                if !at.is_finite() || *at < 0.0 || !(0.0..=1.0).contains(p) {
                    return Err(AsrError::Engine("invalid EOU observation".into()));
                }
                None
            }
            AsrEventKind::Final | AsrEventKind::Cancelled => {
                (!self.transcript.provisional().is_empty()).then_some(TranscriptUpdate::Partial(""))
            }
        };
        if let Some(update) = update {
            self.transcript
                .apply(self.id, self.transcript.revision() + 1, update)
                .map_err(AsrError::Revision)?;
        }
        self.sequence += 1;
        let segment_id = self.segment;
        if let AsrEventKind::Commit { words } = &kind {
            if let Some(word) = words.last() {
                let end = (f64::from(word.end) * f64::from(SAMPLE_RATE)) as u64;
                self.last_commit = self.last_commit.max(end.min(self.samples));
            }
            self.segment.0 += 1;
        }
        let stable_text = self.transcript.stable().to_owned();
        let raw_text = stable_text.clone() + self.transcript.provisional();
        Ok(AsrEvent {
            schema_version: 1,
            session_id: self.id,
            segment_id,
            language: self.language,
            sequence: self.sequence,
            revision: self.transcript.revision(),
            source_time_ns: self.samples * SAMPLE_NS,
            observed_time_ns: 0,
            kind,
            raw_text,
            stable_text,
        })
    }
}

fn render<'a>(prefix: &str, words: impl Iterator<Item = &'a Word>) -> Result<String, AsrError> {
    let mut text = String::new();
    let mut last = prefix.chars().next_back();
    for word in words {
        if !word.start.is_finite()
            || !word.end.is_finite()
            || word.start < 0.0
            || word.end < word.start
        {
            return Err(AsrError::Engine("invalid word timing".into()));
        }
        if word.text.is_empty() {
            continue;
        }
        if !word.join
            && last.is_some_and(|c| !c.is_whitespace())
            && !word.text.starts_with(char::is_whitespace)
        {
            text.push(' ');
        }
        text.push_str(&word.text);
        last = word.text.chars().next_back();
    }
    Ok(text)
}
