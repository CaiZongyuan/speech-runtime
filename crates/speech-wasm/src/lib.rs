//! One synchronous, host-driven SDK instance per WebAssembly instance.
#![cfg(any(target_arch = "wasm32", test))]

#[cfg(target_arch = "wasm32")]
#[allow(unsafe_code)] // Only for the three versioned export names.
mod abi;

use serde::Deserialize;
use serde_json::{Value, json};
use speech_runtime::{
    AudioFault, AudioFrame, ClockId, Event, FramePosition, HostAudioStream, Pcm, Policy, Receipt,
    RequestId, Scheduler, SegmentId, SessionId, SpeechError, SuspendReason, Transcript,
    TranscriptUpdate,
};

struct Host {
    stream: HostAudioStream,
    transcript: Transcript,
    scheduler: Scheduler,
}

#[derive(Deserialize)]
#[serde(rename_all = "snake_case", deny_unknown_fields)]
enum Call {
    Open {
        clock: String,
        session: SessionId,
        max_bytes: usize,
        running: usize,
        waiting: usize,
        pending_blocks: usize,
    },
    Accept {
        clock: String,
        first_frame: String,
        timestamp_ns: String,
        discontinuity: bool,
        sample_rate: u32,
        channels: u16,
    },
    Suspend(String),
    Fault(String),
    Reset,
    Resume(String),
    Stream,
    Apply {
        session: SessionId,
        revision: u64,
        update: Update,
    },
    SubmitTranscript,
    Schedule(Command),
}

#[derive(Deserialize)]
#[serde(rename_all = "snake_case", deny_unknown_fields)]
enum Update {
    Partial(String),
    Commit { append: String, provisional: String },
    Replace(String),
}

// Match the public speech.scheduler.v1 trace input and reuse the SDK's event/error wire types.
#[derive(Deserialize)]
#[serde(tag = "op", rename_all = "snake_case", deny_unknown_fields)]
enum Command {
    Submit {
        session: SessionId,
        policy: Policy,
    },
    Token {
        request: RequestId,
    },
    Pcm {
        request: RequestId,
        segment: SegmentId,
        frames: u32,
    },
    Render {
        receipt: Receipt,
    },
    Cancel {
        request: RequestId,
    },
    Cutoff {
        request: RequestId,
        success: bool,
    },
    Release {
        request: RequestId,
    },
    End,
}

impl Command {
    fn apply(self, model: &mut Scheduler) -> Result<Vec<Event>, SpeechError> {
        match self {
            Self::Submit { session, policy } => Ok(model.submit(session, policy)?.events),
            Self::Token { request } => Ok(vec![model.accept_token(request)?]),
            Self::Pcm {
                request,
                segment,
                frames,
            } => Ok(vec![Event::PcmQueued(
                model.queue_pcm(request, segment, frames)?,
            )]),
            Self::Render { receipt } => Ok(vec![model.report_render(receipt)?]),
            Self::Cancel { request } => Ok(model.cancel(request)),
            Self::Cutoff { request, success } => Ok(model
                .confirm_cutoff(request, success)?
                .into_iter()
                .collect()),
            Self::Release { request } => model.release(request),
            Self::End if model.is_idle() => Ok(Vec::new()),
            Self::End => Err(SpeechError::InvalidState),
        }
    }
}

fn position(value: &str) -> Result<u64, String> {
    value.parse().map_err(|_| "InvalidPosition".into())
}

fn error_code(error: impl std::fmt::Debug) -> String {
    format!("{error:?}")
}

fn dispatch(slot: &mut Option<Host>, request: &[u8], pcm: Pcm<'_>) -> Result<Value, String> {
    let call = serde_json::from_slice(request).map_err(|_| "InvalidArgument")?;
    let Some(host) = slot else {
        let Call::Open {
            clock,
            session,
            max_bytes,
            running,
            waiting,
            pending_blocks,
        } = call
        else {
            return Err("Closed".into());
        };
        *slot = Some(Host {
            stream: HostAudioStream::new(ClockId(position(&clock)?)),
            transcript: Transcript::new(session, max_bytes),
            scheduler: Scheduler::new(running, waiting, pending_blocks).map_err(error_code)?,
        });
        return Ok(Value::Null);
    };

    let stream = &mut host.stream;
    match call {
        Call::Open { .. } => return Err("AlreadyOpen".into()),
        Call::Accept {
            clock,
            first_frame,
            timestamp_ns,
            discontinuity,
            sample_rate,
            channels,
        } => {
            let start = FramePosition {
                clock: ClockId(position(&clock)?),
                first_frame: position(&first_frame)?,
                timestamp_ns: position(&timestamp_ns)?,
                discontinuity,
            };
            let frame = AudioFrame::new(pcm, sample_rate, channels, start).map_err(error_code)?;
            return stream.accept(frame).map(Value::from).map_err(error_code);
        }
        Call::Suspend(reason) => stream.suspend(match reason.as_str() {
            "route_changed" => SuspendReason::RouteChanged,
            "interruption" => SuspendReason::Interruption,
            "background" => SuspendReason::Background,
            _ => return Err("InvalidArgument".into()),
        }),
        Call::Fault(reason) => stream.fault(match reason.as_str() {
            "permission_denied" => AudioFault::PermissionDenied,
            "device_lost" => AudioFault::DeviceLost,
            "device_failure" => AudioFault::DeviceFailure,
            _ => return Err("InvalidArgument".into()),
        }),
        Call::Reset => stream.reset(),
        Call::Resume(clock) => stream
            .resume(ClockId(position(&clock)?))
            .map_err(error_code)?,
        Call::Stream => (),
        Call::Apply {
            session,
            revision,
            update,
        } => {
            let change = match &update {
                Update::Partial(text) => TranscriptUpdate::Partial(text),
                Update::Commit {
                    append,
                    provisional,
                } => TranscriptUpdate::Commit {
                    append,
                    provisional,
                },
                Update::Replace(text) => TranscriptUpdate::Replace(text),
            };
            let transcript = &mut host.transcript;
            transcript
                .apply(session, revision, change)
                .map_err(error_code)?;
            return Ok(json!({
                "revision": transcript.revision(),
                "stable": transcript.stable(),
                "provisional": transcript.provisional(),
            }));
        }
        Call::SubmitTranscript => {
            let snapshot = host.transcript.draft().submit();
            return Ok(json!({
                "session": snapshot.session(),
                "sourceRevision": snapshot.source_revision(),
                "text": snapshot.text(),
            }));
        }
        Call::Schedule(input) => {
            let result = input.apply(&mut host.scheduler);
            return Ok(json!({
                "result": result,
                "waiting": host.scheduler.waiting(),
                "idle": host.scheduler.is_idle(),
            }));
        }
    }
    Ok(json!({
        "state": format!("{:?}", stream.state()),
        "clock": stream.clock().0.to_string(),
        "nextFrame": stream.next_frame().map(|offset| offset.to_string()),
    }))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn trace_inputs_match_the_cli_in_order() {
        let mut host = None;
        let empty = Pcm::F32(&[]);
        let open = br#"{"open":{"clock":"1","session":1,"max_bytes":64,"running":1,"waiting":1,"pending_blocks":2}}"#;
        dispatch(&mut host, open, empty).unwrap();
        let trace = include_str!("../../../benchmarks/fixtures/cancellation-v1.jsonl");
        for line in trace.lines() {
            let record: Value = serde_json::from_str(line).unwrap();
            let request = json!({"schedule": record["input"]}).to_string();
            let actual = dispatch(&mut host, request.as_bytes(), empty).unwrap();
            assert_eq!(actual["result"], record["result"]);
            assert_eq!(actual["waiting"], record["waiting"]);
        }
    }
}
