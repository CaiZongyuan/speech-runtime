use crate::{GeneratedWord, PcmChunk, SAMPLE_RATE, TtsError, TtsEvent, TtsRequest};
use std::ffi::{CStr, c_char, c_int, c_void};
use std::panic::{AssertUnwindSafe, catch_unwind};
use std::slice;

pub(super) struct Call<'a> {
    request: TtsRequest<'a>,
    cancelled: &'a dyn Fn() -> bool,
    emit: &'a mut dyn FnMut(TtsEvent) -> Result<(), TtsError>,
    pub frames: u64,
    next_word: u32,
    pub stopped: Option<TtsError>,
}

impl<'a> Call<'a> {
    pub fn new(
        request: TtsRequest<'a>,
        cancelled: &'a dyn Fn() -> bool,
        emit: &'a mut dyn FnMut(TtsEvent) -> Result<(), TtsError>,
    ) -> Self {
        Self {
            request,
            cancelled,
            emit,
            frames: 0,
            next_word: 0,
            stopped: None,
        }
    }

    // Latch even a word callback's failure. That callback returns void, so
    // suppress all following events and tell C to stop at the next PCM block.
    fn deliver(&mut self, make: impl FnOnce(&mut Self) -> Result<TtsEvent, TtsError>) -> c_int {
        if self.stopped.is_some() {
            return 0;
        }
        let result = catch_unwind(AssertUnwindSafe(|| {
            if (self.cancelled)() {
                return Err(TtsError::Cancelled);
            }
            let event = make(self)?;
            (self.emit)(event)?;
            if (self.cancelled)() {
                return Err(TtsError::Cancelled);
            }
            Ok(())
        }));
        self.stopped = match result {
            Ok(Ok(())) => return 1,
            Ok(Err(error)) => Some(error),
            Err(payload) => {
                // User panic payloads may panic again on drop across the C ABI.
                std::mem::forget(payload);
                Some(TtsError::CallbackPanicked)
            }
        };
        0
    }
}

pub(super) unsafe extern "C" fn audio(samples: *const f32, len: usize, user: *mut c_void) -> c_int {
    // SAFETY: user points to our stack Call until stream returns. The pinned
    // ABI guarantees that callbacks never overlap or re-enter one another.
    let call = unsafe { &mut *user.cast::<Call<'_>>() };
    call.deliver(|call| {
        if samples.is_null() || len == 0 {
            return Err(TtsError::InvalidOutput("empty PCM block"));
        }
        if len as u64 > 30 * u64::from(SAMPLE_RATE) - call.frames {
            return Err(TtsError::Truncated);
        }
        // SAFETY: the DLL supplies len initialized samples for this callback.
        // The 30-second bound also keeps the slice size below isize::MAX.
        let samples = unsafe { slice::from_raw_parts(samples, len) };
        if samples.iter().any(|s| !(-1.0..=1.0).contains(s)) {
            return Err(TtsError::InvalidOutput("invalid PCM sample"));
        }
        let first_frame = call.frames;
        call.frames += len as u64;
        Ok(TtsEvent::Pcm(PcmChunk {
            request: call.request.request,
            segment: call.request.segment,
            first_frame,
            samples: samples.to_vec(),
        }))
    })
}

pub(super) unsafe extern "C" fn word(
    index: c_int,
    text: *const c_char,
    start_s: f64,
    end_s: f64,
    user: *mut c_void,
) {
    // SAFETY: same synchronous, exclusive user pointer as in audio().
    let call = unsafe { &mut *user.cast::<Call<'_>>() };
    call.deliver(|call| {
        if text.is_null() || u32::try_from(index) != Ok(call.next_word) {
            return Err(TtsError::InvalidOutput("missing or unordered word"));
        }
        // Streamer::say subtracts the trimmed lead-in in seconds. A first
        // word at frame zero can round just below zero (e.g. -5.55e-17 s).
        let half_sample = 0.5 / f64::from(SAMPLE_RATE);
        if !start_s.is_finite()
            || !end_s.is_finite()
            || start_s < -half_sample
            || end_s < start_s.max(0.0)
        {
            return Err(TtsError::InvalidOutput("invalid word timing"));
        }
        let start_s = start_s.max(0.0);
        // SAFETY: text is a NUL-terminated string valid for this callback only.
        let text = unsafe { CStr::from_ptr(text) }
            .to_str()
            .map_err(|_| TtsError::InvalidOutput("non-UTF-8 word"))?;
        let index = call.next_word;
        call.next_word += 1;
        Ok(TtsEvent::Word(GeneratedWord {
            request: call.request.request,
            segment: call.request.segment,
            index,
            text: text.to_owned(),
            start_s,
            end_s,
        }))
    });
}
