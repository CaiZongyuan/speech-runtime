//! On-demand model ownership for synchronous hosts. Keep registry operations and
//! handle destruction off audio callbacks. The caller chooses the worker thread.

use std::collections::BTreeMap;
use std::fmt;
use std::sync::{Arc, Mutex, Weak};

use speech_core::SessionId;

#[cfg(all(feature = "manifest", not(target_family = "wasm")))]
pub mod manifest;

/// Include every load-affecting setting in a canonical configuration string.
/// Per-session preferences such as language belong to the session.
#[derive(Clone, Debug, Eq, Ord, PartialEq, PartialOrd)]
pub struct ModelKey {
    pub id: String,
    pub engine_revision: String,
    /// Asset role to lowercase SHA-256 in hex, including auxiliary assets.
    pub asset_hashes: BTreeMap<String, String>,
    pub load_config: String,
}

fn valid_hash(hash: &str) -> bool {
    hash.len() == 64
        && hash
            .bytes()
            .all(|b| b.is_ascii_hexdigit() && !b.is_ascii_uppercase())
}

/// Reservations are upper bounds declared by the adapter, in addition to the
/// caller's buffers and executor. Zero worker threads allows caller-driven WASM.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct ModelCapabilities {
    pub languages: Vec<String>,
    pub mono_f32_rates_hz: Vec<u32>,
    pub supports_timing: bool,
    pub supports_cancellation: bool,
    pub shareable: bool,
    pub max_concurrent_calls: usize,
    pub memory_bytes: u64,
    pub worker_threads: usize,
}

/// Implementations must report stable capabilities for a key and verify the
/// assets against that key before constructing a model. Both methods run on
/// the caller's thread, outside the registry lock.
pub trait ModelLoader {
    type Model;
    fn capabilities(&self, key: &ModelKey) -> Result<ModelCapabilities, ModelError>;
    fn load(&self, key: &ModelKey) -> Result<Self::Model, ModelError>;
}

/// Registry-wide capacity or current reservations, including loads in progress.
#[derive(Clone, Copy, Debug, Default, Eq, PartialEq)]
pub struct Resources {
    pub models: usize,
    pub memory_bytes: u64,
    pub worker_threads: usize,
    pub sessions: usize,
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub enum ModelError {
    Invalid(&'static str),
    UnsupportedLanguage,
    Limit(&'static str),
    Busy,
    InUse,
    Draining,
    NotLoaded,
    Load(String),
}

impl fmt::Display for ModelError {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            Self::Invalid(field) => write!(f, "invalid model {field}"),
            Self::UnsupportedLanguage => f.write_str("unsupported session language"),
            Self::Limit(resource) => write!(f, "registry limit reached for {resource}"),
            Self::Busy => f.write_str("model busy, retry later"),
            Self::InUse => f.write_str("model still in use"),
            Self::Draining => f.write_str("model draining"),
            Self::NotLoaded => f.write_str("model is not loaded"),
            Self::Load(reason) => write!(f, "model load failed: {reason}"),
        }
    }
}

impl std::error::Error for ModelError {}

struct Entry<M> {
    capabilities: ModelCapabilities,
    // None while loading or destroying the model. Keep its budget charged.
    resident: Option<Arc<Resident<M>>>,
    sessions: usize,
    draining: bool,
}

struct State<M> {
    entries: BTreeMap<Arc<ModelKey>, Entry<M>>,
    last_id: u64,
}

struct Admission<M> {
    id: SessionId,
    resident: Option<Arc<Resident<M>>>,
}

impl<M> State<M> {
    fn usage(&self) -> Resources {
        let mut usage = Resources::default();
        for entry in self.entries.values() {
            usage.models += 1;
            usage.memory_bytes += entry.capabilities.memory_bytes;
            usage.worker_threads += entry.capabilities.worker_threads;
            usage.sessions += entry.sessions;
        }
        usage
    }

    fn admit(
        &mut self,
        key: &Arc<ModelKey>,
        caps: ModelCapabilities,
        limits: Resources,
    ) -> Result<Admission<M>, ModelError> {
        let usage = self.usage();
        let id = self
            .last_id
            .checked_add(1)
            .ok_or(ModelError::Limit("session IDs"))?;
        let resident = if let Some(entry) = self.entries.get_mut(key) {
            if entry.draining {
                return Err(ModelError::Draining);
            }
            if entry.capabilities != caps {
                return Err(ModelError::Invalid("capability change for resident key"));
            }
            if !caps.shareable && entry.sessions > 0 {
                return Err(ModelError::Busy);
            }
            let resident = entry.resident.clone().ok_or(ModelError::Busy)?;
            if usage.sessions >= limits.sessions {
                return Err(ModelError::Limit("sessions"));
            }
            entry.sessions += 1;
            Some(resident)
        } else {
            if usage.sessions >= limits.sessions {
                return Err(ModelError::Limit("sessions"));
            }
            if usage.models >= limits.models {
                return Err(ModelError::Limit("models"));
            }
            if caps.memory_bytes > limits.memory_bytes - usage.memory_bytes {
                return Err(ModelError::Limit("memory"));
            }
            if caps.worker_threads > limits.worker_threads - usage.worker_threads {
                return Err(ModelError::Limit("worker threads"));
            }
            self.entries.insert(
                key.clone(),
                Entry {
                    capabilities: caps,
                    resident: None,
                    sessions: 1,
                    draining: false,
                },
            );
            None
        };
        self.last_id = id;
        Ok(Admission {
            id: SessionId(id),
            resident,
        })
    }
}

// Created before calling external code. A failed load drops this immediately.
// On success the model owns it, so the reservation lasts through its destructor.
struct Reservation<M> {
    state: Weak<Mutex<State<M>>>,
    key: Arc<ModelKey>,
}

impl<M> Drop for Reservation<M> {
    fn drop(&mut self) {
        if let Some(state) = self.state.upgrade() {
            state.lock().unwrap().entries.remove(&self.key);
        }
    }
}

struct Resident<M> {
    model: M,
    available_calls: Mutex<usize>,
    reservation: Reservation<M>,
}

/// A bounded cache for one adapter. Share the registry between workers using
/// an Arc when the adapter and model support concurrent access.
pub struct ModelRegistry<L: ModelLoader> {
    loader: L,
    limits: Resources,
    state: Arc<Mutex<State<L::Model>>>,
}

impl<L: ModelLoader> ModelRegistry<L> {
    pub fn new(loader: L, limits: Resources) -> Self {
        Self {
            loader,
            limits,
            state: Arc::new(Mutex::new(State {
                entries: BTreeMap::new(),
                last_id: 0,
            })),
        }
    }

    pub fn usage(&self) -> Resources {
        self.state.lock().unwrap().usage()
    }

    pub fn capabilities(&self, key: &ModelKey) -> Result<ModelCapabilities, ModelError> {
        if key.id.trim().is_empty()
            || key.engine_revision.trim().is_empty()
            || key.asset_hashes.is_empty()
            || key
                .asset_hashes
                .iter()
                .any(|(role, hash)| role.trim().is_empty() || !valid_hash(hash))
        {
            return Err(ModelError::Invalid("key"));
        }
        let caps = self.loader.capabilities(key)?;
        if caps.languages.is_empty()
            || caps.languages.iter().any(|s| s.trim().is_empty())
            || caps.mono_f32_rates_hz.is_empty()
            || caps.mono_f32_rates_hz.contains(&0)
            || caps.max_concurrent_calls == 0
        {
            return Err(ModelError::Invalid("capabilities"));
        }
        Ok(caps)
    }

    /// A concurrent load of the same key returns Busy. Admission, including
    /// the first session's reservation, is atomic with respect to draining.
    pub fn open_session(
        &self,
        key: &ModelKey,
        language: &str,
    ) -> Result<ModelSession<L::Model>, ModelError> {
        let caps = self.capabilities(key)?;
        if !caps.languages.iter().any(|lang| lang == language) {
            return Err(ModelError::UnsupportedLanguage);
        }
        let key = Arc::new(key.clone());
        let max_calls = caps.max_concurrent_calls;
        let Admission { id, resident } =
            self.state.lock().unwrap().admit(&key, caps, self.limits)?;
        let resident = if let Some(resident) = resident {
            resident
        } else {
            let reservation = Reservation {
                state: Arc::downgrade(&self.state),
                key: key.clone(),
            };
            let model = self.loader.load(&key)?;
            let resident = Arc::new(Resident {
                model,
                available_calls: Mutex::new(max_calls),
                reservation,
            });
            self.state
                .lock()
                .unwrap()
                .entries
                .get_mut(&key)
                .unwrap()
                .resident = Some(resident.clone());
            resident
        };
        Ok(ModelSession(Arc::new(Session {
            resident,
            id,
            language: language.to_owned(),
        })))
    }

    /// Return InUse for live dependencies without changing admission.
    pub fn try_unload(&self, key: &ModelKey) -> Result<(), ModelError> {
        self.unload(key, false)
    }

    /// Stop new admissions. Existing sessions can still acquire engine calls.
    pub fn unload_when_idle(&self, key: &ModelKey) -> Result<(), ModelError> {
        self.unload(key, true)
    }

    fn unload(&self, key: &ModelKey, drain: bool) -> Result<(), ModelError> {
        let mut state = self.state.lock().unwrap();
        let entry = state.entries.get_mut(key).ok_or(ModelError::NotLoaded)?;
        if !drain {
            // A closing session can still hold its Arc just after releasing
            // the session count. Only the cache may own the last reference.
            let resident = entry.resident.as_ref().ok_or(ModelError::InUse)?;
            if Arc::strong_count(resident) != 1 {
                return Err(ModelError::InUse);
            }
        }
        entry.draining = true;
        if entry.sessions == 0 {
            let resident = entry.resident.take();
            drop(state);
            drop(resident);
        }
        Ok(())
    }
}

struct Session<M> {
    resident: Arc<Resident<M>>,
    id: SessionId,
    language: String,
}

impl<M> Drop for Session<M> {
    fn drop(&mut self) {
        let reservation = &self.resident.reservation;
        let Some(registry) = reservation.state.upgrade() else {
            return;
        };
        let mut state = registry.lock().unwrap();
        let entry = state.entries.get_mut(&reservation.key).unwrap();
        entry.sessions -= 1;
        if entry.sessions == 0 && entry.draining {
            // This session still owns the resident until after the lock drops.
            entry.resident.take();
        }
    }
}

/// Clones keep the same session alive, e.g. for queued requests. Store stream
/// history and cancellation in the owning SDK session, outside the shared model.
pub struct ModelSession<M>(Arc<Session<M>>);

impl<M> Clone for ModelSession<M> {
    fn clone(&self) -> Self {
        Self(self.0.clone())
    }
}

impl<M> ModelSession<M> {
    pub fn id(&self) -> SessionId {
        self.0.id
    }

    pub fn language(&self) -> &str {
        &self.0.language
    }

    /// Retain the lease through callbacks and engine release, even if the
    /// request has already been cancelled at the output boundary.
    pub fn try_call(&self) -> Result<CallLease<M>, ModelError> {
        let mut slots = self.0.resident.available_calls.lock().unwrap();
        if *slots == 0 {
            return Err(ModelError::Busy);
        }
        *slots -= 1;
        Ok(CallLease {
            session: self.clone(),
        })
    }

    pub fn bind_voice<V>(&self, voice: V) -> ModelVoice<M, V> {
        ModelVoice {
            voice,
            _session: self.clone(),
        }
    }
}

/// A single engine execution slot. Dropping the lease releases the slot.
pub struct CallLease<M> {
    session: ModelSession<M>,
}

impl<M> CallLease<M> {
    pub fn model(&self) -> &M {
        &self.session.0.resident.model
    }
}

impl<M> Drop for CallLease<M> {
    fn drop(&mut self) {
        *self.session.0.resident.available_calls.lock().unwrap() += 1;
    }
}

/// Fields drop in declaration order, closing the voice before its parent model.
pub struct ModelVoice<M, V> {
    voice: V,
    _session: ModelSession<M>,
}

impl<M, V> ModelVoice<M, V> {
    pub fn voice(&self) -> &V {
        &self.voice
    }
}
