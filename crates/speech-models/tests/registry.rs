use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::{Arc, Barrier, Mutex};

use speech_models::{
    ModelCapabilities, ModelError, ModelKey, ModelLoader, ModelRegistry, Resources,
};

const LIMITS: Resources = Resources {
    models: 1,
    memory_bytes: 8,
    worker_threads: 1,
    sessions: 2,
};

fn key() -> ModelKey {
    ModelKey {
        id: "synthetic".into(),
        engine_revision: "v1".into(),
        asset_hashes: [("fixture".into(), "ab".repeat(32))].into(),
        load_config: "cpu".into(),
    }
}

type Log = Arc<Mutex<Vec<&'static str>>>;

struct Handle {
    event: &'static str,
    log: Log,
    drop_gate: Option<Arc<Barrier>>,
}

impl Drop for Handle {
    fn drop(&mut self) {
        if let Some(gate) = &self.drop_gate {
            gate.wait();
            gate.wait();
        }
        self.log.lock().unwrap().push(self.event);
    }
}

struct Adapter {
    log: Log,
    caps: ModelCapabilities,
    fail_next: AtomicBool,
    load_gate: Option<Arc<Barrier>>,
    drop_gate: Option<Arc<Barrier>>,
}

impl Adapter {
    fn new(log: &Log) -> Self {
        Self {
            log: log.clone(),
            caps: ModelCapabilities {
                languages: vec!["zh-Hans".into(), "en".into()],
                mono_f32_rates_hz: vec![24_000],
                supports_timing: true,
                supports_cancellation: true,
                shareable: true,
                max_concurrent_calls: 1,
                memory_bytes: 8,
                worker_threads: 1,
            },
            fail_next: AtomicBool::new(false),
            load_gate: None,
            drop_gate: None,
        }
    }
}

impl ModelLoader for Adapter {
    type Model = Handle;

    fn capabilities(&self, _: &ModelKey) -> Result<ModelCapabilities, ModelError> {
        Ok(self.caps.clone())
    }

    fn load(&self, _: &ModelKey) -> Result<Handle, ModelError> {
        self.log.lock().unwrap().push("load");
        if self.fail_next.swap(false, Ordering::Relaxed) {
            return Err(ModelError::Load("offline fixture unavailable".into()));
        }
        if let Some(gate) = &self.load_gate {
            gate.wait();
            gate.wait();
        }
        Ok(Handle {
            event: "drop model",
            log: self.log.clone(),
            drop_gate: self.drop_gate.clone(),
        })
    }
}

#[test]
fn sessions_isolate_language_and_share_one_execution_slot_until_release() {
    let log = Log::default();
    let registry = ModelRegistry::new(Adapter::new(&log), LIMITS);
    let key = key();
    assert_eq!(registry.capabilities(&key).unwrap().max_concurrent_calls, 1);
    assert!(log.lock().unwrap().is_empty());
    let first = registry.open_session(&key, "en").unwrap();
    assert_eq!(registry.try_unload(&key), Err(ModelError::InUse));
    let second = registry.open_session(&key, "zh-Hans").unwrap();
    assert_ne!(first.id(), second.id());
    assert_eq!((first.language(), second.language()), ("en", "zh-Hans"));
    assert_eq!(registry.usage(), LIMITS);
    assert_eq!(
        registry.open_session(&key, "en").err(),
        Some(ModelError::Limit("sessions"))
    );
    let running = first.try_call().unwrap();
    drop(first);
    assert_eq!(second.try_call().err(), Some(ModelError::Busy));
    registry.unload_when_idle(&key).unwrap();
    assert_eq!(registry.try_unload(&key), Err(ModelError::InUse));
    drop(running);
    assert_eq!(
        registry.open_session(&key, "en").err(),
        Some(ModelError::Draining)
    );
    let pending = second.clone();
    drop(second);
    let call = pending.try_call().unwrap();
    drop(pending);
    assert_eq!(call.model().event, "drop model");
    assert_eq!(registry.try_unload(&key), Err(ModelError::InUse));
    assert_eq!(*log.lock().unwrap(), ["load"]);
    drop(call);
    assert_eq!(registry.usage(), Resources::default());
    assert_eq!(registry.try_unload(&key), Err(ModelError::NotLoaded));
    assert_eq!(*log.lock().unwrap(), ["load", "drop model"]);
}

#[test]
fn last_dependent_voice_closes_before_model() {
    let log = Log::default();
    let registry = ModelRegistry::new(Adapter::new(&log), LIMITS);
    let session = registry.open_session(&key(), "en").unwrap();
    let voice = session.bind_voice(Handle {
        event: "drop voice",
        log: log.clone(),
        drop_gate: None,
    });
    drop(session);
    registry.unload_when_idle(&key()).unwrap();
    registry.unload_when_idle(&key()).unwrap();
    assert_eq!(registry.try_unload(&key()), Err(ModelError::InUse));
    assert_eq!(voice.voice().event, "drop voice");
    drop(voice);
    assert_eq!(*log.lock().unwrap(), ["load", "drop voice", "drop model"]);
}

#[test]
fn failed_load_frees_all_reservations_and_idle_reuse_avoids_reload() {
    let log = Log::default();
    let adapter = Adapter::new(&log);
    adapter.fail_next.store(true, Ordering::Relaxed);
    let registry = ModelRegistry::new(adapter, LIMITS);
    assert!(matches!(
        registry.open_session(&key(), "en"),
        Err(ModelError::Load(_))
    ));
    assert_eq!(registry.usage(), Resources::default());
    drop(registry.open_session(&key(), "en").unwrap());
    drop(registry.open_session(&key(), "zh-Hans").unwrap());
    assert_eq!(
        registry.usage(),
        Resources {
            sessions: 0,
            ..LIMITS
        }
    );
    registry.try_unload(&key()).unwrap();
    assert_eq!(registry.usage(), Resources::default());
    assert_eq!(*log.lock().unwrap(), ["load", "load", "drop model"]);
}

#[test]
fn incompatible_keys_are_charged_independently_before_loading() {
    let log = Log::default();
    let registry = ModelRegistry::new(Adapter::new(&log), LIMITS);
    drop(registry.open_session(&key(), "en").unwrap());
    for other in [
        ModelKey {
            id: "other".into(),
            ..key()
        },
        ModelKey {
            engine_revision: "v2".into(),
            ..key()
        },
        ModelKey {
            load_config: "simd".into(),
            ..key()
        },
        ModelKey {
            asset_hashes: [("fixture".into(), "cd".repeat(32))].into(),
            ..key()
        },
        ModelKey {
            asset_hashes: [("vad".into(), "ab".repeat(32))].into(),
            ..key()
        },
    ] {
        assert_eq!(
            registry.open_session(&other, "en").err(),
            Some(ModelError::Limit("models"))
        );
    }
    assert_eq!(*log.lock().unwrap(), ["load"]);
    registry.unload_when_idle(&key()).unwrap();
    assert_eq!(registry.usage(), Resources::default());
}

#[test]
fn memory_and_worker_limits_include_idle_residents_without_overflow() {
    for (memory_bytes, expected) in [(u64::MAX, "memory"), (8, "worker threads")] {
        let log = Log::default();
        let mut adapter = Adapter::new(&log);
        adapter.caps.memory_bytes = memory_bytes;
        let registry = ModelRegistry::new(
            adapter,
            Resources {
                models: 2,
                memory_bytes: u64::MAX,
                ..LIMITS
            },
        );
        drop(registry.open_session(&key(), "en").unwrap());
        let other = ModelKey {
            id: "other".into(),
            ..key()
        };
        assert_eq!(
            registry.open_session(&other, "en").err(),
            Some(ModelError::Limit(expected))
        );
        assert_eq!(registry.usage().memory_bytes, memory_bytes);
        assert_eq!(*log.lock().unwrap(), ["load"]);
    }
}

#[test]
fn invalid_requests_never_load_and_exclusive_models_reject_second_session() {
    let log = Log::default();
    let mut adapter = Adapter::new(&log);
    adapter.caps.shareable = false;
    adapter.caps.max_concurrent_calls = 2;
    let registry = ModelRegistry::new(adapter, LIMITS);
    let malformed = ModelKey {
        asset_hashes: Default::default(),
        ..key()
    };
    assert!(matches!(
        registry.open_session(&malformed, "en"),
        Err(ModelError::Invalid(_))
    ));
    assert_eq!(
        registry.open_session(&key(), "fr").err(),
        Some(ModelError::UnsupportedLanguage)
    );
    assert!(log.lock().unwrap().is_empty());
    let first = registry.open_session(&key(), "en").unwrap();
    assert_eq!(
        registry.open_session(&key(), "en").err(),
        Some(ModelError::Busy)
    );
    let one = first.try_call().unwrap();
    let two = first.try_call().unwrap();
    assert!(std::ptr::eq(one.model(), two.model()));
    assert_eq!(first.try_call().err(), Some(ModelError::Busy));
    drop((one, two, first));
    registry.open_session(&key(), "en").unwrap();
}

#[test]
fn dropping_registry_reclaims_idle_models_and_keeps_active_sessions_usable() {
    let log = Log::default();
    let registry = ModelRegistry::new(
        Adapter::new(&log),
        Resources {
            models: 2,
            memory_bytes: 16,
            worker_threads: 2,
            sessions: 2,
        },
    );
    let session = registry.open_session(&key(), "en").unwrap();
    let other = ModelKey {
        id: "other".into(),
        ..key()
    };
    drop(registry.open_session(&other, "en").unwrap());
    drop(registry);
    assert_eq!(*log.lock().unwrap(), ["load", "load", "drop model"]);
    let call = session.try_call().unwrap();
    drop(session);
    assert_eq!(call.model().event, "drop model");
    drop(call);
    assert_eq!(
        *log.lock().unwrap(),
        ["load", "load", "drop model", "drop model"]
    );
}

#[cfg(not(target_family = "wasm"))]
#[test]
fn drain_racing_with_load_preserves_only_the_admitted_session() {
    let log = Log::default();
    let gate = Arc::new(Barrier::new(2));
    let mut adapter = Adapter::new(&log);
    adapter.load_gate = Some(gate.clone());
    let registry = ModelRegistry::new(adapter, LIMITS);
    std::thread::scope(|scope| {
        let opening = scope.spawn(|| registry.open_session(&key(), "en"));
        gate.wait();
        let usage = registry.usage();
        let racing_session = registry.open_session(&key(), "en");
        let immediate = registry.try_unload(&key());
        let drain = registry.unload_when_idle(&key());
        gate.wait();
        assert_eq!(
            usage,
            Resources {
                sessions: 1,
                ..LIMITS
            }
        );
        assert_eq!(racing_session.err(), Some(ModelError::Busy));
        assert_eq!(immediate, Err(ModelError::InUse));
        drain.unwrap();
        let admitted = opening.join().unwrap().unwrap();
        assert_eq!(
            registry.open_session(&key(), "en").err(),
            Some(ModelError::Draining)
        );
        admitted.try_call().unwrap();
    });
    assert_eq!(registry.usage(), Resources::default());
    assert_eq!(*log.lock().unwrap(), ["load", "drop model"]);
}

#[cfg(not(target_family = "wasm"))]
#[test]
fn model_budget_remains_reserved_until_the_destructor_returns() {
    let log = Log::default();
    let gate = Arc::new(Barrier::new(2));
    let mut adapter = Adapter::new(&log);
    adapter.drop_gate = Some(gate.clone());
    let registry = ModelRegistry::new(adapter, LIMITS);
    drop(registry.open_session(&key(), "en").unwrap());
    std::thread::scope(|scope| {
        let unloading = scope.spawn(|| registry.try_unload(&key()));
        gate.wait();
        let usage = registry.usage();
        let retry = registry.try_unload(&key());
        let existing = registry.open_session(&key(), "en");
        let other = registry.open_session(
            &ModelKey {
                id: "other".into(),
                ..key()
            },
            "en",
        );
        gate.wait();
        unloading.join().unwrap().unwrap();
        assert_eq!(
            usage,
            Resources {
                sessions: 0,
                ..LIMITS
            }
        );
        assert_eq!(retry, Err(ModelError::InUse));
        assert_eq!(existing.err(), Some(ModelError::Draining));
        assert_eq!(other.err(), Some(ModelError::Limit("models")));
    });
    assert_eq!(registry.usage(), Resources::default());
    assert_eq!(*log.lock().unwrap(), ["load", "drop model"]);
}
