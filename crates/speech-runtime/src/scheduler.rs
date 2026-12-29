use crate::{RequestId, SegmentId, SessionId, Ticket};
use std::collections::VecDeque;
use std::fmt;

#[cfg_attr(
    feature = "serde",
    derive(serde::Serialize, serde::Deserialize),
    serde(rename_all = "snake_case")
)]
#[derive(Debug, Default, Clone, Copy, PartialEq, Eq)]
pub enum Policy {
    Reject,
    #[default]
    Queue,
    Replace,
}

/// A range of output frames in the generation's clock, across all channels.
#[cfg_attr(
    feature = "serde",
    derive(serde::Serialize, serde::Deserialize),
    serde(deny_unknown_fields)
)]
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct Receipt {
    pub request: RequestId,
    pub segment: SegmentId,
    pub first_frame: u64,
    pub frames: u32,
}

#[cfg_attr(
    feature = "serde",
    derive(serde::Serialize, serde::Deserialize),
    serde(
        tag = "kind",
        content = "data",
        rename_all = "snake_case",
        deny_unknown_fields
    )
)]
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Event {
    Queued(RequestId),
    Started(RequestId),
    Invalidated(RequestId),
    CutoffRequired(RequestId),
    Cancelled(RequestId),
    OutputFault(RequestId),
    Released(RequestId),
    TokenAccepted(RequestId),
    PcmQueued(Receipt),
    Rendered(Receipt),
    DuplicateReceipt(Receipt),
}

#[cfg_attr(
    feature = "serde",
    derive(serde::Serialize, serde::Deserialize),
    serde(rename_all = "snake_case")
)]
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum SpeechError {
    InvalidCapacity,
    IdExhausted,
    Busy,
    Stale,
    InvalidState,
    InvalidRange,
    Backpressure,
    SchedulerClosed,
}

impl fmt::Display for SpeechError {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        let message = match self {
            Self::InvalidCapacity => "invalid scheduler capacity",
            Self::IdExhausted => "generation IDs exhausted",
            Self::Busy => "model or queue at capacity",
            Self::Stale => "stale generation",
            Self::InvalidState => "operation is invalid for this generation",
            Self::InvalidRange => "invalid or discontinuous output range",
            Self::Backpressure => "too many unconfirmed output blocks",
            Self::SchedulerClosed => "scheduler closed before engine release was confirmed",
        };
        f.write_str(message)
    }
}

impl std::error::Error for SpeechError {}

#[derive(Debug)]
pub struct Admission {
    pub ticket: Ticket,
    pub events: Vec<Event>,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum EngineState {
    Queued,
    Running,
    Released,
}

#[derive(Debug)]
struct Job {
    ticket: Ticket,
    state: EngineState,
    issued: u64,
    rendered: u64,
    pending: VecDeque<Receipt>,
    awaiting_cutoff: bool,
}

impl Job {
    fn release(&mut self, events: &mut Vec<Event>) {
        self.state = EngineState::Released;
        self.ticket.release();
        events.push(Event::Released(self.ticket.id()));
    }

    fn invalidate(&mut self, events: &mut Vec<Event>) {
        if self.ticket.is_cancelled() {
            return;
        }
        let id = self.ticket.id();
        self.ticket.invalidate();
        events.push(Event::Invalidated(id));
        self.awaiting_cutoff = !self.pending.is_empty();
        if self.awaiting_cutoff {
            events.push(Event::CutoffRequired(id));
        } else {
            events.push(Event::Cancelled(id));
        }
        if self.state == EngineState::Queued {
            self.release(events);
        }
    }
}

/// One model's bounded control lane. Drive it from a worker, never the device callback.
/// The caller dispatches engine work on `Started` and owns the final PCM queue.
#[derive(Debug)]
pub struct Scheduler {
    jobs: VecDeque<Job>,
    running_limit: usize,
    waiting_limit: usize,
    pending_blocks: usize,
    next_generation: u64,
}

impl Scheduler {
    /// `pending_blocks` bounds the number of outstanding receipts per request.
    /// Completed engine calls waiting on the host occupy a separate bounded reserve.
    pub fn new(running: usize, waiting: usize, pending_blocks: usize) -> Result<Self, SpeechError> {
        if running == 0
            || pending_blocks == 0
            || running
                .checked_mul(2)
                .and_then(|n| n.checked_add(waiting))
                .is_none()
        {
            return Err(SpeechError::InvalidCapacity);
        }
        Ok(Self {
            jobs: VecDeque::new(),
            running_limit: running,
            waiting_limit: waiting,
            pending_blocks,
            next_generation: 1,
        })
    }

    /// All engine calls, queued requests and output acknowledgements are settled.
    pub fn is_idle(&self) -> bool {
        self.jobs.is_empty()
    }

    /// True while engine work or an output receipt is outstanding for this ID.
    pub fn contains(&self, request: RequestId) -> bool {
        self.jobs.iter().any(|job| job.ticket.id() == request)
    }

    pub fn waiting(&self) -> usize {
        self.jobs
            .iter()
            .filter(|job| job.state == EngineState::Queued)
            .count()
    }

    fn running(&self) -> usize {
        self.jobs
            .iter()
            .filter(|job| job.state == EngineState::Running)
            .count()
    }

    pub fn submit(&mut self, session: SessionId, policy: Policy) -> Result<Admission, SpeechError> {
        let replace = |job: &Job| policy == Policy::Replace && job.ticket.id().session == session;
        let start = self.running() < self.running_limit;
        // A running call still owns its slot until release, even if superseded.
        // Reserve the new request before invalidating any old ones.
        let reclaimed = self
            .jobs
            .iter()
            .filter(|job| replace(job) && job.state == EngineState::Queued)
            .count();
        if !start && (policy == Policy::Reject || self.waiting() - reclaimed >= self.waiting_limit)
        {
            return Err(SpeechError::Busy);
        }
        if self.jobs.len() - reclaimed >= 2 * self.running_limit + self.waiting_limit {
            return Err(SpeechError::Busy);
        }
        let id = RequestId::new(session.0, self.next_generation);
        self.next_generation = self
            .next_generation
            .checked_add(1)
            .ok_or(SpeechError::IdExhausted)?;
        let mut events = Vec::new();
        for job in &mut self.jobs {
            if replace(job) {
                job.invalidate(&mut events);
            }
        }
        self.retire();
        let state = if start {
            events.push(Event::Started(id));
            EngineState::Running
        } else {
            events.push(Event::Queued(id));
            EngineState::Queued
        };
        let ticket = Ticket::new(id);
        self.jobs.push_back(Job {
            ticket: ticket.clone(),
            state,
            issued: 0,
            rendered: 0,
            pending: VecDeque::new(),
            awaiting_cutoff: false,
        });
        Ok(Admission { ticket, events })
    }

    fn job(&mut self, id: RequestId) -> Result<&mut Job, SpeechError> {
        self.jobs
            .iter_mut()
            .find(|job| job.ticket.id() == id)
            .ok_or(SpeechError::Stale)
    }

    fn active(&mut self, id: RequestId) -> Result<&mut Job, SpeechError> {
        let job = self.job(id)?;
        if job.ticket.is_cancelled() || job.state == EngineState::Released {
            return Err(SpeechError::Stale);
        }
        if job.state == EngineState::Queued {
            return Err(SpeechError::InvalidState);
        }
        Ok(job)
    }

    fn retire(&mut self) {
        self.jobs.retain(|job| {
            job.state != EngineState::Released || job.awaiting_cutoff || !job.pending.is_empty()
        });
    }

    /// Only forward a responder token when this check succeeds on the control lane.
    pub fn accept_token(&mut self, id: RequestId) -> Result<Event, SpeechError> {
        self.active(id)?;
        Ok(Event::TokenAccepted(id))
    }

    /// Register one output range after reserving space in the host's final queue.
    /// The host tags its PCM with the returned receipt and checks the ticket at render.
    pub fn queue_pcm(
        &mut self,
        id: RequestId,
        segment: SegmentId,
        frames: u32,
    ) -> Result<Receipt, SpeechError> {
        let limit = self.pending_blocks;
        let job = self.active(id)?;
        if frames == 0 {
            return Err(SpeechError::InvalidRange);
        }
        if job.pending.len() >= limit {
            return Err(SpeechError::Backpressure);
        }
        let receipt = Receipt {
            request: id,
            segment,
            first_frame: job.issued,
            frames,
        };
        job.issued = job
            .issued
            .checked_add(u64::from(frames))
            .ok_or(SpeechError::InvalidRange)?;
        job.pending.push_back(receipt);
        Ok(receipt)
    }

    /// A host may render just the prefix of the next issued block. A gap or
    /// overlap is rejected before changing any state.
    pub fn report_render(&mut self, receipt: Receipt) -> Result<Event, SpeechError> {
        let job = self.job(receipt.request)?;
        if job.ticket.is_cancelled() && !job.awaiting_cutoff {
            return Err(SpeechError::Stale);
        }
        let end = receipt
            .first_frame
            .checked_add(u64::from(receipt.frames))
            .ok_or(SpeechError::InvalidRange)?;
        if receipt.frames == 0 {
            return Err(SpeechError::InvalidRange);
        }
        if end <= job.rendered {
            return Ok(Event::DuplicateReceipt(receipt));
        }
        let front = job.pending.front_mut().ok_or(SpeechError::InvalidRange)?;
        if receipt.segment != front.segment
            || receipt.first_frame != job.rendered
            || receipt.frames > front.frames
        {
            return Err(SpeechError::InvalidRange);
        }
        job.rendered = end;
        front.first_frame = end;
        front.frames -= receipt.frames;
        if front.frames == 0 {
            job.pending.pop_front();
        }
        self.retire();
        Ok(Event::Rendered(receipt))
    }

    /// Invalidate once. Repeating a cancellation for retired work is harmless.
    pub fn cancel(&mut self, id: RequestId) -> Vec<Event> {
        let mut events = Vec::new();
        if let Ok(job) = self.job(id) {
            job.invalidate(&mut events);
            self.retire();
        }
        events
    }

    /// Settle an outstanding cutoff. A failed sink never implies a successful cutoff.
    pub fn confirm_cutoff(
        &mut self,
        id: RequestId,
        success: bool,
    ) -> Result<Option<Event>, SpeechError> {
        let Ok(job) = self.job(id) else {
            return Ok(None);
        };
        if !job.ticket.is_cancelled() {
            return Err(SpeechError::InvalidState);
        }
        if !job.awaiting_cutoff {
            return Ok(None);
        }
        job.pending.clear();
        job.awaiting_cutoff = false;
        self.retire();
        Ok(Some(if success {
            Event::Cancelled(id)
        } else {
            Event::OutputFault(id)
        }))
    }

    /// The engine worker calls this after the invocation and all callbacks return.
    pub fn release(&mut self, id: RequestId) -> Result<Vec<Event>, SpeechError> {
        let job = self.job(id)?;
        if job.state != EngineState::Running {
            return Err(SpeechError::InvalidState);
        }
        let mut events = Vec::new();
        job.release(&mut events);
        self.retire();
        if let Some(next) = self
            .jobs
            .iter_mut()
            .find(|job| job.state == EngineState::Queued)
        {
            next.state = EngineState::Running;
            events.push(Event::Started(next.ticket.id()));
        }
        Ok(events)
    }
}

impl Drop for Scheduler {
    fn drop(&mut self) {
        for job in &self.jobs {
            job.ticket.invalidate();
            match job.state {
                EngineState::Queued => job.ticket.release(),
                EngineState::Running => job.ticket.abandon(),
                EngineState::Released => (),
            }
        }
    }
}
