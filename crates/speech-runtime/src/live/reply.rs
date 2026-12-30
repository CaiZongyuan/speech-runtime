use super::{Config, Control, Job, LiveEvent, Result, Stage};
use crate::{
    SpeechError,
    audio::{AudioError, PcmPlayer, RenderReference},
    reply::{ReplyConfig, synthesize_segment},
    responder::{Exchange, Responder, ResponseError, ResponseProgress},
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
        control.lock().unwrap().log(job.milestone(Stage::Worker));
        let mut exchange = (responder.history().is_some() && job.text.len() <= Exchange::MAX_BYTES)
            .then(|| Exchange {
                user: job.text.clone(),
                assistant: String::new(),
            });
        // Open the output concurrently with the committed request. The bounded
        // delta channel holds early text until the player is ready.
        let mut output = None;
        let result = stream(&job, &mut *responder, control, |deltas| {
            let (player, reference) = PcmPlayer::open_with_reference(config.output_device)?;
            control.lock().unwrap().attach(&job, player.cancellation());
            let player = output.insert(player);
            if references.try_send(reference).is_err() {
                return if job.ticket.is_cancelled() {
                    Ok(())
                } else {
                    Err("render reference queue unavailable".into())
                };
            }
            synthesize(
                &config.reply,
                &mut engine,
                &job,
                control,
                deltas,
                &mut exchange,
                |event| {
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
                },
            )
        });
        if result.is_err() {
            control.lock().unwrap().stop()?;
        }
        // All callbacks and the responder have returned. Finish can still be
        // waiting for playout, or a cutoff may already have been observed.
        let released = control.lock().unwrap().release(id);
        let Some(player) = output else {
            released?;
            return result;
        };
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
            if result.is_ok() && !report.stats.cancelled {
                state.log(job.milestone(Stage::PlaybackEnd));
            }
            state.log(LiveEvent::Playback {
                request: id,
                report,
            });
        }
        result?;
        released?;
        let report = report?;
        closed?;
        drop(state);
        if !job.ticket.is_cancelled()
            && !report.stats.cancelled
            && report.wav_frames > 0
            && let Some(exchange) = exchange
        {
            responder.record_playout(exchange);
        }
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
            if ticket.is_cancelled() {
                return Ok(());
            }
            if let Some(exchanges) = responder.history() {
                control.lock().unwrap().log(LiveEvent::History {
                    request: ticket.id(),
                    exchanges,
                });
            }
            control.lock().unwrap().log(job.milestone(Stage::Request));
            let mut first = true;
            let mut progress = |signal| {
                if ticket.is_cancelled() {
                    return;
                }
                let event = match signal {
                    ResponseProgress::Headers => job.milestone(Stage::ResponseHeaders),
                    ResponseProgress::FirstEvent => job.milestone(Stage::FirstEvent),
                    ResponseProgress::FirstReasoning => job.milestone(Stage::FirstReasoning),
                    ResponseProgress::ReasoningTokens(count) => LiveEvent::ReasoningTokens {
                        request: ticket.id(),
                        count,
                    },
                };
                control.lock().unwrap().log(event);
            };
            let result = responder.stream_observed(
                ticket,
                &job.text,
                &mut |delta| {
                    if delta.is_empty() {
                        return Ok(());
                    }
                    {
                        let mut state = control.lock().unwrap();
                        if ticket.is_cancelled() || state.token(ticket.id(), delta).is_err() {
                            return Err(ResponseError::Cancelled);
                        }
                        if first && !delta.trim().is_empty() {
                            state.log(job.milestone(Stage::FirstText));
                            first = false;
                        }
                    }
                    send.send(delta.to_owned())
                        .map_err(|_| ResponseError::Cancelled)
                },
                &mut progress,
            );
            if ticket.is_cancelled() {
                return Ok(());
            }
            let mut state = control.lock().unwrap();
            if result.is_ok() {
                state.log(job.milestone(Stage::ResponseEnd));
            } else {
                let _ = state.stop();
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
    job: &Job,
    control: &Mutex<Control<'_>>,
    deltas: &Receiver<String>,
    exchange: &mut Option<Exchange>,
    mut push: impl FnMut(TtsEvent) -> Result<()>,
) -> Result<()> {
    let ticket = &job.ticket;
    let mut segmenter = Segmenter::live();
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
            control.lock().unwrap().log(LiveEvent::Segment {
                request: ticket.id(),
                segment: segment.id,
                reason: segment.reason,
                text: &spoken,
                elapsed: job.committed.elapsed(),
            });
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
            let frames = result?;
            if let Some(turn) = exchange {
                if frames == 0
                    || turn.assistant.len()
                        + segment.text.len()
                        + usize::from(!turn.assistant.is_empty())
                        > Exchange::MAX_BYTES
                {
                    *exchange = None;
                } else {
                    if !turn.assistant.is_empty() {
                        turn.assistant.push(' ');
                    }
                    turn.assistant.push_str(&segment.text);
                }
            }
            produced |= frames > 0;
        }
        if delta.is_none() {
            if !ticket.is_cancelled() {
                let mut state = control.lock().unwrap();
                if produced {
                    state.log(job.milestone(Stage::SynthesisEnd));
                } else {
                    state.log(LiveEvent::NoSpeech {
                        request: ticket.id(),
                    });
                }
            }
            break;
        }
    }
    Ok(())
}
