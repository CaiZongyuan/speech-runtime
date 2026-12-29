use crate::{RequestId, SpeechError};
use std::sync::Arc;
use std::sync::atomic::{AtomicBool, Ordering};
#[cfg(not(target_family = "wasm"))]
use std::sync::{Condvar, Mutex};

#[derive(Debug, Default)]
struct Signals {
    cancelled: AtomicBool,
    released: AtomicBool,
    abandoned: AtomicBool,
    #[cfg(not(target_family = "wasm"))]
    wait: (Mutex<()>, Condvar),
}

/// Give a clone to the engine worker. Checking cancellation never takes a lock.
#[derive(Debug, Clone)]
pub struct Ticket {
    id: RequestId,
    signals: Arc<Signals>,
}

impl Ticket {
    pub(crate) fn new(id: RequestId) -> Self {
        Self {
            id,
            signals: Arc::default(),
        }
    }

    pub fn id(&self) -> RequestId {
        self.id
    }

    pub fn is_cancelled(&self) -> bool {
        self.signals.cancelled.load(Ordering::Acquire)
    }

    pub fn is_released(&self) -> bool {
        self.signals.released.load(Ordering::Acquire)
    }

    /// Closing the driver during an in-flight call loses the release confirmation.
    pub fn release_status(&self) -> Result<bool, SpeechError> {
        if self.signals.abandoned.load(Ordering::Acquire) {
            return Err(SpeechError::SchedulerClosed);
        }
        Ok(self.is_released())
    }

    /// For a separate control thread only. The scheduler must remain free to
    /// handle the engine's return. Browsers poll `release_status` instead.
    #[cfg(not(target_family = "wasm"))]
    pub fn wait_released(&self) -> Result<(), SpeechError> {
        let (mutex, changed) = &self.signals.wait;
        let guard = mutex.lock().unwrap_or_else(|err| err.into_inner());
        drop(
            changed
                .wait_while(guard, |_| self.release_status() == Ok(false))
                .unwrap_or_else(|err| err.into_inner()),
        );
        self.release_status().map(|_| ())
    }

    pub(crate) fn invalidate(&self) {
        self.signals.cancelled.store(true, Ordering::Release);
    }

    pub(crate) fn release(&self) {
        self.notify(&self.signals.released);
    }

    pub(crate) fn abandon(&self) {
        self.notify(&self.signals.abandoned);
    }

    fn notify(&self, signal: &AtomicBool) {
        #[cfg(not(target_family = "wasm"))]
        let _guard = self
            .signals
            .wait
            .0
            .lock()
            .unwrap_or_else(|err| err.into_inner());
        signal.store(true, Ordering::Release);
        #[cfg(not(target_family = "wasm"))]
        self.signals.wait.1.notify_all();
    }
}
