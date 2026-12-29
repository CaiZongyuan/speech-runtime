use super::{Status, call, check_pointer, guard, release_handle};
use speech_runtime::{
    Event, Policy, Receipt, RequestId, Scheduler, SegmentId, SessionId, SpeechError, Ticket,
};
use std::panic::UnwindSafe;

const VERSION: u32 = 1;

impl From<SpeechError> for Status {
    fn from(error: SpeechError) -> Self {
        match error {
            SpeechError::InvalidCapacity => Self::InvalidCapacity,
            SpeechError::IdExhausted => Self::IdExhausted,
            SpeechError::Busy => Self::Busy,
            SpeechError::Stale => Self::Stale,
            SpeechError::InvalidState => Self::InvalidState,
            SpeechError::InvalidRange => Self::InvalidRange,
            SpeechError::Backpressure => Self::Backpressure,
            SpeechError::SchedulerClosed => Self::SchedulerClosed,
        }
    }
}

#[repr(C)]
#[derive(Clone, Copy)]
pub struct Request {
    session: u64,
    generation: u64,
}

impl From<RequestId> for Request {
    fn from(id: RequestId) -> Self {
        Self {
            session: id.session.0,
            generation: id.generation.0,
        }
    }
}

impl From<Request> for RequestId {
    fn from(id: Request) -> Self {
        Self::new(id.session, id.generation)
    }
}

#[repr(C)]
pub struct Range {
    request: Request,
    segment: u64,
    first_frame: u64,
    frames: u32,
}

impl From<Range> for Receipt {
    fn from(range: Range) -> Self {
        Self {
            request: range.request.into(),
            segment: SegmentId(range.segment),
            first_frame: range.first_frame,
            frames: range.frames,
        }
    }
}

#[repr(u32)]
pub enum Kind {
    Queued = 1,
    Started = 2,
    Invalidated = 3,
    CutoffRequired = 4,
    Cancelled = 5,
    OutputFault = 6,
    Released = 7,
    TokenAccepted = 8,
    PcmQueued = 9,
    Rendered = 10,
    DuplicateReceipt = 11,
}

#[repr(C)]
pub struct Output {
    kind: Kind,
    receipt: Range,
}

impl From<Event> for Output {
    fn from(event: Event) -> Self {
        let (kind, request) = match event {
            Event::Queued(id) => (Kind::Queued, id),
            Event::Started(id) => (Kind::Started, id),
            Event::Invalidated(id) => (Kind::Invalidated, id),
            Event::CutoffRequired(id) => (Kind::CutoffRequired, id),
            Event::Cancelled(id) => (Kind::Cancelled, id),
            Event::OutputFault(id) => (Kind::OutputFault, id),
            Event::Released(id) => (Kind::Released, id),
            Event::TokenAccepted(id) => (Kind::TokenAccepted, id),
            Event::PcmQueued(r) => return Self::range(Kind::PcmQueued, r),
            Event::Rendered(r) => return Self::range(Kind::Rendered, r),
            Event::DuplicateReceipt(r) => return Self::range(Kind::DuplicateReceipt, r),
        };
        Self {
            kind,
            receipt: Range {
                request: request.into(),
                segment: 0,
                first_frame: 0,
                frames: 0,
            },
        }
    }
}

impl Output {
    fn range(kind: Kind, receipt: Receipt) -> Self {
        Self {
            kind,
            receipt: Range {
                request: receipt.request.into(),
                segment: receipt.segment.0,
                first_frame: receipt.first_frame,
                frames: receipt.frames,
            },
        }
    }
}

pub struct Driver {
    scheduler: Scheduler,
    // Hold only one command's events. Even Replace is bounded by the job limit.
    events: std::vec::IntoIter<Event>,
    ended: bool,
}

impl Driver {
    fn ready(&self) -> Result<(), Status> {
        if self.ended {
            return Err(Status::InvalidState);
        }
        if self.events.len() != 0 {
            return Err(Status::Backpressure);
        }
        Ok(())
    }
}

// Safety: as for call(), with exclusive access to a live driver.
unsafe fn drive(
    handle: *mut Driver,
    operation: impl FnOnce(&mut Scheduler) -> Result<Vec<Event>, Status> + UnwindSafe,
) -> Status {
    let apply = |driver: &mut Driver| {
        driver.ready()?;
        driver.events = operation(&mut driver.scheduler)?.into_iter();
        Ok(())
    };
    // SAFETY: the caller grants exclusive access for this command.
    unsafe { call(handle, apply) }
}

#[unsafe(no_mangle)]
pub extern "C" fn speech_scheduler_v1_version() -> u32 {
    VERSION
}

/// # Safety
/// Exclusively lend an initialized null handle slot.
#[unsafe(no_mangle)]
pub unsafe extern "C" fn speech_scheduler_v1_create(
    version: u32,
    running: u32,
    waiting: u32,
    pending_blocks: u32,
    slot: *mut *mut Driver,
) -> Status {
    let create = |slot: &mut *mut Driver| {
        if version != VERSION {
            return Err(Status::VersionMismatch);
        }
        if !slot.is_null() {
            return Err(Status::InvalidArgument);
        }
        let scheduler =
            Scheduler::new(running as usize, waiting as usize, pending_blocks as usize)?;
        *slot = Box::into_raw(Box::new(Driver {
            scheduler,
            events: Vec::new().into_iter(),
            ended: false,
        }));
        Ok(())
    };
    // SAFETY: the host exclusively lends its initialized slot.
    unsafe { call(slot, create) }
}

/// # Safety
/// Return the unique handle (or null) through its exclusive slot after all driver calls stop.
#[unsafe(no_mangle)]
pub unsafe extern "C" fn speech_scheduler_v1_destroy(slot: *mut *mut Driver) -> Status {
    // SAFETY: the host returns ownership of the driver once.
    unsafe { release_handle(slot) }
}

/// # Safety
/// Exclusively lend a live driver and a separate initialized null ticket slot.
#[unsafe(no_mangle)]
pub unsafe extern "C" fn speech_scheduler_v1_submit(
    handle: *mut Driver,
    session: u64,
    policy: u32,
    ticket: *mut *mut Ticket,
) -> Status {
    let submit = |scheduler: &mut Scheduler| {
        check_pointer(ticket)?;
        // SAFETY: the host exclusively lends a separate, initialized ticket slot.
        let slot = unsafe { &mut *ticket };
        if !slot.is_null() {
            return Err(Status::InvalidArgument);
        }
        let policy = match policy {
            1 => Policy::Queue,
            2 => Policy::Reject,
            3 => Policy::Replace,
            _ => return Err(Status::InvalidArgument),
        };
        let admission = scheduler.submit(SessionId(session), policy)?;
        *slot = Box::into_raw(Box::new(admission.ticket));
        Ok(admission.events)
    };
    // SAFETY: the host exclusively lends the driver.
    unsafe { drive(handle, submit) }
}

/// # Safety
/// Exclusively lend a live driver and separate writable event storage.
#[unsafe(no_mangle)]
pub unsafe extern "C" fn speech_scheduler_v1_next_event(
    handle: *mut Driver,
    out: *mut Output,
) -> Status {
    let next = |driver: &mut Driver| {
        check_pointer(out)?;
        if driver.ended {
            return Err(Status::Done);
        }
        let event = driver.events.next().ok_or(Status::Empty)?;
        // SAFETY: the host lends a disjoint output slot, possibly uninitialized.
        unsafe { out.write(event.into()) };
        Ok(())
    };
    // SAFETY: the host exclusively lends the driver.
    unsafe { call(handle, next) }
}

/// # Safety
/// Exclusively lend a live driver and separate writable count storage.
#[unsafe(no_mangle)]
pub unsafe extern "C" fn speech_scheduler_v1_waiting(handle: *mut Driver, out: *mut u32) -> Status {
    let waiting = |driver: &mut Driver| {
        check_pointer(out)?;
        // SAFETY: the output slot is writable and disjoint. The limit is a u32.
        unsafe { out.write(driver.scheduler.waiting() as u32) };
        Ok(())
    };
    // SAFETY: the host exclusively lends the driver.
    unsafe { call(handle, waiting) }
}

/// # Safety
/// Exclusively lend a live driver.
#[unsafe(no_mangle)]
pub unsafe extern "C" fn speech_scheduler_v1_accept_token(
    handle: *mut Driver,
    request: Request,
) -> Status {
    // SAFETY: the host exclusively lends the driver.
    unsafe {
        drive(handle, |scheduler| {
            Ok(vec![scheduler.accept_token(request.into())?])
        })
    }
}

/// # Safety
/// Exclusively lend a live driver.
#[unsafe(no_mangle)]
pub unsafe extern "C" fn speech_scheduler_v1_queue_pcm(
    handle: *mut Driver,
    request: Request,
    segment: u64,
    frames: u32,
) -> Status {
    let queue = |scheduler: &mut Scheduler| {
        let receipt = scheduler.queue_pcm(request.into(), SegmentId(segment), frames)?;
        Ok(vec![Event::PcmQueued(receipt)])
    };
    // SAFETY: the host exclusively lends the driver.
    unsafe { drive(handle, queue) }
}

/// # Safety
/// Exclusively lend a live driver.
#[unsafe(no_mangle)]
pub unsafe extern "C" fn speech_scheduler_v1_report_render(
    handle: *mut Driver,
    receipt: Range,
) -> Status {
    // SAFETY: the host exclusively lends the driver.
    unsafe {
        drive(handle, |scheduler| {
            Ok(vec![scheduler.report_render(receipt.into())?])
        })
    }
}

/// # Safety
/// Exclusively lend a live driver.
#[unsafe(no_mangle)]
pub unsafe extern "C" fn speech_scheduler_v1_cancel(
    handle: *mut Driver,
    request: Request,
) -> Status {
    // SAFETY: the host exclusively lends the driver.
    unsafe { drive(handle, |scheduler| Ok(scheduler.cancel(request.into()))) }
}

/// # Safety
/// Exclusively lend a live driver.
#[unsafe(no_mangle)]
pub unsafe extern "C" fn speech_scheduler_v1_confirm_cutoff(
    handle: *mut Driver,
    request: Request,
    success: u32,
) -> Status {
    let confirm = |scheduler: &mut Scheduler| {
        if success > 1 {
            return Err(Status::InvalidArgument);
        }
        let event = scheduler.confirm_cutoff(request.into(), success == 1)?;
        Ok(event.into_iter().collect())
    };
    // SAFETY: the host exclusively lends the driver.
    unsafe { drive(handle, confirm) }
}

/// # Safety
/// Exclusively lend a live driver.
#[unsafe(no_mangle)]
pub unsafe extern "C" fn speech_scheduler_v1_release(
    handle: *mut Driver,
    request: Request,
) -> Status {
    // SAFETY: the host exclusively lends the driver.
    unsafe { drive(handle, |scheduler| Ok(scheduler.release(request.into())?)) }
}

/// # Safety
/// Exclusively lend a live driver.
#[unsafe(no_mangle)]
pub unsafe extern "C" fn speech_scheduler_v1_finish(handle: *mut Driver) -> Status {
    let finish = |driver: &mut Driver| {
        driver.ready()?;
        if !driver.scheduler.is_idle() {
            return Err(Status::InUse);
        }
        driver.ended = true;
        Ok(())
    };
    // SAFETY: the host exclusively lends the driver.
    unsafe { call(handle, finish) }
}

#[repr(C)]
pub struct TicketState {
    request: Request,
    cancelled: u32,
    released: u32,
}

/// # Safety
/// Lend a live ticket for reading and exclusive access to a separate output slot.
#[unsafe(no_mangle)]
pub unsafe extern "C" fn speech_ticket_v1_poll(
    ticket: *const Ticket,
    out: *mut TicketState,
) -> Status {
    guard(|| {
        check_pointer(ticket)?;
        check_pointer(out)?;
        // SAFETY: the host keeps this ticket alive throughout the read.
        let ticket = unsafe { &*ticket };
        // A queued cancellation publishes invalidation before release. Acquire
        // the release flag first so a released ticket also sees that invalidation.
        let released = ticket.release_status()?;
        let state = TicketState {
            request: ticket.id().into(),
            cancelled: ticket.is_cancelled().into(),
            released: released.into(),
        };
        // SAFETY: the host exclusively lends a separate writable slot.
        unsafe { out.write(state) };
        Ok(())
    })
}

/// # Safety
/// Keep the ticket alive for the entire wait. Another thread drives the scheduler.
#[cfg(not(target_family = "wasm"))]
#[unsafe(no_mangle)]
pub unsafe extern "C" fn speech_ticket_v1_wait_released(ticket: *const Ticket) -> Status {
    guard(|| {
        check_pointer(ticket)?;
        // SAFETY: shared access lasts until the wait returns.
        unsafe { &*ticket }.wait_released()?;
        Ok(())
    })
}

/// # Safety
/// Return the unique ticket (or null) through its exclusive slot after all readers stop.
#[unsafe(no_mangle)]
pub unsafe extern "C" fn speech_ticket_v1_destroy(slot: *mut *mut Ticket) -> Status {
    // SAFETY: the host returns ownership of its ticket once.
    unsafe { release_handle(slot) }
}
