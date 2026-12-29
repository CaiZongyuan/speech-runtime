//! Experimental C contracts for host PCM, scheduling and optional native recognition.

#[cfg(all(feature = "tinyasr", not(target_family = "wasm")))]
mod asr;
mod scheduler;

use speech_runtime::{
    AudioFault, AudioFrame, ClockId, FramePosition, HostAudioStream, Pcm, StreamError, StreamState,
    SuspendReason,
};
use std::alloc::Layout;
use std::panic::{RefUnwindSafe, UnwindSafe, catch_unwind};
use std::{mem, ptr, slice};

const ABI_VERSION: u32 = 1;

#[repr(i32)]
#[derive(Debug, PartialEq, Eq)]
pub enum Status {
    Ok = 0,
    VersionMismatch = 1,
    InvalidArgument = 2,
    InvalidFrame = 3,
    AlreadyActive = 4,
    Suspended = 5,
    Faulted = 6,
    Stopped = 7,
    WrongClock = 8,
    MissingDiscontinuity = 9,
    FormatChanged = 10,
    OverlappingFrames = 11,
    NonMonotonicTimestamp = 12,
    Panic = 13,
    Empty = 14,
    Done = 15,
    InvalidCapacity = 16,
    IdExhausted = 17,
    Busy = 18,
    InUse = 19,
    Stale = 20,
    InvalidState = 21,
    InvalidRange = 22,
    Backpressure = 23,
    SchedulerClosed = 24,
    #[cfg(all(feature = "tinyasr", not(target_family = "wasm")))]
    WrongThread = 25,
    #[cfg(all(feature = "tinyasr", not(target_family = "wasm")))]
    ModelError = 26,
}

impl From<StreamError> for Status {
    fn from(error: StreamError) -> Self {
        match error {
            StreamError::InvalidState(StreamState::Active) => Self::AlreadyActive,
            StreamError::InvalidState(StreamState::Suspended(_)) => Self::Suspended,
            StreamError::InvalidState(StreamState::Faulted(_)) => Self::Faulted,
            StreamError::InvalidState(StreamState::Stopped) => Self::Stopped,
            StreamError::WrongClock => Self::WrongClock,
            StreamError::MissingDiscontinuity => Self::MissingDiscontinuity,
            StreamError::FormatChanged => Self::FormatChanged,
            StreamError::OverlappingFrames => Self::OverlappingFrames,
            StreamError::NonMonotonicTimestamp => Self::NonMonotonicTimestamp,
        }
    }
}

#[repr(C)]
pub struct Frame {
    pub clock: u64,
    pub first_frame: u64,
    pub timestamp_ns: u64,
    pub sample_rate: u32,
    pub channels: u16,
    pub discontinuity: u16,
}

fn guard(operation: impl FnOnce() -> Result<(), Status> + UnwindSafe) -> Status {
    match catch_unwind(operation) {
        Ok(Ok(())) => Status::Ok,
        Ok(Err(status)) => status,
        Err(payload) => {
            // An arbitrary panic payload can itself panic when dropped.
            mem::forget(payload);
            Status::Panic
        }
    }
}

fn check_pointer<T>(target: *const T) -> Result<(), Status> {
    if target.is_null() || !target.is_aligned() {
        return Err(Status::InvalidArgument);
    }
    Ok(())
}

fn check_array<T>(data: *const T, len: usize) -> Result<(), Status> {
    check_pointer(data)?;
    let layout = Layout::array::<T>(len).map_err(|_| Status::InvalidArgument)?;
    if data.addr().checked_add(layout.size()).is_none() {
        return Err(Status::InvalidArgument);
    }
    Ok(())
}

// Safety: a non-null, aligned pointer must grant exclusive access to one
// initialized value for the duration of this synchronous call.
unsafe fn call<T: RefUnwindSafe>(
    target: *mut T,
    operation: impl FnOnce(&mut T) -> Result<(), Status> + UnwindSafe,
) -> Status {
    guard(|| {
        check_pointer(target)?;
        // SAFETY: the caller grants exclusive access and we checked null/alignment.
        operation(unsafe { &mut *target })
    })
}

#[unsafe(no_mangle)]
pub extern "C" fn speech_pcm_v1_version() -> u32 {
    ABI_VERSION
}

/// # Safety
/// Provide exclusive access to an initialized handle slot. Creation requires null.
#[unsafe(no_mangle)]
pub unsafe extern "C" fn speech_pcm_v1_create(
    version: u32,
    clock: u64,
    slot: *mut *mut HostAudioStream,
) -> Status {
    let create = |slot: &mut *mut HostAudioStream| {
        if version != ABI_VERSION {
            return Err(Status::VersionMismatch);
        }
        if !slot.is_null() {
            return Err(Status::InvalidArgument);
        }
        *slot = Box::into_raw(Box::new(HostAudioStream::new(ClockId(clock))));
        Ok(())
    };
    // SAFETY: the host exclusively lends its initialized slot.
    unsafe { call(slot, create) }
}

/// # Safety
/// Exclusively lend the slot and its unique live handle (or null). All users
/// of the handle must have stopped before release.
#[unsafe(no_mangle)]
pub unsafe extern "C" fn speech_pcm_v1_release(slot: *mut *mut HostAudioStream) -> Status {
    // SAFETY: the caller returns exclusive ownership of the stream.
    unsafe { release_handle(slot) }
}

// Safety: the slot is exclusively borrowed and owns its live Box, if present.
unsafe fn release_handle<T: RefUnwindSafe>(slot: *mut *mut T) -> Status {
    let release = |slot: &mut *mut T| {
        if !slot.is_null() {
            check_pointer(*slot)?;
            let handle = mem::replace(slot, ptr::null_mut());
            // SAFETY: create transferred this Box to the host, which returns it once.
            drop(unsafe { Box::from_raw(handle) });
        }
        Ok(())
    };
    // SAFETY: the host exclusively lends its initialized slot.
    unsafe { call(slot, release) }
}

// Safety: the handle is exclusive and samples cover one initialized, immutable
// allocation of at least sample_count elements, disjoint from the handle.
unsafe fn accept<T: RefUnwindSafe>(
    handle: *mut HostAudioStream,
    frame: Frame,
    samples: *const T,
    sample_count: usize,
    as_pcm: impl FnOnce(&[T]) -> Pcm<'_> + UnwindSafe,
) -> Status {
    let submit = |stream: &mut HostAudioStream| {
        check_array(samples, sample_count)?;
        if frame.discontinuity > 1 {
            return Err(Status::InvalidArgument);
        }
        let position = FramePosition {
            clock: ClockId(frame.clock),
            first_frame: frame.first_frame,
            timestamp_ns: frame.timestamp_ns,
            discontinuity: frame.discontinuity == 1,
        };
        // SAFETY: checked pointer shape and byte limit above. The host guarantees
        // the extent and lifetime. Neither AudioFrame nor the slice escapes.
        let pcm = as_pcm(unsafe { slice::from_raw_parts(samples, sample_count) });
        let block = AudioFrame::new(pcm, frame.sample_rate, frame.channels, position)
            .map_err(|_| Status::InvalidFrame)?;
        stream.accept(block)?;
        Ok(())
    };
    // SAFETY: exclusive access is required by both typed entry points.
    unsafe { call(handle, submit) }
}

/// # Safety
/// Exclusively lend a live handle. Supply sample_count initialized i16s in a
/// single disjoint allocation, readable and immutable until return.
#[unsafe(no_mangle)]
pub unsafe extern "C" fn speech_pcm_v1_accept_i16(
    handle: *mut HostAudioStream,
    frame: Frame,
    samples: *const i16,
    sample_count: usize,
) -> Status {
    // SAFETY: the host guarantees both borrows and the length.
    unsafe { accept(handle, frame, samples, sample_count, |s| Pcm::I16(s)) }
}

/// # Safety
/// Exclusively lend a live handle. Supply sample_count initialized f32s in a
/// single disjoint allocation, readable and immutable until return.
#[unsafe(no_mangle)]
pub unsafe extern "C" fn speech_pcm_v1_accept_f32(
    handle: *mut HostAudioStream,
    frame: Frame,
    samples: *const f32,
    sample_count: usize,
) -> Status {
    // SAFETY: the host guarantees both borrows and the length.
    unsafe { accept(handle, frame, samples, sample_count, |s| Pcm::F32(s)) }
}

/// # Safety
/// Exclusively lend a live handle for this call.
#[unsafe(no_mangle)]
pub unsafe extern "C" fn speech_pcm_v1_suspend(
    handle: *mut HostAudioStream,
    reason: u32,
) -> Status {
    let suspend = |stream: &mut HostAudioStream| {
        stream.suspend(match reason {
            1 => SuspendReason::Interruption,
            2 => SuspendReason::RouteChanged,
            3 => SuspendReason::Background,
            _ => return Err(Status::InvalidArgument),
        });
        Ok(())
    };
    // SAFETY: the host grants exclusive access.
    unsafe { call(handle, suspend) }
}

/// # Safety
/// Exclusively lend a live handle for this call.
#[unsafe(no_mangle)]
pub unsafe extern "C" fn speech_pcm_v1_resume(handle: *mut HostAudioStream, clock: u64) -> Status {
    // SAFETY: the host grants exclusive access.
    unsafe {
        call(handle, |stream| {
            stream.resume(ClockId(clock)).map_err(Status::from)
        })
    }
}

/// # Safety
/// Exclusively lend a live handle for this call.
#[unsafe(no_mangle)]
pub unsafe extern "C" fn speech_pcm_v1_fault(handle: *mut HostAudioStream, cause: u32) -> Status {
    let fault = |stream: &mut HostAudioStream| {
        stream.fault(match cause {
            4 => AudioFault::PermissionDenied,
            5 => AudioFault::DeviceLost,
            6 => AudioFault::DeviceFailure,
            _ => return Err(Status::InvalidArgument),
        });
        Ok(())
    };
    // SAFETY: the host grants exclusive access.
    unsafe { call(handle, fault) }
}

/// # Safety
/// Exclusively lend a live handle for this call.
#[unsafe(no_mangle)]
pub unsafe extern "C" fn speech_pcm_v1_reset(handle: *mut HostAudioStream) -> Status {
    let reset = |stream: &mut HostAudioStream| {
        stream.reset();
        Ok(())
    };
    // SAFETY: the host grants exclusive access.
    unsafe { call(handle, reset) }
}

#[test]
fn stream_panics_become_status_codes() {
    let mut stream = HostAudioStream::new(ClockId(1));
    // SAFETY: this test owns the stream exclusively.
    let status = unsafe { call(&mut stream, |_| panic!("simulated stream panic")) };
    assert_eq!(status, Status::Panic);
}
