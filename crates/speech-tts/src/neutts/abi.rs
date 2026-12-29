//! Private subset of runtime/include/neutts.h at NEUTTS_REVISION.
use super::NEUTTS_VERSION;
use crate::TtsError;
use libloading::Library;
use std::ffi::{CStr, c_char, c_int, c_void};
use std::path::Path;
use std::ptr::NonNull;

pub(super) enum Model {}
pub(super) enum Voice {}
pub(super) enum Audio {}

#[repr(C)]
pub(super) struct Options {
    pub n_threads: c_int,
    pub data_dir: *const c_char,
    pub neural_engine: c_int,
    pub telemetry: c_int,
    reserved: [c_int; 4],
}

type AudioCallback = unsafe extern "C" fn(*const f32, usize, *mut c_void) -> c_int;
type WordCallback = unsafe extern "C" fn(c_int, *const c_char, f64, f64, *mut c_void);
type Close<T> = unsafe extern "C" fn(*mut T);

pub(super) struct Api {
    pub defaults: unsafe extern "C" fn() -> Options,
    pub model_open: unsafe extern "C" fn(
        *const c_char,
        *const c_char,
        *const Options,
        *mut *mut Model,
    ) -> c_int,
    pub model_close: Close<Model>,
    pub supports_language: unsafe extern "C" fn(*const Model, *const c_char) -> c_int,
    pub voice_open: unsafe extern "C" fn(
        *mut Model,
        *const c_char,
        *const c_char,
        *const c_char,
        *mut *mut Voice,
        *mut u32,
    ) -> c_int,
    pub voice_close: Close<Voice>,
    pub stream: unsafe extern "C" fn(
        *mut Model,
        *const Voice,
        *const c_char,
        *const c_char,
        u64,
        AudioCallback,
        WordCallback,
        *mut c_void,
        *mut *mut Audio,
    ) -> c_int,
    pub cut_short: unsafe extern "C" fn(*const Audio) -> c_int,
    pub audio_free: Close<Audio>,
    pub normalise:
        unsafe extern "C" fn(*const Model, *const c_char, *const c_char, *mut *mut c_char) -> c_int,
    pub string_free: Close<c_char>,
    _library: Library,
}

impl Api {
    /// The caller must supply a trusted library matching the pinned C ABI.
    pub unsafe fn load(path: &Path) -> Result<Self, TtsError> {
        // Use an explicit file, never a bare name searched on the loader path.
        let file = path.canonicalize().map_err(|_| TtsError::Library)?;
        // SAFETY: the caller guarantees trusted initializers and finalizers.
        let library = unsafe { Library::new(file) }.map_err(|_| TtsError::Library)?;
        // SAFETY: the names and signatures below match the pinned header. The
        // library outlives the version string and all copied function pointers.
        unsafe {
            let version = library
                .get::<unsafe extern "C" fn() -> *const c_char>(b"neutts_version")
                .map_err(|_| TtsError::AbiMismatch)?;
            let version = version();
            if version.is_null() || CStr::from_ptr(version).to_bytes() != NEUTTS_VERSION.as_bytes()
            {
                return Err(TtsError::AbiMismatch);
            }
            Ok(Self {
                defaults: *library
                    .get(b"neutts_options_default")
                    .map_err(|_| TtsError::AbiMismatch)?,
                model_open: *library
                    .get(b"neutts_model_open")
                    .map_err(|_| TtsError::AbiMismatch)?,
                model_close: *library
                    .get(b"neutts_model_close")
                    .map_err(|_| TtsError::AbiMismatch)?,
                supports_language: *library
                    .get(b"neutts_supports_language")
                    .map_err(|_| TtsError::AbiMismatch)?,
                voice_open: *library
                    .get(b"neutts_voice_open_ex")
                    .map_err(|_| TtsError::AbiMismatch)?,
                voice_close: *library
                    .get(b"neutts_voice_close")
                    .map_err(|_| TtsError::AbiMismatch)?,
                stream: *library
                    .get(b"neutts_synthesize_stream_words")
                    .map_err(|_| TtsError::AbiMismatch)?,
                cut_short: *library
                    .get(b"neutts_audio_cut_short")
                    .map_err(|_| TtsError::AbiMismatch)?,
                audio_free: *library
                    .get(b"neutts_audio_free")
                    .map_err(|_| TtsError::AbiMismatch)?,
                normalise: *library
                    .get(b"neutts_normalise")
                    .map_err(|_| TtsError::AbiMismatch)?,
                string_free: *library
                    .get(b"neutts_string_free")
                    .map_err(|_| TtsError::AbiMismatch)?,
                _library: library,
            })
        }
    }
}

/// Each owned out-pointer has one matching destructor. Its parent handle and
/// the DLL must outlive it, including on failed calls and early returns.
pub(super) struct Handle<T> {
    ptr: NonNull<T>,
    close: Close<T>,
}

impl<T> Handle<T> {
    /// `ptr` must be null or a uniquely owned handle freed by `close`.
    pub unsafe fn from_call(
        operation: &'static str,
        status: c_int,
        ptr: *mut T,
        close: Close<T>,
    ) -> Result<Self, TtsError> {
        let handle = NonNull::new(ptr).map(|ptr| Self { ptr, close });
        match status {
            0 => handle.ok_or(TtsError::InvalidOutput("missing native handle")),
            5 => Err(TtsError::UnsupportedLanguage),
            _ => Err(TtsError::Native { operation, status }),
        }
    }

    pub fn ptr(&self) -> *mut T {
        self.ptr.as_ptr()
    }
}

impl<T> Drop for Handle<T> {
    fn drop(&mut self) {
        // SAFETY: from_call pairs each unique non-null pointer with its
        // destructor. NeuTts drops dependents before their owning library.
        unsafe { (self.close)(self.ptr()) }
    }
}
