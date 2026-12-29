use super::*;
use speech_runtime::SessionId;
use speech_runtime::asr::{AsrDecoder, AsrEventKind, Language, Word};
use std::ffi::CStr;

#[test]
fn reject_bad_options_and_missing_assets_before_publication() {
    fn create(dir: &[u8], language: &[u8], threads: u32) -> Status {
        let mut slot = ptr::null_mut();
        // SAFETY: both byte slices and the exclusive slot are valid throughout creation.
        let status = unsafe {
            speech_asr_v1_create(
                VERSION,
                dir.as_ptr().cast(),
                dir.len(),
                language.as_ptr().cast(),
                language.len(),
                threads,
                &mut slot,
            )
        };
        assert!(slot.is_null());
        status
    }

    let dir = env!("CARGO_MANIFEST_DIR").as_bytes();
    assert_eq!(create(b".", b"en", 1), Status::InvalidArgument);
    assert_eq!(create(dir, b"en\0", 1), Status::InvalidArgument);
    assert_eq!(create(dir, b"\xff", 1), Status::InvalidArgument);
    assert_eq!(create(dir, b"fr", 1), Status::InvalidArgument);
    assert_eq!(create(dir, b"en", 33), Status::InvalidArgument);
    assert_eq!(create(dir, b"en", 1), Status::ModelError);
}

// Force a provisional revision and a decoder panic without native assets.
struct TestDecoder;

impl AsrDecoder for TestDecoder {
    fn push(&mut self, _: &[f32]) -> Result<Vec<AsrEventKind>, AsrError> {
        Ok(vec![AsrEventKind::Partial {
            open: vec![],
            tail: vec![Word {
                text: "one\ntwo".into(),
                start: 0.0,
                end: 0.0,
                join: false,
            }],
        }])
    }

    fn finish(&mut self) -> Result<Vec<AsrEventKind>, AsrError> {
        panic!("decoder failed during finish")
    }
}

fn stream() -> *mut Recognizer {
    let session = AsrSession::new(SessionId(7), Language::En, TestDecoder, || 100);
    Box::into_raw(Box::new(Recognizer::new(session)))
}

#[test]
fn cancel_with_unread_events_preserves_order_and_releases_once() {
    let mut handle = stream();
    let mut line = JsonLine {
        data: ptr::null(),
        len: 0,
    };
    let mut input = 0.5;
    // SAFETY: our handle, input and output are exclusive. Consume each buffer
    // within the corresponding call interval before reusing the handle.
    unsafe {
        assert_eq!(speech_asr_v1_push_f32(handle, &input, 1), Status::Ok);
        input = 0.0;
        assert_eq!(
            speech_asr_v1_push_f32(handle, &input, 1),
            Status::Backpressure
        );
        assert_eq!(speech_asr_v1_finish(handle), Status::Backpressure);
        assert_eq!(speech_asr_v1_cancel(handle), Status::Ok);
        assert_eq!(speech_asr_v1_cancel(handle), Status::Ok);
        assert_eq!(speech_asr_v1_finish(handle), Status::InvalidState);
        assert_eq!(
            speech_asr_v1_next_jsonl(handle, ptr::null_mut()),
            Status::InvalidArgument
        );
        for (sequence, kind, text) in [(1, "partial", "one\ntwo"), (2, "cancelled", "")] {
            assert_eq!(speech_asr_v1_next_jsonl(handle, &mut line), Status::Ok);
            let bytes = CStr::from_ptr(line.data).to_bytes();
            assert_eq!(bytes.len(), line.len);
            assert_eq!(bytes.iter().position(|&b| b == b'\n'), Some(line.len - 1));
            let event: serde_json::Value = serde_json::from_slice(bytes).unwrap();
            assert_eq!(event["sequence"], sequence);
            assert_eq!(event["type"], kind);
            assert_eq!(event["raw_text"], text);
            assert_eq!(event["source_time_ns"], 62500);
        }
        assert_eq!(speech_asr_v1_next_jsonl(handle, &mut line), Status::Done);
        assert_eq!(speech_asr_v1_release(&mut handle), Status::Ok);
        assert!(handle.is_null());
    }
}

#[test]
fn reject_foreign_calls_and_release_even_after_a_panic() {
    let mut handle = stream();
    let address = handle.expose_provenance();
    thread::spawn(move || {
        let mut alias = ptr::with_exposed_provenance_mut::<Recognizer>(address);
        // SAFETY: the owner waits for this thread before any further use. The
        // entry points must read only the thread ID and leave the slot intact.
        unsafe {
            assert_eq!(speech_asr_v1_cancel(alias), Status::WrongThread);
            assert_eq!(speech_asr_v1_release(&mut alias), Status::WrongThread);
        }
        assert_eq!(alias.addr(), address);
    })
    .join()
    .unwrap();

    // SAFETY: exclusive access is back on the creating thread.
    unsafe {
        assert_eq!(speech_asr_v1_finish(handle), Status::Panic);
        assert_eq!(speech_asr_v1_cancel(handle), Status::Faulted);
        assert_eq!(speech_asr_v1_release(&mut handle), Status::Ok);
        assert!(handle.is_null());
    }
}
