//! Host-driven full duplex. Dispatch engine work on Started and keep capture
//! running while the host pauses, resumes, or cancels final-queue playback.
use crate::turn::{Action, Evidence, InteractionPolicy, Observation, PolicyError, Thresholds};
use crate::{
    Event, Policy, Receipt, RequestId, Scheduler, SegmentId, SessionId, SpeechError, Ticket,
};

#[derive(Debug)]
pub struct Step {
    pub observation: Observation,
    pub action: Action,
    /// Reply affected by this decision, including after invalidation.
    pub request: Option<RequestId>,
    pub events: Vec<Event>,
}

#[derive(Debug)]
pub enum DuplexError {
    Policy(PolicyError),
    Runtime(SpeechError),
}

impl std::fmt::Display for DuplexError {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        match self {
            Self::Policy(reason) => write!(f, "invalid turn observation: {reason:?}"),
            Self::Runtime(error) => error.fmt(f),
        }
    }
}
impl std::error::Error for DuplexError {}

pub struct DuplexSession {
    session: SessionId,
    policy: InteractionPolicy,
    output: Scheduler,
    active: Option<Ticket>,
    paused: bool,
}

impl DuplexSession {
    /// A single serialized worker may have one successor waiting for release.
    pub fn new(
        session: SessionId,
        thresholds: Thresholds,
        pending_blocks: usize,
    ) -> Result<Self, DuplexError> {
        Ok(Self {
            session,
            policy: InteractionPolicy::new(thresholds).map_err(DuplexError::Policy)?,
            output: Scheduler::new(1, 1, pending_blocks).map_err(DuplexError::Runtime)?,
            active: None,
            paused: false,
        })
    }

    pub fn active(&self) -> Option<&Ticket> {
        self.active.as_ref()
    }
    pub fn paused(&self) -> bool {
        self.paused
    }
    pub fn is_idle(&self) -> bool {
        self.output.is_idle()
    }

    /// Called once per 10 ms of capture with only observations available now.
    pub fn observe(
        &mut self,
        at_ms: u64,
        voiced: bool,
        evidence: Evidence,
        eou: bool,
    ) -> Result<Step, DuplexError> {
        // A Busy admission must leave the observation and its turn ID retryable.
        let mut next_policy = self.policy.clone();
        let observation = Observation {
            at_ms,
            voiced,
            evidence,
            eou,
            replying: self.active.is_some(),
        };
        let action = next_policy
            .observe(observation)
            .map_err(DuplexError::Policy)?;
        let mut request = self.active.as_ref().map(Ticket::id);
        let mut events = Vec::new();
        match action {
            Action::Wait => (),
            Action::Pause => self.paused = true,
            Action::Resume | Action::Backchannel => self.paused = false,
            Action::Interrupt => events = self.cancel_reply(),
            Action::Respond { .. } => {
                let admission = self
                    .output
                    .submit(self.session, Policy::Replace)
                    .map_err(DuplexError::Runtime)?;
                request = Some(admission.ticket.id());
                self.active = Some(admission.ticket);
                events = admission.events;
                self.paused = false;
            }
        }
        self.policy = next_policy;
        Ok(Step {
            observation,
            action,
            request,
            events,
        })
    }

    pub fn accept_token(&mut self, request: RequestId) -> Result<Event, SpeechError> {
        self.output.accept_token(request)
    }

    /// Reserve a host queue block before calling this method. Pause blocks
    /// delivery but still permits bounded synthesis ahead of the render cursor.
    pub fn queue_pcm(
        &mut self,
        request: RequestId,
        segment: SegmentId,
        frames: u32,
    ) -> Result<Receipt, SpeechError> {
        self.output.queue_pcm(request, segment, frames)
    }

    pub fn report_render(&mut self, receipt: Receipt) -> Result<Event, SpeechError> {
        let event = self.output.report_render(receipt)?;
        self.retire(receipt.request);
        Ok(event)
    }

    pub fn release(&mut self, request: RequestId) -> Result<Vec<Event>, SpeechError> {
        let events = self.output.release(request)?;
        self.retire(request);
        Ok(events)
    }

    fn retire(&mut self, request: RequestId) {
        if self.active.as_ref().map(Ticket::id) == Some(request) && !self.output.contains(request) {
            self.active = None;
            self.paused = false;
        }
    }

    pub fn confirm_cutoff(
        &mut self,
        request: RequestId,
        success: bool,
    ) -> Result<Option<Event>, SpeechError> {
        self.output.confirm_cutoff(request, success)
    }

    pub fn cancel_reply(&mut self) -> Vec<Event> {
        self.paused = false;
        match self.active.take() {
            Some(ticket) => self.output.cancel(ticket.id()),
            None => Vec::new(),
        }
    }

    /// On a route break a reply cannot safely continue on the old clock.
    pub fn reset_input(&mut self) -> Vec<Event> {
        self.policy.reset_input();
        self.cancel_reply()
    }
}
