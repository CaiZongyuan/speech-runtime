use super::{Config, Control, Job, LiveEvent, Result};
use crate::{
    SpeechError, Ticket,
    audio::{AudioError, PcmPlayer, RenderReference},
    reply::{ReplyConfig, synthesize_segment},
    responder::{Responder, ResponseError},
    tts::{Segmenter, TtsEngine, TtsError, TtsEvent, TtsRequest},
};
use std::{
    sync::{
        Mutex,
        mpsc::{Receiver, RecvTimeoutError, SyncSender, sync_channel},
    },
    thread,
    time::{Duration, Instant},
};

pub(super) fn worker(
    config: &Config<'_>,
    mut engine: impl TtsEngine,
    mut responder: Box<dyn Responder + Send>,
    jobs: Receiver<Job>,
    references: SyncSender<RenderReference>,
    control: &Mutex<Control<'_>>,
) -> Result<()> {
    while let Ok(job) = jobs.recv() {
        let id = job.ticket.id();
        if job.ticket.is_cancelled() {
            control.lock().unwrap().release(id)?;
            continue;
        }
        let (mut player, reference) = match PcmPlayer::open_with_reference(config.output_device) {
            Ok(pair) => pair,
            Err(error) => {
                let mut state = control.lock().unwrap();
                state.stop()?;
                state.release(id)?;
                return Err(error.into());
            }
        };
        control
            .lock()
            .unwrap()
            .attach(&job.ticket, player.cancellation());
        let result = if references.try_send(reference).is_err() {
            if job.ticket.is_cancelled() {
                Ok(())
            } else {
                Err("render reference queue unavailable".into())
            }
        } else {
            stream(&job, &mut *responder, control, |deltas| {
                synthesize(&config.reply, &mut engine, &job.ticket, deltas, |event| {
                    let reserved = match &event {
                        TtsEvent::Pcm(chunk) => {
                            let frames = chunk
                                .samples
                                .len()
                                .try_into()
                                .map_err(|_| SpeechError::InvalidRange)?;
                            control.lock().unwrap().reserve(id, chunk.segment, frames)
                        }
                        TtsEvent::Word(word) => control.lock().unwrap().generated(word),
                    };
                    if reserved == Err(SpeechError::Stale) && job.ticket.is_cancelled() {
                        return Ok(());
                    }
                    reserved?;
                    let TtsEvent::Pcm(chunk) = event else {
                        return Ok(());
                    };
                    match player.push(&chunk.samples) {
                        Err(AudioError::Cancelled) if job.ticket.is_cancelled() => Ok(()),
                        result => Ok(result?),
                    }
                })
            })
        };
        if result.is_err() {
            control.lock().unwrap().stop()?;
        }
        // All callbacks and the responder have returned. Finish can still be
        // waiting for playout, or a cutoff may already have been observed.
        let released = control.lock().unwrap().release(id);
        let report = player.finish();
        let mut state = control.lock().unwrap();
        let closed = state.close_output(report.is_ok());
        if closed.is_err() || report.is_err() {
            // Release may have started a queued successor while the old
            // player was draining. Its engine never ran on this worker.
            if let Ok(skipped) = jobs.try_recv() {
                state.release(skipped.ticket.id())?;
            }
        }
        if let Ok(report) = &report {
            state.log(LiveEvent::Playback {
                request: id,
                report,
            });
        }
        result?;
        released?;
        report?;
        closed?;
    }
    Ok(())
}

// The network reader can block on a bounded send. Dropping the receiver
// wakes it even when synthesis stops inside a backpressured callback.
pub(super) fn stream(
    job: &Job,
    responder: &mut (dyn Responder + Send),
    control: &Mutex<Control<'_>>,
    consume: impl FnOnce(&Receiver<String>) -> Result<()>,
) -> Result<()> {
    let (send, receive) = sync_channel(16);
    let ticket = &job.ticket;
    thread::scope(|scope| {
        let reader = scope.spawn(move || {
            let result = responder.stream(ticket, &job.text, &mut |delta| {
                if ticket.is_cancelled()
                    || control.lock().unwrap().token(ticket.id(), delta).is_err()
                {
                    return Err(ResponseError::Cancelled);
                }
                send.send(delta.to_owned())
                    .map_err(|_| ResponseError::Cancelled)
            });
            if ticket.is_cancelled() {
                return Ok(());
            }
            if result.is_err() {
                let _ = control.lock().unwrap().stop();
            }
            result
        });
        let result = consume(&receive);
        if result.is_err() {
            control.lock().unwrap().stop()?;
        }
        drop(receive);
        reader.join().map_err(|_| "responder worker panicked")??;
        result
    })
}

pub(super) fn synthesize(
    voice: &ReplyConfig<'_>,
    engine: &mut impl TtsEngine,
    ticket: &Ticket,
    deltas: &Receiver<String>,
    mut push: impl FnMut(TtsEvent) -> Result<()>,
) -> Result<()> {
    let mut segmenter = Segmenter::default();
    let start = Instant::now();
    let mut produced = false;
    while !ticket.is_cancelled() {
        let delta = match deltas.recv_timeout(Duration::from_millis(10)) {
            Ok(text) => Some(text),
            Err(RecvTimeoutError::Timeout) => Some(String::new()),
            Err(RecvTimeoutError::Disconnected) => None,
        };
        let segments = match &delta {
            Some(text) => segmenter.push(text, start.elapsed().as_millis() as u64)?,
            None => segmenter.finish().into_iter().collect(),
        };
        for segment in segments {
            if ticket.is_cancelled() {
                return Ok(());
            }
            let spoken = voice
                .dictionary
                .spoken_input(&segment.text, voice.project)
                .map_err(|_| "live pronunciation expansion failed")?;
            let request = TtsRequest {
                request: ticket.id(),
                segment: segment.id,
                text: &spoken,
                language: voice.language,
                seed: voice.seed,
            };
            let mut failure = None;
            let result = synthesize_segment(ticket, engine, request, |event| {
                if let Err(error) = push(event) {
                    failure = Some(error);
                    return Err(TtsError::Sink);
                }
                Ok(())
            });
            if let Some(error) = failure {
                return Err(error);
            }
            if result == Err(TtsError::Cancelled) && ticket.is_cancelled() {
                return Ok(());
            }
            produced |= result? > 0;
        }
        if delta.is_none() {
            if !produced && !ticket.is_cancelled() {
                return Err("live reply produced no PCM".into());
            }
            break;
        }
    }
    Ok(())
}
