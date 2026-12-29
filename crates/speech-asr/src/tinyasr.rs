//! Native TinyASR v10. The compiled-in lock is the trust root, the host supplies only bytes.

#[allow(unsafe_code)]
mod ffi;

use crate::{AsrEngine, AsrError, AsrSession, Language, SAMPLE_RATE, SessionConfig};
use ffi::{Decoder, NativeModel};
use serde::Deserialize;
use sha2::{Digest, Sha256};
use speech_models::manifest::{Asset, Model};
use speech_models::{
    ModelCapabilities, ModelError, ModelKey, ModelLoader, ModelRegistry, Resources,
};
use std::fmt::Write;
use std::fs::File;
use std::io::Read;
use std::path::{Path, PathBuf};
use std::time::Instant;

const MAX_SESSIONS: usize = 4;
const REVISION: &str = "8bdecc4d2bdd3eb53f3c7961372f8b102ea86dd0";

/// One local recognizer and language. Sessions can outlive this handle.
pub struct TinyAsr {
    registry: ModelRegistry<Loader>,
    key: ModelKey,
    language: Language,
    capabilities: ModelCapabilities,
}

impl TinyAsr {
    /// Verify the selected recognizer, required VAD and paragraph model before native use.
    /// The process selects a trusted library with SPEECH_TINYASR_LIBRARY or static linkage.
    pub fn load(dir: impl AsRef<Path>, language: Language, threads: u32) -> Result<Self, AsrError> {
        if !(1..=32).contains(&threads) {
            return Err(AsrError::Invalid("threads must be in 1..=32"));
        }
        let spec = model_spec(language)?;
        let key = spec.key(format!("threads={threads}"));
        let capabilities = ModelCapabilities {
            languages: vec![language.to_string()],
            mono_f32_rates_hz: vec![SAMPLE_RATE],
            supports_timing: true,
            supports_cancellation: true,
            shareable: true,
            max_concurrent_calls: MAX_SESSIONS,
            memory_bytes: 512 << 20,
            worker_threads: threads as usize - 1,
        };
        let limits = Resources {
            models: 1,
            memory_bytes: capabilities.memory_bytes,
            worker_threads: capabilities.worker_threads,
            sessions: MAX_SESSIONS,
        };
        let loader = Loader {
            dir: dir.as_ref().to_owned(),
            spec,
            capabilities: capabilities.clone(),
            threads,
        };
        let registry = ModelRegistry::new(loader, limits);
        // Warm the cache now so callers see model or library errors before opening a device.
        drop(registry.open_session(&key, language.as_str())?);
        Ok(Self {
            registry,
            key,
            language,
            capabilities,
        })
    }
}

impl AsrEngine for TinyAsr {
    fn capabilities(&self) -> ModelCapabilities {
        self.capabilities.clone()
    }

    fn create_session(&self, config: SessionConfig) -> Result<AsrSession, AsrError> {
        if !(1..=32).contains(&config.beam) {
            return Err(AsrError::Invalid("beam must be in 1..=32"));
        }
        let model = self
            .registry
            .open_session(&self.key, self.language.as_str())?;
        let decoder = Decoder::new(model.try_call()?, self.language, config)?;
        let start = Instant::now();
        Ok(AsrSession::new(
            model.id(),
            self.language,
            decoder,
            move || start.elapsed().as_nanos() as u64,
        ))
    }
}

fn model_spec(language: Language) -> Result<Model, ModelError> {
    #[derive(Deserialize)]
    struct Lock {
        models: Vec<Model>,
    }
    let lock: Lock = toml::from_str(include_str!("../../../models/tinyasr.toml"))
        .map_err(|_| ModelError::Invalid("embedded TinyASR manifest"))?;
    lock.models
        .into_iter()
        .find(|model| {
            model.engine_revision == REVISION
                && model.sample_rate_hz == SAMPLE_RATE
                && model.languages.iter().any(|code| code == language.as_str())
        })
        .ok_or(ModelError::UnsupportedLanguage)
}

struct Loader {
    dir: PathBuf,
    spec: Model,
    capabilities: ModelCapabilities,
    threads: u32,
}

impl ModelLoader for Loader {
    type Model = NativeModel;

    fn capabilities(&self, _: &ModelKey) -> Result<ModelCapabilities, ModelError> {
        Ok(self.capabilities.clone())
    }

    fn load(&self, key: &ModelKey) -> Result<NativeModel, ModelError> {
        if *key != self.spec.key(format!("threads={}", self.threads)) {
            return Err(ModelError::Invalid("TinyASR identity"));
        }
        let bytes = |role| {
            let asset = self
                .spec
                .assets
                .iter()
                .find(|a| a.role == role)
                .ok_or(ModelError::Invalid("TinyASR asset role"))?;
            read_verified(&self.dir, asset)
        };
        NativeModel::load(
            &bytes("asr")?,
            &bytes("vad")?,
            &bytes("para")?,
            self.threads,
        )
    }
}

fn read_verified(dir: &Path, asset: &Asset) -> Result<Vec<u8>, ModelError> {
    let file = asset
        .path
        .strip_prefix("cache/tinyasr/")
        .ok_or(ModelError::Invalid("TinyASR asset path"))?;
    let path = dir.join(file);
    let mut bytes = Vec::with_capacity(asset.size_bytes as usize);
    File::open(&path)
        .and_then(|f| f.take(asset.size_bytes + 1).read_to_end(&mut bytes))
        .map_err(|err| ModelError::Load(format!("{}: {err}", path.display())))?;
    if bytes.len() as u64 != asset.size_bytes {
        return Err(ModelError::Load(format!(
            "{file}: expected {} bytes",
            asset.size_bytes
        )));
    }
    let mut hash = String::with_capacity(64);
    for byte in Sha256::digest(&bytes) {
        write!(hash, "{byte:02x}").unwrap();
    }
    if hash != asset.sha256 {
        return Err(ModelError::Load(format!("{file}: SHA-256 mismatch")));
    }
    Ok(bytes)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn verify_the_buffer_passed_to_the_engine() {
        let dir = Path::new(env!("CARGO_MANIFEST_DIR")).join("../../models");
        let fixture = speech_models::manifest::Manifest::read(dir.join("manifest.toml")).unwrap();
        let mut asset = model_spec(Language::En).unwrap().assets.remove(0);
        let expected = &fixture.models()[0].assets[0];
        asset.path = format!("cache/tinyasr/{}", expected.path);
        asset.size_bytes = expected.size_bytes;
        assert!(
            matches!(read_verified(&dir, &asset), Err(ModelError::Load(reason)) if reason.contains("SHA-256"))
        );
        asset.sha256.clone_from(&expected.sha256);
        assert_eq!(
            read_verified(&dir, &asset).unwrap().len() as u64,
            asset.size_bytes
        );
    }
}
