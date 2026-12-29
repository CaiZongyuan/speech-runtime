//! Native, offline verification of lock files. Source URIs are metadata only.

use std::collections::BTreeSet;
use std::fmt::{self, Write};
use std::fs::{self, File};
use std::io::{self, Read};
use std::path::{Path, PathBuf};

use serde::{Deserialize, Serialize};
use sha2::{Digest, Sha256};

use crate::{ModelKey, valid_hash};

#[derive(Debug, Deserialize)]
#[serde(deny_unknown_fields)]
struct LockFile {
    schema_version: u32,
    models: Vec<Model>,
}

#[derive(Debug, Deserialize, Serialize)]
#[serde(deny_unknown_fields)]
pub struct Model {
    pub id: String,
    pub synthetic: bool,
    pub engine_revision: String,
    pub languages: Vec<String>,
    pub sample_rate_hz: u32,
    pub quantization: String,
    pub assets: Vec<Asset>,
}

#[derive(Debug, Deserialize, Serialize)]
#[serde(deny_unknown_fields)]
pub struct Asset {
    pub role: String,
    pub path: String,
    pub source_uri: String,
    pub source_revision: String,
    pub license: String,
    pub size_bytes: u64,
    pub sha256: String,
}

#[derive(Debug)]
pub enum ManifestError {
    Io {
        path: PathBuf,
        source: io::Error,
    },
    Parse(toml::de::Error),
    Invalid(String),
    Size {
        path: String,
        expected: u64,
        actual: u64,
    },
    Sha256 {
        path: String,
        expected: String,
        actual: String,
    },
}

impl fmt::Display for ManifestError {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            Self::Io { path, source } => write!(f, "{}: {source}", path.display()),
            Self::Parse(error) => write!(f, "manifest parse error: {error}"),
            Self::Invalid(reason) => write!(f, "invalid manifest: {reason}"),
            Self::Size {
                path,
                expected,
                actual,
            } => write!(f, "{path}: expected {expected} bytes, found {actual}"),
            Self::Sha256 {
                path,
                expected,
                actual,
            } => write!(f, "{path}: expected SHA-256 {expected}, found {actual}"),
        }
    }
}

impl std::error::Error for ManifestError {
    fn source(&self) -> Option<&(dyn std::error::Error + 'static)> {
        match self {
            Self::Io { source, .. } => Some(source),
            Self::Parse(source) => Some(source),
            _ => None,
        }
    }
}

#[derive(Debug)]
pub struct Manifest {
    root: PathBuf,
    models: Vec<Model>,
}

impl Manifest {
    /// Read and validate metadata without requiring assets to be installed.
    pub fn read(path: impl AsRef<Path>) -> Result<Self, ManifestError> {
        let path = path.as_ref();
        let io_error = |source| ManifestError::Io {
            path: path.to_owned(),
            source,
        };
        let absolute = path.canonicalize().map_err(io_error)?;
        let text = fs::read_to_string(&absolute).map_err(io_error)?;
        Self::parse(&text, absolute.parent().unwrap())
    }

    /// Parse the exact lock supplied by the caller and resolve assets beneath root.
    pub fn parse(text: &str, root: &Path) -> Result<Self, ManifestError> {
        let root = root.canonicalize().map_err(|source| ManifestError::Io {
            path: root.to_owned(),
            source,
        })?;
        let lock: LockFile = toml::from_str(text).map_err(ManifestError::Parse)?;
        if lock.schema_version != 1 || lock.models.is_empty() {
            return Err(ManifestError::Invalid(
                "expected schema version 1 and at least one model".into(),
            ));
        }
        let mut ids = BTreeSet::new();
        for model in &lock.models {
            if !ids.insert(&model.id) {
                return Err(ManifestError::Invalid(format!(
                    "duplicate model {}",
                    model.id
                )));
            }
            model.validate()?;
        }
        Ok(Self {
            root,
            models: lock.models,
        })
    }

    pub fn models(&self) -> &[Model] {
        &self.models
    }

    /// Stream and check all files, including every auxiliary asset in the lock.
    pub fn verify(&self) -> Result<(), ManifestError> {
        for model in &self.models {
            for asset in &model.assets {
                asset.verify(&self.root)?;
            }
        }
        Ok(())
    }
}

impl Model {
    /// Construct the expected registry identity. The adapter remains responsible
    /// for checking the bytes it loads against these hashes.
    pub fn key(&self, load_config: impl Into<String>) -> ModelKey {
        ModelKey {
            id: self.id.clone(),
            engine_revision: self.engine_revision.clone(),
            asset_hashes: self
                .assets
                .iter()
                .map(|a| (a.role.clone(), a.sha256.clone()))
                .collect(),
            load_config: load_config.into(),
        }
    }

    fn validate(&self) -> Result<(), ManifestError> {
        if self.id.trim().is_empty()
            || self.engine_revision.trim().is_empty()
            || self.quantization.trim().is_empty()
            || self.sample_rate_hz == 0
            || self.languages.is_empty()
            || self.languages.iter().any(|lang| lang.trim().is_empty())
            || self.assets.is_empty()
        {
            return Err(ManifestError::Invalid(format!(
                "incomplete model {:?}",
                self.id
            )));
        }
        let mut roles = BTreeSet::new();
        for asset in &self.assets {
            if !roles.insert(&asset.role)
                || asset.role.trim().is_empty()
                || asset.source_uri.trim().is_empty()
                || asset.source_revision.trim().is_empty()
                || asset.license.trim().is_empty()
                || !valid_hash(&asset.sha256)
            {
                return Err(ManifestError::Invalid(format!(
                    "invalid or duplicate asset {:?} for {}",
                    asset.role, self.id
                )));
            }
            // Use the same relative path syntax on Unix and Windows.
            if asset.path.contains(['\\', ':', '\0'])
                || asset
                    .path
                    .split('/')
                    .any(|part| matches!(part, "" | "." | ".."))
            {
                return Err(ManifestError::Invalid(format!(
                    "invalid asset path {:?}",
                    asset.path
                )));
            }
        }
        Ok(())
    }
}

impl Asset {
    fn verify(&self, root: &Path) -> Result<(), ManifestError> {
        let path = root.join(&self.path);
        let io_error = |source| ManifestError::Io {
            path: path.clone(),
            source,
        };
        let resolved = path.canonicalize().map_err(io_error)?;
        if !resolved.starts_with(root) || !resolved.metadata().map_err(io_error)?.is_file() {
            return Err(ManifestError::Invalid(format!(
                "{} must resolve to a file inside the manifest directory",
                self.path
            )));
        }
        self.verify_file(&resolved)
    }

    /// Check staged bytes before making them visible to a session.
    pub fn verify_file(&self, path: &Path) -> Result<(), ManifestError> {
        let io_error = |source| ManifestError::Io {
            path: path.to_owned(),
            source,
        };
        let file = File::open(path).map_err(io_error)?;
        let length = file.metadata().map_err(io_error)?.len();
        self.check_size(length)?;
        let mut input = file.take(length.saturating_add(1));
        let mut hash = Sha256::new();
        let mut buffer = [0; 8192];
        let mut count = 0;
        loop {
            let n = input.read(&mut buffer).map_err(io_error)?;
            if n == 0 {
                break;
            }
            count += n as u64;
            hash.update(&buffer[..n]);
        }
        self.check_size(count)?;
        let mut actual = String::with_capacity(64);
        for byte in hash.finalize() {
            write!(actual, "{byte:02x}").unwrap();
        }
        if self.sha256 != actual {
            return Err(ManifestError::Sha256 {
                path: self.path.clone(),
                expected: self.sha256.clone(),
                actual,
            });
        }
        Ok(())
    }

    fn check_size(&self, actual: u64) -> Result<(), ManifestError> {
        if self.size_bytes != actual {
            return Err(ManifestError::Size {
                path: self.path.clone(),
                expected: self.size_bytes,
                actual,
            });
        }
        Ok(())
    }
}
