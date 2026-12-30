//! Worker-local NeuTTS Mini 1 baseline. No library is loaded until explicitly requested.
mod abi;
mod callbacks;

use crate::{TtsEngine, TtsError, TtsEvent, TtsRequest};
use abi::{Api, Handle, Model, Voice};
use std::ffi::{CStr, CString, c_void};
use std::path::{Path, PathBuf};
use std::ptr;

pub const NEUTTS_REVISION: &str = "508ae30ef672c0c523365d1671fbbd29851ada4d";
pub const NEUTTS_VERSION: &str = "2.0.1";

/// Use verified local assets. The transcript and language describe the voice
/// recording, independently of the language of each synthesis request.
pub struct NeuTtsConfig {
    pub library: PathBuf,
    pub backbone: PathBuf,
    pub decoder: PathBuf,
    pub data_dir: PathBuf,
    pub voice: PathBuf,
    pub transcript: String,
    pub voice_language: String,
    /// Zero selects the upstream default for this device.
    pub threads: u16,
}

/// Open on the worker that will synthesize. NonNull handles keep this type
/// thread-local, and exclusive access serializes all calls on this model.
pub struct NeuTts {
    // Field order is also destruction order.
    voice: Handle<Voice>,
    model: Handle<Model>,
    api: Api,
}

fn input(value: &str) -> Result<CString, TtsError> {
    if value.trim().is_empty() {
        return Err(TtsError::InvalidInput("empty field"));
    }
    CString::new(value).map_err(|_| TtsError::InvalidInput("embedded NUL"))
}

fn path(value: &Path) -> Result<CString, TtsError> {
    input(
        value
            .to_str()
            .ok_or(TtsError::InvalidInput("non-UTF-8 path"))?,
    )
}

impl NeuTts {
    /// Resolve and check the full symbol set before loading weights.
    ///
    /// # Safety
    /// The file and its dependencies must be trusted native code with safe
    /// load/unload routines and the pinned `neutts_version` signature. The
    /// version function must return a valid NUL-terminated string.
    pub unsafe fn probe(library: &Path) -> Result<String, TtsError> {
        // SAFETY: the caller guarantees the library and version function.
        unsafe { Api::load(library)? };
        Ok(NEUTTS_VERSION.to_owned())
    }

    /// Load the model and open one existing voice. Model telemetry is disabled.
    ///
    /// # Safety
    /// In addition to [Self::probe], the library must implement the exact
    /// [pinned ABI](https://github.com/neuphonic/neutts/blob/508ae30ef672c0c523365d1671fbbd29851ada4d/runtime/include/neutts.h),
    /// including same-thread, synchronous, non-overlapping callbacks. Verify the
    /// build and its assets independently. A version string cannot attest them.
    pub unsafe fn open(config: &NeuTtsConfig) -> Result<Self, TtsError> {
        let backbone = path(&config.backbone)?;
        let decoder = path(&config.decoder)?;
        let data_dir = path(&config.data_dir)?;
        let voice_path = path(&config.voice)?;
        let transcript = input(&config.transcript)?;
        let language = input(&config.voice_language)?;
        // SAFETY: the caller guarantees the pinned ABI. All strings and out
        // slots live through their calls. Options are initialized by the DLL.
        let api = unsafe { Api::load(&config.library)? };
        let mut model = ptr::null_mut();
        // SAFETY: all pointers are valid for this call. Ownership of the model
        // passes to the matching close function before opening a voice.
        let model = unsafe {
            let mut options = (api.defaults)();
            options.telemetry = 0;
            options.n_threads = i32::from(config.threads);
            options.data_dir = data_dir.as_ptr();
            let status =
                (api.model_open)(backbone.as_ptr(), decoder.as_ptr(), &options, &mut model);
            Handle::from_call("model_open", status, model, api.model_close)?
        };
        let mut voice = ptr::null_mut();
        let mut warnings = 0;
        // SAFETY: the model is live and exclusive, and the voice is always
        // dropped before its model, including on the warning path below.
        let voice = unsafe {
            let status = (api.voice_open)(
                model.ptr(),
                voice_path.as_ptr(),
                transcript.as_ptr(),
                language.as_ptr(),
                &mut voice,
                &mut warnings,
            );
            Handle::from_call("voice_open", status, voice, api.voice_close)?
        };
        const VOICE_WARN_TRANSCRIPT: u32 = 1 << 4;
        if warnings & VOICE_WARN_TRANSCRIPT != 0 {
            return Err(TtsError::VoiceMismatch);
        }
        Ok(Self { voice, model, api })
    }

    pub fn supports_language(&self, language: &str) -> Result<bool, TtsError> {
        let language = input(language)?;
        // SAFETY: the model is live and the input is NUL terminated.
        Ok(unsafe { (self.api.supports_language)(self.model.ptr(), language.as_ptr()) } != 0)
    }

    /// Obtain the upstream frontend text for an explicitly requested local trace.
    pub fn normalise(&mut self, text: &str, language: &str) -> Result<String, TtsError> {
        let text = input(text)?;
        let language = input(language)?;
        let mut output = ptr::null_mut();
        // SAFETY: input strings live through the call. Copy the returned C
        // string before its matching string_free runs on either return path.
        unsafe {
            let status = (self.api.normalise)(
                self.model.ptr(),
                text.as_ptr(),
                language.as_ptr(),
                &mut output,
            );
            let string = Handle::from_call("normalise", status, output, self.api.string_free)?;
            CStr::from_ptr(string.ptr())
                .to_str()
                .map(str::to_owned)
                .map_err(|_| TtsError::InvalidOutput("non-UTF-8 normalization"))
        }
    }
}

impl TtsEngine for NeuTts {
    fn normalise(&mut self, text: &str, language: &str) -> Result<String, TtsError> {
        NeuTts::normalise(self, text, language)
    }

    fn synthesize(
        &mut self,
        request: TtsRequest<'_>,
        cancelled: &dyn Fn() -> bool,
        emit: &mut dyn FnMut(TtsEvent) -> Result<(), TtsError>,
    ) -> Result<(), TtsError> {
        if cancelled() {
            return Err(TtsError::Cancelled);
        }
        let text = input(request.text)?;
        let language = input(request.language)?;
        let mut call = callbacks::Call::new(request, cancelled, emit);
        let mut audio = ptr::null_mut();
        // SAFETY: model and voice are exclusively borrowed together. The C ABI
        // invokes callbacks serially on this thread, retaining no pointers on
        // return. Always request the owned audio result for the truncation flag.
        let result = unsafe {
            let status = (self.api.stream)(
                self.model.ptr(),
                self.voice.ptr(),
                text.as_ptr(),
                language.as_ptr(),
                request.seed,
                callbacks::audio,
                callbacks::word,
                ptr::from_mut(&mut call).cast::<c_void>(),
                &mut audio,
            );
            Handle::from_call(
                "synthesize_stream_words",
                status,
                audio,
                self.api.audio_free,
            )
        };
        if let Some(error) = call.stopped {
            return Err(error);
        }
        if cancelled() {
            return Err(TtsError::Cancelled);
        }
        let audio = result?;
        // SAFETY: the result is owned until the end of this scope.
        if unsafe { (self.api.cut_short)(audio.ptr()) } != 0 {
            return Err(TtsError::Truncated);
        }
        if call.frames == 0 {
            return Err(TtsError::InvalidOutput("empty audio"));
        }
        Ok(())
    }
}
