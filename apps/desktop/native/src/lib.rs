//! The shell owns one speech host. Each replay owns its own SDK instance.
#[cfg(feature = "speech")]
mod live;
#[cfg(feature = "speech")]
pub use live::Host;

use serde::{Deserialize, Serialize};
use serde_json::json;
use speech_runtime::{
    AudioFrame, ClockId, Event, FramePosition, HostAudioStream, Pcm, Policy, Receipt, RequestId,
    Scheduler, SegmentId, SessionId, SpeechError,
};

const SAMPLE: &str = include_str!("../../../../benchmarks/fixtures/cancellation-v1.jsonl");
const MAX_BYTES: usize = 2 * 1024 * 1024;

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
struct Request {
    version: u8,
    id: u32,
    command: Command,
}

#[derive(Deserialize)]
#[serde(rename_all = "snake_case", tag = "op", deny_unknown_fields)]
enum Command {
    Sample {},
    Verify {
        trace: String,
    },
    #[cfg(feature = "speech")]
    Native {
        action: live::Action,
    },
}

#[derive(Deserialize, Serialize)]
#[serde(rename_all = "snake_case", tag = "op", deny_unknown_fields)]
enum Input {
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
    End {},
}

impl Input {
    fn apply(&self, sdk: &mut Scheduler) -> Result<Vec<Event>, SpeechError> {
        match *self {
            Self::Submit { session, policy } => Ok(sdk.submit(session, policy)?.events),
            Self::Token { request } => Ok(vec![sdk.accept_token(request)?]),
            Self::Pcm {
                request,
                segment,
                frames,
            } => Ok(vec![Event::PcmQueued(
                sdk.queue_pcm(request, segment, frames)?,
            )]),
            Self::Render { receipt } => Ok(vec![sdk.report_render(receipt)?]),
            Self::Cancel { request } => Ok(sdk.cancel(request)),
            Self::Cutoff { request, success } => {
                Ok(sdk.confirm_cutoff(request, success)?.into_iter().collect())
            }
            Self::Release { request } => sdk.release(request),
            Self::End {} => Ok(Vec::new()),
        }
    }
}

#[derive(Deserialize, Serialize)]
#[serde(deny_unknown_fields)]
struct Record {
    schema: String,
    sequence: usize,
    source_ns: u64,
    available_ns: u64,
    input: Input,
    result: Result<Vec<Event>, SpeechError>,
    waiting: usize,
}

fn replay(trace: &str) -> Result<Vec<Record>, usize> {
    let mut sdk = Scheduler::new(1, 1, 2).map_err(|_| 0usize)?;
    let mut rows = Vec::new();
    let mut clock = 0;
    let mut ended = false;
    for line in trace.split_inclusive('\n') {
        let sequence = rows.len() + 1;
        if ended || sequence > 4096 || line.len() > 65536 {
            return Err(sequence);
        }
        let mut record: Record = serde_json::from_str(line).map_err(|_| sequence)?;
        if record.schema != "speech.scheduler.v1"
            || record.sequence != sequence
            || record.source_ns > record.available_ns
            || record.available_ns < clock
        {
            return Err(sequence);
        }
        clock = record.available_ns;
        ended = matches!(record.input, Input::End {});
        let observed = record.input.apply(&mut sdk);
        if observed != record.result || sdk.waiting() != record.waiting || (ended && !sdk.is_idle())
        {
            return Err(sequence);
        }
        record.result = observed;
        rows.push(record);
    }
    if !ended {
        return Err(rows.len() + 1);
    }
    Ok(rows)
}

// Exercise borrowed PCM only for the built-in synthetic sink. Imported metadata
// cannot tell us the amplitude of any audio that was actually rendered.
fn sample_levels(rows: &[Record]) -> Result<Vec<(usize, Vec<f32>)>, usize> {
    let clock = ClockId(1);
    let mut sink = HostAudioStream::new(clock);
    let mut levels = Vec::new();
    for row in rows {
        let Ok(events) = &row.result else { continue };
        for event in events {
            let Event::Rendered(receipt) = event else {
                continue;
            };
            let position = FramePosition {
                clock,
                first_frame: sink.next_frame().unwrap_or(0),
                timestamp_ns: row.available_ns,
                discontinuity: false,
            };
            let mut tone = [0.0; 240];
            if receipt.frames as usize != tone.len() {
                return Err(row.sequence);
            }
            for (frame, value) in tone.iter_mut().enumerate() {
                let phase = frame as f32 * std::f32::consts::PI / 240.0;
                *value = (phase * 20.0).sin() * phase.sin();
            }
            let block =
                AudioFrame::new(Pcm::F32(&tone), 24_000, 1, position).map_err(|_| row.sequence)?;
            sink.accept(block).map_err(|_| row.sequence)?;
            let peaks = tone
                .as_chunks::<10>()
                .0
                .iter()
                .map(|window| window.iter().map(|v| v.abs()).fold(0.0, f32::max))
                .collect();
            levels.push((row.sequence, peaks));
        }
    }
    Ok(levels)
}

fn invalid() -> String {
    json!({"version": 1, "id": 0, "error": "invalid_request"}).to_string()
}

fn parse(message: &str) -> Option<Request> {
    if message.len() > MAX_BYTES * 2 {
        return None;
    }
    let request: Request = serde_json::from_str(message).ok()?;
    (request.version == 1).then_some(request)
}

pub fn reply(message: &str) -> String {
    parse(message).map_or_else(invalid, replay_reply)
}

fn replay_reply(Request { id, command, .. }: Request) -> String {
    let (source, sample) = match &command {
        Command::Sample {} => (SAMPLE, true),
        Command::Verify { trace } if trace.len() <= MAX_BYTES => (trace.as_str(), false),
        _ => return invalid(),
    };
    let result = replay(source).and_then(|events| {
        let levels = if sample {
            sample_levels(&events)?
        } else {
            Vec::new()
        };
        Ok(json!({"version": 1, "id": id, "events": events, "levels": levels}))
    });
    result
        .unwrap_or_else(|line| json!({"version": 1, "id": id, "error": "replay", "line": line}))
        .to_string()
}

#[cfg(test)]
mod tests {
    use super::*;
    use serde_json::Value;

    fn request(command: Value) -> Value {
        let message = json!({"version": 1, "id": 42, "command": command});
        serde_json::from_str(&reply(&message.to_string())).unwrap()
    }

    #[test]
    fn sample_runs_the_shared_case_and_only_meters_accepted_output() {
        let sample = request(json!({"op": "sample"}));
        let recorded = request(json!({"op": "verify", "trace": SAMPLE}));
        assert_eq!(sample["events"], recorded["events"]);
        assert_eq!(sample["id"], 42);
        assert_eq!(sample["events"].as_array().unwrap().len(), 16);
        assert_eq!(sample["events"][6]["result"]["Ok"][0]["kind"], "cancelled");
        assert_eq!(sample["events"][8]["result"]["Err"], "stale");
        assert_eq!(sample["events"][9]["result"]["Err"], "stale");
        assert_eq!(sample["levels"].as_array().unwrap().len(), 2);
        assert_eq!(sample["levels"][0][0], 4);
        assert_eq!(sample["levels"][1][0], 13);
        assert_eq!(recorded["levels"], json!([]));
    }

    #[test]
    fn reject_divergence_truncation_and_bad_requests_without_echoing_input() {
        let altered = SAMPLE.replacen("started", "queued", 1);
        let failure = request(json!({"op": "verify", "trace": altered}));
        assert_eq!(failure["line"], 1);
        assert!(replay(SAMPLE.lines().next().unwrap()).is_err());
        assert!(replay(&format!("{}\n{}", SAMPLE.trim_end(), SAMPLE)).is_err());
        for input in [
            json!({"op": "sample", "unknown": "private"}),
            json!({"op": "private"}),
        ] {
            let response = request(input);
            assert_eq!(response["error"], "invalid_request");
            assert!(!response.to_string().contains("private"));
        }
        assert!(
            reply(r#"{"version":2,"id":1,"command":{"op":"sample"}}"#).contains("invalid_request")
        );
    }
}
