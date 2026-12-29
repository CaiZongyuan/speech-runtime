//! Private bindings to the pinned include/tinyasr.h. Keep the library alive through
//! model destruction and the model lease through the last session call, including free.

use crate::{AsrDecoder, AsrError, AsrEventKind, Language, SessionConfig};
use speech_models::{CallLease, ModelError};
use std::ffi::{CStr, CString, c_char, c_void};
use std::ptr::{self, NonNull};

#[cfg(not(tinyasr_static))]
fn library() -> Result<libloading::Library, ModelError> {
    let path = std::env::var_os("SPEECH_TINYASR_LIBRARY")
        .map(std::path::PathBuf::from)
        .filter(|p| p.is_absolute())
        .ok_or(ModelError::Invalid(
            "SPEECH_TINYASR_LIBRARY must point to an absolute, trusted TinyASR library",
        ))?;
    #[cfg(target_os = "android")]
    // SAFETY: the embedding process selects this trusted library. Bionic may
    // call its thread-local destructors after the last model is destroyed.
    // Keep code mapped until process exit, while freeing model memory normally.
    let loaded = unsafe {
        libloading::os::unix::Library::open(
            Some(&path),
            libc::RTLD_NOW | libc::RTLD_LOCAL | libc::RTLD_NODELETE,
        )
    }
    .map(libloading::Library::from);
    #[cfg(not(target_os = "android"))]
    // SAFETY: only process configuration selects the trusted native library.
    let loaded = unsafe { libloading::Library::new(&path) };
    loaded.map_err(|err| ModelError::Load(format!("{}: {err}", path.display())))
}

// Describe the ABI once so the optional static route and dynamic loader cannot drift.
macro_rules! bindings {
    ($(fn $name:ident($($arg:ident: $ty:ty),*) -> $result:ty;)+) => {
        #[cfg(tinyasr_static)]
        unsafe extern "C" {
            $(fn $name($($arg: $ty),*) -> $result;)+
        }

        struct Api {
            $($name: unsafe extern "C" fn($($ty),*) -> $result,)+
            #[cfg(not(tinyasr_static))]
            _library: libloading::Library,
        }

        impl Api {
            fn load() -> Result<Self, ModelError> {
                #[cfg(tinyasr_static)]
                let api = Self { $($name,)+ };
                #[cfg(not(tinyasr_static))]
                let api = {
                    let lib = library()?;
                    Self {
                        $(
                            // SAFETY: the pinned v10 header defines each listed function
                            // with the declared ABI. The same object owns the library.
                            $name: *unsafe { lib.get(stringify!($name).as_bytes()) }
                                .map_err(|err| ModelError::Load(err.to_string()))?,
                        )+
                        _library: lib,
                    }
                };
                // SAFETY: version takes no arguments and is called before creating handles.
                let version = unsafe { (api.tinyasr_version)() };
                if version != 10 {
                    return Err(ModelError::Load(format!("expected TinyASR ABI 10, found {version}")));
                }
                Ok(api)
            }
        }
    };
}

type ModelPtr = *mut c_void;
type SessionPtr = *mut c_void;
type Clock = Option<extern "C" fn() -> f64>;

bindings! {
    fn tinyasr_version() -> u32;
    fn tinyasr_load(asr: *const u8, n: usize, vad: *const u8, v: usize, err: *mut c_char, len: usize) -> ModelPtr;
    fn tinyasr_set_para(model: ModelPtr, bytes: *const u8, n: usize, err: *mut c_char, len: usize) -> i32;
    fn tinyasr_set_threads(model: ModelPtr, threads: u32) -> ();
    fn tinyasr_free(model: ModelPtr) -> ();
    fn tinyasr_session_new(model: *const c_void, lang: *const c_char, clock: Clock, beam: u32, low_cpu: i32, err: *mut c_char, len: usize) -> SessionPtr;
    fn tinyasr_session_set_context(session: SessionPtr, title: *const c_char, description: *const c_char, caption: *const c_char, score: f32) -> ();
    fn tinyasr_session_push(session: SessionPtr, pcm: *const f32, n: usize) -> *const c_char;
    fn tinyasr_session_finish(session: SessionPtr) -> *const c_char;
    fn tinyasr_session_free(session: SessionPtr) -> ();
}

fn reason(buffer: &[u8]) -> String {
    CStr::from_bytes_until_nul(buffer)
        .map(|s| s.to_string_lossy().into_owned())
        .unwrap_or_else(|_| "missing TinyASR error terminator".into())
}

pub(super) struct NativeModel {
    api: Api,
    ptr: NonNull<c_void>,
}

// SAFETY: v10 allows the immutable model to be shared across caller threads. All
// configuration finishes before publication. Only the final owner runs free.
unsafe impl Send for NativeModel {}
// SAFETY: each decoder acquires a distinct session. The model and pool are shareable.
unsafe impl Sync for NativeModel {}

impl NativeModel {
    pub(super) fn load(
        asr: &[u8],
        vad: &[u8],
        para: &[u8],
        threads: u32,
    ) -> Result<Self, ModelError> {
        let api = Api::load()?;
        let mut err = [0u8; 512];
        // SAFETY: all input slices live through this copying call. The writable error
        // buffer has the stated capacity, and TinyASR transfers ownership on success.
        let ptr = unsafe {
            (api.tinyasr_load)(
                asr.as_ptr(),
                asr.len(),
                vad.as_ptr(),
                vad.len(),
                err.as_mut_ptr().cast(),
                err.len(),
            )
        };
        let ptr = NonNull::new(ptr).ok_or_else(|| ModelError::Load(reason(&err)))?;
        let model = Self { api, ptr };
        // SAFETY: this model is still exclusive. The caller retains both buffers
        // until the synchronous setters have returned, before any session exists.
        let loaded = unsafe {
            (model.api.tinyasr_set_threads)(ptr.as_ptr(), threads);
            (model.api.tinyasr_set_para)(
                ptr.as_ptr(),
                para.as_ptr(),
                para.len(),
                err.as_mut_ptr().cast(),
                err.len(),
            )
        };
        if loaded != 1 {
            return Err(ModelError::Load(reason(&err)));
        }
        Ok(model)
    }
}

impl Drop for NativeModel {
    fn drop(&mut self) {
        // SAFETY: all decoder leases have ended. This owner releases the model once.
        unsafe { (self.api.tinyasr_free)(self.ptr.as_ptr()) };
    }
}

struct Context {
    hotwords: CString,
    approved: CString,
    score: f32,
    expires: Option<u64>,
}

impl Context {
    fn new(config: SessionConfig) -> Result<Self, AsrError> {
        fn source(values: &[String], separator: &str) -> Result<CString, AsrError> {
            if values.len() > 32 || values.iter().any(|s| s.len() > 4096 || s.trim().is_empty()) {
                return Err(AsrError::Invalid(
                    "expected up to 32 nonempty context entries per source",
                ));
            }
            if values.iter().map(String::len).sum::<usize>() > 4096 {
                return Err(AsrError::Invalid("context exceeds 4096 bytes per source"));
            }
            CString::new(values.join(separator)).map_err(|_| AsrError::Invalid("NUL in context"))
        }
        if !(0.0..=8.0).contains(&config.context_score) || config.context_score == 0.0 {
            return Err(AsrError::Invalid(
                "context score must be positive and at most 8",
            ));
        }
        // A standalone separator breaks title bigrams across unrelated hotwords.
        Ok(Self {
            hotwords: source(&config.hotwords, " | ")?,
            approved: source(&config.context, " ")?,
            score: config.context_score,
            expires: config.context_until_frame,
        })
    }

    fn expire(&mut self, samples: u64) {
        if self.expires.is_some_and(|at| at <= samples) {
            self.approved = CString::default();
            self.expires = None;
        }
    }
}

pub(super) struct Decoder {
    lease: CallLease<NativeModel>,
    ptr: NonNull<c_void>,
    context: Context,
    samples: u64,
}

impl Decoder {
    pub(super) fn new(
        lease: CallLease<NativeModel>,
        language: Language,
        config: SessionConfig,
    ) -> Result<Self, AsrError> {
        let beam = config.beam;
        let context = Context::new(config)?;
        let model = lease.model();
        let lang = CString::new(language.as_str()).unwrap();
        let mut err = [0u8; 512];
        // SAFETY: the model lease moves into the decoder. Inputs are valid through
        // the call, the language is NUL-terminated, and no clock callback is retained.
        let ptr = unsafe {
            (model.api.tinyasr_session_new)(
                model.ptr.as_ptr(),
                lang.as_ptr(),
                None,
                beam,
                0,
                err.as_mut_ptr().cast(),
                err.len(),
            )
        };
        let ptr = NonNull::new(ptr).ok_or_else(|| AsrError::Engine(reason(&err)))?;
        let mut decoder = Self {
            lease,
            ptr,
            context,
            samples: 0,
        };
        decoder.set_context();
        Ok(decoder)
    }

    fn set_context(&mut self) {
        let ctx = &mut self.context;
        ctx.expire(self.samples);
        // SAFETY: exclusive live session. The title and description strings are
        // NUL-terminated and copied into one graph. An absent caption is allowed.
        unsafe {
            (self.lease.model().api.tinyasr_session_set_context)(
                self.ptr.as_ptr(),
                ctx.hotwords.as_ptr(),
                ctx.approved.as_ptr(),
                ptr::null(),
                ctx.score,
            );
        }
    }

    fn feed(&mut self, pcm: &[f32]) -> Result<Vec<AsrEventKind>, AsrError> {
        // SAFETY: the session is live and exclusively borrowed. PCM remains valid
        // for the call and the returned buffer is copied before the next operation.
        unsafe {
            events((self.lease.model().api.tinyasr_session_push)(
                self.ptr.as_ptr(),
                pcm.as_ptr(),
                pcm.len(),
            ))
        }
    }
}

/// Safety: a non-null output must be the still-valid string returned by push or finish.
unsafe fn events(output: *const c_char) -> Result<Vec<AsrEventKind>, AsrError> {
    if output.is_null() {
        return Err(AsrError::Engine("missing TinyASR event array".into()));
    }
    // SAFETY: the caller holds the session until deserialization owns all strings.
    let bytes = unsafe { CStr::from_ptr(output) }.to_bytes();
    serde_json::from_slice(bytes)
        .map_err(|_| AsrError::Engine("invalid TinyASR event array".into()))
}

impl AsrDecoder for Decoder {
    fn push(&mut self, samples: &[f32]) -> Result<Vec<AsrEventKind>, AsrError> {
        let end = self.samples + samples.len() as u64;
        if let Some(at) = self.context.expires.filter(|at| *at <= end) {
            let (before, after) = samples.split_at((at - self.samples) as usize);
            let mut batch = self.feed(before)?;
            self.samples = at;
            self.set_context();
            if !after.is_empty() {
                batch.extend(self.feed(after)?);
            }
            self.samples = end;
            return Ok(batch);
        }
        self.samples = end;
        self.feed(samples)
    }

    fn finish(&mut self) -> Result<Vec<AsrEventKind>, AsrError> {
        // SAFETY: exclusive session, output consumed immediately before release.
        unsafe {
            events((self.lease.model().api.tinyasr_session_finish)(
                self.ptr.as_ptr(),
            ))
        }
    }
}

impl Drop for Decoder {
    fn drop(&mut self) {
        // SAFETY: the owning lease still pins both library and model during free.
        unsafe { (self.lease.model().api.tinyasr_session_free)(self.ptr.as_ptr()) };
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn combine_sources_and_expire_only_approved_context() {
        let mut context = Context::new(SessionConfig {
            hotwords: vec!["PyTorch".into(), "Alpha Fold".into()],
            context: vec!["Zipformer".into(), "runtime".into()],
            context_until_frame: Some(7),
            ..SessionConfig::default()
        })
        .unwrap();
        context.expire(6);
        assert_eq!(context.approved.to_bytes(), b"Zipformer runtime");
        assert_eq!(context.hotwords.to_bytes(), b"PyTorch | Alpha Fold");
        context.expire(7);
        assert!(context.approved.to_bytes().is_empty());
        assert_eq!(context.hotwords.to_bytes(), b"PyTorch | Alpha Fold");
        assert_eq!(context.expires, None);
    }

    #[test]
    fn reject_oversized_or_invalid_context() {
        for terms in [
            vec!["a".into(); 33],
            vec!["a".repeat(4097)],
            vec!["a\0b".into()],
        ] {
            assert!(
                Context::new(SessionConfig {
                    hotwords: terms,
                    ..SessionConfig::default()
                })
                .is_err()
            );
        }
        assert!(
            Context::new(SessionConfig {
                context_score: f32::NAN,
                ..SessionConfig::default()
            })
            .is_err()
        );
    }
}
