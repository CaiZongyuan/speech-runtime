use super::{Host, Pcm, dispatch};
use std::cell::RefCell;

// Each module instance has private memory. JS fills these initialized slices between
// calls. Rust never dereferences an address supplied by JS or retains host views.
#[derive(Default)]
struct Bridge {
    host: Option<Host>,
    command: Vec<u8>,
    f32_samples: Vec<f32>,
    i16_samples: Vec<i16>,
    reply: Vec<u8>,
}

thread_local! {
    static BRIDGE: RefCell<Bridge> = RefCell::default();
}

// SAFETY: this cdylib owns the speech_v1_* export namespace. Lengths count elements.
#[unsafe(no_mangle)]
pub extern "C" fn speech_v1_buffer(kind: u32, len: usize) -> *mut u8 {
    BRIDGE.with_borrow_mut(|bridge| match kind {
        0 if len <= 65_536 => {
            bridge.command.resize(len, 0);
            bridge.command.as_mut_ptr()
        }
        1 if len <= 32_768 => {
            bridge.f32_samples.resize(len, 0.0);
            bridge.f32_samples.as_mut_ptr().cast()
        }
        2 if len <= 32_768 => {
            bridge.i16_samples.resize(len, 0);
            bridge.i16_samples.as_mut_ptr().cast()
        }
        _ => std::ptr::null_mut(),
    })
}

// SAFETY: unique export name. The result length and reply pointer are valid until
// the next call. There are no imports, callbacks or concurrent memory users.
#[unsafe(no_mangle)]
pub extern "C" fn speech_v1_dispatch() -> usize {
    BRIDGE.with_borrow_mut(|bridge| {
        let pcm = if bridge.i16_samples.is_empty() {
            Pcm::F32(&bridge.f32_samples)
        } else {
            Pcm::I16(&bridge.i16_samples)
        };
        let result = dispatch(&mut bridge.host, &bridge.command, pcm);
        bridge.f32_samples.fill(0.0);
        bridge.f32_samples.clear();
        bridge.i16_samples.fill(0);
        bridge.i16_samples.clear();
        bridge.reply = serde_json::to_vec(&result).expect("JSON values and strings serialize");
        bridge.reply.len()
    })
}

// SAFETY: unique export name, with the lifetime described above.
#[unsafe(no_mangle)]
pub extern "C" fn speech_v1_reply() -> *const u8 {
    BRIDGE.with_borrow(|bridge| bridge.reply.as_ptr())
}
