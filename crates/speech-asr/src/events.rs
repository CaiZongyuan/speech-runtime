//! Bounded, executor-independent delivery. The decoder stays on its owner thread.
use crate::{AsrError, AsrEvent, AsrEventKind, AsrSession};
use async_channel::{Receiver, Sender, TryRecvError, TrySendError};
use speech_core::AudioFrame;
use std::{task::Poll, vec::IntoIter};

type Batch = Result<Vec<AsrEvent>, AsrError>;

#[derive(Debug, thiserror::Error)]
pub enum DeliveryError {
    #[error("event queue full, drain the next batch before retrying the same audio")]
    Backpressure,
    #[error("event consumer or session closed")]
    Closed,
    #[error("recognition worker ended before a terminal event")]
    Abandoned,
    #[error(transparent)]
    Recognition(#[from] AsrError),
}

/// A single producer for one recognition session. Run on the inference worker.
pub struct AsrDriver {
    session: AsrSession,
    out: Sender<Batch>,
}

/// Move this reader to the host executor. It can interleave sync and async reads.
pub struct AsrEvents {
    input: Receiver<Batch>,
    batch: IntoIter<AsrEvent>,
    terminal: bool,
}

impl AsrSession {
    /// Split a new or active session. One queued batch plus a reserved terminal
    /// batch keeps finish/cancel possible under backpressure.
    pub fn into_event_stream(self) -> Result<(AsrDriver, AsrEvents), DeliveryError> {
        if self.is_terminal() {
            return Err(DeliveryError::Closed);
        }
        let (out, input) = async_channel::bounded(2);
        Ok((
            AsrDriver { session: self, out },
            AsrEvents {
                input,
                batch: Vec::new().into_iter(),
                terminal: false,
            },
        ))
    }
}

impl AsrDriver {
    /// A full queue rejects input before any decoder state changes. The sole
    /// producer owns &mut self, so another sender cannot steal this reservation.
    fn drive(
        &mut self,
        terminal: bool,
        operation: impl FnOnce(&mut AsrSession) -> Batch,
    ) -> Result<(), DeliveryError> {
        if self.out.is_closed() {
            self.session.cancel()?;
            return Err(DeliveryError::Closed);
        }
        if !terminal && !self.out.is_empty() {
            return Err(DeliveryError::Backpressure);
        }
        let (batch, status) = match operation(&mut self.session) {
            Ok(events) if events.is_empty() => return Ok(()),
            // A rejected input can be corrected on the worker. Only terminal
            // failures belong in the ordered stream seen by the reader.
            Err(error) if !self.session.is_terminal() => return Err(error.into()),
            Err(error) => (Err(error.clone()), Err(DeliveryError::Recognition(error))),
            Ok(events) => (Ok(events), Ok(())),
        };
        match self.out.try_send(batch) {
            Ok(()) => {}
            Err(TrySendError::Closed(_)) => {
                self.session.cancel()?;
                return status.and(Err(DeliveryError::Closed));
            }
            Err(TrySendError::Full(_)) => {
                unreachable!("the sole producer reserved the slot before inference")
            }
        }
        if self.session.is_terminal() {
            self.out.close();
        }
        status
    }

    pub fn push(&mut self, samples: &[f32]) -> Result<(), DeliveryError> {
        self.drive(false, |s| s.push(samples))
    }
    pub fn push_audio(&mut self, frame: AudioFrame<'_>) -> Result<(), DeliveryError> {
        self.drive(false, |s| s.push_audio(frame))
    }
    pub fn pause(&mut self) -> Result<(), DeliveryError> {
        Ok(self.session.pause()?)
    }
    pub fn resume(&mut self) -> Result<(), DeliveryError> {
        Ok(self.session.resume()?)
    }
    pub fn finish(&mut self) -> Result<(), DeliveryError> {
        if self.session.is_terminal() {
            return self.session.finish().map(|_| ()).map_err(Into::into);
        }
        self.drive(true, AsrSession::finish)
    }
    pub fn cancel(&mut self) -> Result<(), DeliveryError> {
        if self.session.is_terminal() {
            return Ok(());
        }
        self.drive(true, AsrSession::cancel)
    }
}

impl AsrEvents {
    fn start_batch(&mut self, batch: Batch) -> Result<Option<AsrEvent>, DeliveryError> {
        self.terminal = batch.is_err();
        self.batch = batch?.into_iter();
        Ok(self.take())
    }

    fn take(&mut self) -> Option<AsrEvent> {
        let event = self.batch.next()?;
        self.terminal = matches!(event.kind, AsrEventKind::Final | AsrEventKind::Cancelled);
        Some(event)
    }

    /// Pending means the stream is open. Ready(Ok(None)) follows the terminal event.
    pub fn try_next_event(&mut self) -> Poll<Result<Option<AsrEvent>, DeliveryError>> {
        if self.terminal {
            return Poll::Ready(Ok(None));
        }
        if let Some(event) = self.take() {
            return Poll::Ready(Ok(Some(event)));
        }
        match self.input.try_recv() {
            Ok(batch) => Poll::Ready(self.start_batch(batch)),
            Err(TryRecvError::Empty) => Poll::Pending,
            Err(TryRecvError::Closed) => Poll::Ready(Err(DeliveryError::Abandoned)),
        }
    }

    pub async fn next_event(&mut self) -> Result<Option<AsrEvent>, DeliveryError> {
        if let Poll::Ready(result) = self.try_next_event() {
            return result;
        }
        let batch = self
            .input
            .recv()
            .await
            .map_err(|_| DeliveryError::Abandoned)?;
        self.start_batch(batch)
    }
}
