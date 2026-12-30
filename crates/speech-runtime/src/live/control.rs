use super::{LiveEvent, Result, Stage};
use crate::{
    Event, Receipt, RequestId, SegmentId, SessionId, SpeechError, Ticket,
    audio::PlaybackCancellation,
    duplex::DuplexSession,
    tts::GeneratedWord,
    turn::{Action, Evidence, Thresholds},
    words::{WordDelivery, WordPlayback},
};
use std::{collections::VecDeque, sync::mpsc::SyncSender, time::Instant};

const MAX_PENDING: usize = 64;
type Observer<'a> = dyn FnMut(LiveEvent<'_>) -> std::result::Result<(), SpeechError> + Send + 'a;

pub(super) struct Job {
    pub ticket: Ticket,
    pub text: String,
    pub committed: Instant,
}

impl Job {
    pub fn milestone(&self, stage: Stage) -> LiveEvent<'static> {
        LiveEvent::Stage {
            request: self.ticket.id(),
            stage,
            elapsed: self.committed.elapsed(),
        }
    }
}

pub(super) trait SinkControl {
    fn pause(&self);
    fn resume(&self);
    fn cancel(&self);
    fn cursor(&self) -> u64;
    fn confirmed(&self) -> bool;
}

impl SinkControl for PlaybackCancellation {
    fn pause(&self) {
        self.pause();
    }
    fn resume(&self) {
        self.resume();
    }
    fn cancel(&self) {
        self.cancel();
    }
    fn cursor(&self) -> u64 {
        self.submitted_source_frames()
    }
    fn confirmed(&self) -> bool {
        self.confirmed_frames().is_some()
    }
}

struct Output<S> {
    request: RequestId,
    committed: Instant,
    sink: S,
    pending: VecDeque<Receipt>,
    words: WordPlayback,
    awaiting_cutoff: bool,
}

/// Shared only for short scheduler operations. No model call, channel wait,
/// device operation or stdout write runs with the controller locked.
pub(super) struct Control<'a, S = PlaybackCancellation> {
    session: DuplexSession,
    jobs: Option<SyncSender<Job>>,
    waiting: Option<Job>,
    output: Option<Output<S>>,
    observe: Box<Observer<'a>>,
    pub trace_failed: bool,
    at_ms: u64,
}

impl<'a, S: SinkControl> Control<'a, S> {
    pub fn new(
        jobs: SyncSender<Job>,
        observe: impl FnMut(LiveEvent<'_>) -> std::result::Result<(), SpeechError> + Send + 'a,
    ) -> Result<Self> {
        Ok(Self {
            session: DuplexSession::new(SessionId(1), Thresholds::default(), MAX_PENDING)?,
            jobs: Some(jobs),
            waiting: None,
            output: None,
            observe: Box::new(observe),
            trace_failed: false,
            at_ms: 0,
        })
    }

    pub fn log(&mut self, event: LiveEvent<'_>) {
        if (self.observe)(event).is_err() {
            self.trace_failed = true;
        }
    }

    pub fn replying(&self) -> bool {
        self.session.active().is_some()
    }

    /// A pending model request is interruptible, but has no audio to acknowledge.
    pub fn playing(&self) -> bool {
        self.output.as_ref().is_some_and(|out| {
            self.session.active().is_some_and(|t| t.id() == out.request) && out.sink.cursor() > 0
        })
    }

    pub fn stopped(&self) -> bool {
        self.jobs.is_none()
    }

    pub fn observe(
        &mut self,
        at_ms: u64,
        voiced: bool,
        evidence: Evidence,
        eou: bool,
        text: &str,
    ) -> Result<Action> {
        self.at_ms = at_ms;
        self.progress()?;
        let step = self.session.observe(at_ms, voiced, evidence, eou)?;
        if let Some(output) = &self.output
            && Some(output.request) == step.request
        {
            match step.action {
                Action::Pause => output.sink.pause(),
                Action::Backchannel | Action::Resume => output.sink.resume(),
                _ => (),
            }
        }
        let cursor = self
            .output
            .as_ref()
            .filter(|out| Some(out.request) == step.request)
            .map(|out| out.sink.cursor());
        self.log(LiveEvent::Decision {
            observation: step.observation,
            action: step.action,
            request: step.request,
            submitted_source_frames: cursor,
            text,
        });
        if step.action == Action::Wait {
            return Ok(step.action);
        }
        if let Action::Respond { .. } = step.action {
            let ticket = self.session.active().ok_or("missing live reply")?.clone();
            // Evidence can be withdrawn by a later provisional revision.
            // The policy remembers prior words. Never submit an empty turn.
            if text.is_empty() {
                let events = self.session.cancel_reply();
                self.events(events)?;
                if step.events.contains(&Event::Started(ticket.id())) {
                    self.release(ticket.id())?;
                }
                return Ok(step.action);
            }
            self.waiting = Some(Job {
                committed: Instant::now(),
                ticket,
                text: text.to_owned(),
            });
        }
        self.events(step.events)?;
        Ok(step.action)
    }

    fn events(&mut self, events: Vec<Event>) -> Result<()> {
        for event in events {
            if let Some(out) = &mut self.output {
                let updates = out.words.observe(event)?;
                self.deliveries(updates);
            }
            let cursor = match event {
                Event::Cancelled(id) | Event::OutputFault(id) => self
                    .output
                    .as_ref()
                    .filter(|out| out.request == id)
                    .map(|out| out.sink.cursor()),
                _ => None,
            };
            self.log(LiveEvent::Scheduler {
                at_ms: self.at_ms,
                event,
                submitted_source_frames: cursor,
            });
            match event {
                Event::Invalidated(id) => {
                    if let Some(output) = &self.output
                        && output.request == id
                    {
                        output.sink.cancel();
                    }
                    if self
                        .waiting
                        .as_ref()
                        .is_some_and(|job| job.ticket.id() == id)
                    {
                        self.waiting = None;
                    }
                }
                Event::CutoffRequired(id) => {
                    self.output
                        .as_mut()
                        .filter(|out| out.request == id)
                        .ok_or("missing live output for cutoff")?
                        .awaiting_cutoff = true;
                }
                Event::Started(id) => {
                    let job = self
                        .waiting
                        .take()
                        .filter(|job| job.ticket.id() == id)
                        .ok_or("missing admitted live reply")?;
                    self.jobs
                        .as_ref()
                        .ok_or("reply worker stopped")?
                        .try_send(job)
                        .map_err(|_| "reply worker unavailable")?;
                }
                _ => (),
            }
        }
        Ok(())
    }

    pub fn attach(&mut self, job: &Job, sink: S) {
        let ticket = &job.ticket;
        if ticket.is_cancelled() {
            sink.cancel();
        } else if self.session.paused() {
            sink.pause();
        }
        self.output = Some(Output {
            request: ticket.id(),
            committed: job.committed,
            sink,
            pending: VecDeque::with_capacity(MAX_PENDING),
            words: WordPlayback::new(ticket.clone()),
            awaiting_cutoff: false,
        });
        self.log(job.milestone(Stage::OutputReady));
    }

    pub fn token(&mut self, id: RequestId, text: &str) -> Result<()> {
        self.session.accept_token(id)?;
        self.log(LiveEvent::Delta { request: id, text });
        Ok(())
    }

    pub fn generated(&mut self, word: &GeneratedWord) -> std::result::Result<(), SpeechError> {
        let output = self.output.as_mut().ok_or(SpeechError::Stale)?;
        let updates = output.words.generated(word)?;
        self.log(LiveEvent::Generated {
            at_ms: self.at_ms,
            word,
        });
        self.deliveries(updates);
        Ok(())
    }

    fn deliveries(&mut self, updates: Vec<WordDelivery>) {
        for word in updates {
            self.log(LiveEvent::Delivery {
                at_ms: self.at_ms,
                word,
            });
        }
    }

    pub fn reserve(
        &mut self,
        id: RequestId,
        segment: SegmentId,
        frames: u32,
    ) -> std::result::Result<(), SpeechError> {
        let output = self
            .output
            .as_mut()
            .filter(|out| out.request == id)
            .ok_or(SpeechError::Stale)?;
        let receipt = self.session.queue_pcm(id, segment, frames)?;
        output.pending.push_back(receipt);
        if receipt.first_frame == 0 {
            let elapsed = output.committed.elapsed();
            self.log(LiveEvent::FirstPcm {
                request: id,
                elapsed,
            });
        }
        Ok(())
    }

    // Read the cutoff flag before the cursor. The callback can submit one
    // last prefix between invalidation and the first silenced device buffer.
    fn progress(&mut self) -> Result<()> {
        let Some(output) = &mut self.output else {
            return Ok(());
        };
        let confirmed = output.awaiting_cutoff && output.sink.confirmed();
        let cursor = output.sink.cursor();
        let mut updates = Vec::new();
        let mut first_render = None;
        while let Some(next) = output.pending.front_mut() {
            let count = cursor
                .saturating_sub(next.first_frame)
                .min(u64::from(next.frames)) as u32;
            if count == 0 {
                break;
            }
            let rendered = self.session.report_render(Receipt {
                frames: count,
                ..*next
            })?;
            if next.first_frame == 0 {
                first_render = Some(LiveEvent::Stage {
                    request: output.request,
                    stage: Stage::FirstRender,
                    elapsed: output.committed.elapsed(),
                });
            }
            updates.extend(output.words.observe(rendered)?);
            next.first_frame += u64::from(count);
            next.frames -= count;
            if next.frames == 0 {
                output.pending.pop_front();
            }
        }
        if let Some(event) = first_render {
            self.log(event);
        }
        self.deliveries(updates);
        if confirmed {
            self.cutoff(true)?;
        }
        Ok(())
    }

    fn cutoff(&mut self, success: bool) -> Result<()> {
        if let Some(out) = &mut self.output
            && out.awaiting_cutoff
        {
            out.awaiting_cutoff = false;
            out.pending.clear();
            if let Some(event) = self.session.confirm_cutoff(out.request, success)? {
                self.events(vec![event])?;
            }
        }
        Ok(())
    }

    pub fn release(&mut self, id: RequestId) -> Result<()> {
        let events = self.session.release(id)?;
        self.events(events)
    }

    pub fn close_output(&mut self, success: bool) -> Result<()> {
        self.progress()?;
        let drained = self
            .output
            .as_ref()
            .is_none_or(|out| out.pending.is_empty());
        if !success || !drained {
            self.stop()?;
        }
        self.cutoff(success && drained)?;
        if let Some(mut output) = self.output.take() {
            self.deliveries(output.words.finish());
        }
        if success && !drained {
            return Err("playback ended with outstanding render receipts".into());
        }
        Ok(())
    }

    pub fn stop(&mut self) -> Result<()> {
        self.jobs = None;
        let events = self.session.cancel_reply();
        self.events(events)
    }

    pub fn idle(&self) -> bool {
        self.session.is_idle() && self.output.is_none()
    }
}
