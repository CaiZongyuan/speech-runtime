use super::{Status, call, check_array, check_pointer, guard};
use speech_runtime::asr::{AsrEngine, AsrError, AsrEvent, AsrSession, SessionConfig, TinyAsr};
use std::collections::VecDeque;
use std::ffi::c_char;
use std::panic::{AssertUnwindSafe, UnwindSafe};
use std::path::Path;
use std::thread::{self, ThreadId};
use std::{mem, ptr, slice, str};

#[cfg(test)]
mod tests;

const VERSION: u32 = 1;

impl From<AsrError> for Status {
    fn from(error: AsrError) -> Self {
        match error {
            AsrError::Invalid(_) => Self::InvalidArgument,
            AsrError::Frame(_) | AsrError::Stream(_) => Self::InvalidFrame,
            AsrError::State(_) => Self::InvalidState,
            AsrError::Model(_) => Self::ModelError,
            AsrError::Revision(_) | AsrError::Engine(_) => Self::Faulted,
        }
    }
}

pub struct Recognizer {
    owner: ThreadId,
    // A panic leaves the decoder poisoned. Only its owner can drop it.
    session: AssertUnwindSafe<AsrSession>,
    faulted: bool,
    done: bool,
    pending: VecDeque<AsrEvent>,
    line: Vec<u8>,
}

impl Recognizer {
    fn new(session: AsrSession) -> Self {
        Self {
            owner: thread::current().id(),
            session: AssertUnwindSafe(session),
            faulted: false,
            done: false,
            pending: VecDeque::new(),
            line: Vec::new(),
        }
    }
}

#[repr(C)]
pub struct JsonLine {
    data: *const c_char,
    len: usize,
}

// Safety: the host lends one live handle, with all calls serialized.
unsafe fn check_owner(handle: *mut Recognizer) -> Result<(), Status> {
    check_pointer(handle)?;
    // SAFETY: read only the immutable thread ID before borrowing any !Send state.
    if unsafe { (*handle).owner } != thread::current().id() {
        return Err(Status::WrongThread);
    }
    Ok(())
}

// Safety: as for check_owner, with exclusive access throughout the operation.
unsafe fn with_recognizer(
    handle: *mut Recognizer,
    operation: impl FnOnce(&mut Recognizer) -> Result<(), Status> + UnwindSafe,
) -> Status {
    guard(|| {
        // SAFETY: the caller lends a live handle. Only its owner reaches the borrow.
        let recognizer = unsafe {
            check_owner(handle)?;
            &mut *handle
        };
        if recognizer.faulted {
            return Err(Status::Faulted);
        }
        recognizer.faulted = true;
        let result = operation(recognizer);
        recognizer.faulted = matches!(result, Err(Status::Faulted));
        result
    })
}

// Safety: the caller lends one initialized, immutable byte array for 'a.
unsafe fn utf8<'a>(data: *const c_char, len: usize) -> Result<&'a str, Status> {
    check_array(data, len)?;
    // SAFETY: the host guarantees the extent and lifetime, shape checked above.
    let bytes = unsafe { slice::from_raw_parts(data.cast(), len) };
    if bytes.contains(&0) {
        return Err(Status::InvalidArgument);
    }
    str::from_utf8(bytes).map_err(|_| Status::InvalidArgument)
}

#[unsafe(no_mangle)]
pub extern "C" fn speech_asr_v1_version() -> u32 {
    VERSION
}

/// # Safety
/// Exclusively lend an initialized null slot and two disjoint readable byte slices.
#[unsafe(no_mangle)]
pub unsafe extern "C" fn speech_asr_v1_create(
    version: u32,
    model_dir: *const c_char,
    dir_len: usize,
    language: *const c_char,
    language_len: usize,
    threads: u32,
    slot: *mut *mut Recognizer,
) -> Status {
    let create = |slot: &mut *mut Recognizer| {
        if version != VERSION {
            return Err(Status::VersionMismatch);
        }
        if !slot.is_null() {
            return Err(Status::InvalidArgument);
        }
        // SAFETY: the host keeps both input arrays alive for this call.
        let (dir, language) = unsafe { (utf8(model_dir, dir_len)?, utf8(language, language_len)?) };
        if !Path::new(dir).is_absolute() {
            return Err(Status::InvalidArgument);
        }
        let engine = TinyAsr::load(dir, language.parse()?, threads)?;
        // The decoder's lease keeps the verified model and library alive.
        let session = engine.create_session(SessionConfig::default())?;
        *slot = Box::into_raw(Box::new(Recognizer::new(session)));
        Ok(())
    };
    // SAFETY: the caller exclusively lends its initialized slot.
    unsafe { call(slot, create) }
}

/// # Safety
/// Exclusively lend a live handle and a disjoint immutable array of sample_count floats.
#[unsafe(no_mangle)]
pub unsafe extern "C" fn speech_asr_v1_push_f32(
    handle: *mut Recognizer,
    samples: *const f32,
    sample_count: usize,
) -> Status {
    let push = |recognizer: &mut Recognizer| {
        if recognizer.done {
            return Err(Status::InvalidState);
        }
        if !recognizer.pending.is_empty() {
            return Err(Status::Backpressure);
        }
        if sample_count == 0 {
            return Err(Status::InvalidArgument);
        }
        check_array(samples, sample_count)?;
        // SAFETY: shape checked above. The caller guarantees initialized samples
        // through the synchronous push. Only owned events survive the call.
        let pcm = unsafe { slice::from_raw_parts(samples, sample_count) };
        recognizer.pending = recognizer.session.push(pcm)?.into();
        Ok(())
    };
    // SAFETY: the host exclusively lends its live handle.
    unsafe { with_recognizer(handle, push) }
}

/// # Safety
/// Exclusively lend a live handle.
#[unsafe(no_mangle)]
pub unsafe extern "C" fn speech_asr_v1_finish(handle: *mut Recognizer) -> Status {
    // SAFETY: the host exclusively lends its live handle.
    unsafe {
        with_recognizer(handle, |recognizer| {
            if !recognizer.done && !recognizer.pending.is_empty() {
                return Err(Status::Backpressure);
            }
            recognizer.pending.extend(recognizer.session.finish()?);
            recognizer.done = true;
            Ok(())
        })
    }
}

/// # Safety
/// Exclusively lend a live handle.
#[unsafe(no_mangle)]
pub unsafe extern "C" fn speech_asr_v1_cancel(handle: *mut Recognizer) -> Status {
    // SAFETY: the host exclusively lends its live handle.
    unsafe {
        with_recognizer(handle, |recognizer| {
            // Release immediately, preserving the sequence of already produced revisions.
            recognizer.pending.extend(recognizer.session.cancel()?);
            recognizer.done = true;
            Ok(())
        })
    }
}

/// # Safety
/// Exclusively lend a live handle and separate writable output storage. Copy the
/// borrowed bytes before the next call on this handle, including release.
#[unsafe(no_mangle)]
pub unsafe extern "C" fn speech_asr_v1_next_jsonl(
    handle: *mut Recognizer,
    out: *mut JsonLine,
) -> Status {
    let next = |recognizer: &mut Recognizer| {
        check_pointer(out)?;
        let Some(event) = recognizer.pending.pop_front() else {
            return Err(if recognizer.done {
                Status::Done
            } else {
                Status::Empty
            });
        };
        let line = &mut recognizer.line;
        line.clear();
        serde_json::to_writer(&mut *line, &event).map_err(|_| Status::Faulted)?;
        line.extend_from_slice(b"\n\0");
        let view = JsonLine {
            data: line.as_ptr().cast(),
            len: line.len() - 1,
        };
        // SAFETY: the host lends an aligned, disjoint writable output slot.
        unsafe { out.write(view) };
        Ok(())
    };
    // SAFETY: the host exclusively lends its live handle.
    unsafe { with_recognizer(handle, next) }
}

/// # Safety
/// Return the unique handle (or null) through its exclusive slot after all uses stop.
#[unsafe(no_mangle)]
pub unsafe extern "C" fn speech_asr_v1_release(slot: *mut *mut Recognizer) -> Status {
    let release = |slot: &mut *mut Recognizer| {
        if !slot.is_null() {
            // SAFETY: the caller returns the allocation from create once. Check
            // affinity before clearing the slot or destroying the decoder.
            unsafe {
                check_owner(*slot)?;
                drop(Box::from_raw(mem::replace(slot, ptr::null_mut())));
            }
        }
        Ok(())
    };
    // SAFETY: the caller exclusively lends its initialized slot.
    unsafe { call(slot, release) }
}
