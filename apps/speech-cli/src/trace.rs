//! Deterministic, model-free control and render replay. No PCM or transcripts are stored.
use crate::Result;
use serde::{Deserialize, Serialize};
use speech_runtime::{
    Event, Policy, Receipt, RequestId, Scheduler, SegmentId, SessionId, SpeechError,
};
use std::fs::File;
use std::io::{BufRead, BufReader, Read, Write};
use std::path::Path;

const SCHEMA: &str = "speech.scheduler.v1";
const MAX_LINE_BYTES: u64 = 64 * 1024;

#[derive(Clone, Copy, Debug, PartialEq, Serialize, Deserialize)]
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
    fn apply(self, model: &mut Scheduler) -> std::result::Result<Vec<Event>, SpeechError> {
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
            Self::End => Ok(Vec::new()),
        }
    }
}

#[derive(Debug, PartialEq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
struct Record {
    schema: String,
    sequence: u64,
    source_ns: u64,
    available_ns: u64,
    input: Command,
    result: std::result::Result<Vec<Event>, SpeechError>,
    waiting: usize,
}

#[derive(Default, Serialize)]
pub struct Summary {
    steps: u64,
    rendered_frames: u64,
    duplicate_receipts: u64,
    stale_rejections: u64,
    cancellations: u64,
    peak_waiting: usize,
}

struct Driver {
    model: Scheduler,
    clock_ns: u64,
    ended: bool,
    summary: Summary,
}

impl Driver {
    fn new() -> Result<Self> {
        // v1 fixes one execution slot, one queued request and two pending blocks per job.
        Ok(Self {
            model: Scheduler::new(1, 1, 2)?,
            clock_ns: 0,
            ended: false,
            summary: Summary::default(),
        })
    }

    fn step(&mut self, source_ns: u64, available_ns: u64, input: Command) -> Result<Record> {
        if self.ended {
            return Err("data after end of trace".into());
        }
        if source_ns > available_ns || available_ns < self.clock_ns {
            return Err("invalid observation clock".into());
        }
        self.clock_ns = available_ns;
        if input == Command::End {
            if !self.model.is_idle() {
                return Err("trace ended with outstanding requests or render receipts".into());
            }
            self.ended = true;
        }
        let result = input.apply(&mut self.model);
        let summary = &mut self.summary;
        summary.steps += 1;
        summary.peak_waiting = summary.peak_waiting.max(self.model.waiting());
        match &result {
            Err(SpeechError::Stale) => summary.stale_rejections += 1,
            Err(_) => (),
            Ok(events) => {
                for event in events {
                    match event {
                        Event::Rendered(range) => {
                            summary.rendered_frames += u64::from(range.frames)
                        }
                        Event::DuplicateReceipt(_) => summary.duplicate_receipts += 1,
                        Event::Cancelled(_) => summary.cancellations += 1,
                        _ => (),
                    }
                }
            }
        }
        Ok(Record {
            schema: SCHEMA.into(),
            sequence: summary.steps,
            source_ns,
            available_ns,
            input,
            result,
            waiting: self.model.waiting(),
        })
    }
}

/// Expected actions are an independently versioned, synthetic fixture.
/// Both the built-in case and user traces execute the public SDK on every row.
pub fn conformance(output: Option<&Path>) -> Result<Summary> {
    let expected = include_bytes!("../../../benchmarks/fixtures/cancellation-v1.jsonl");
    let mut observed = Vec::new();
    let summary = verify(&expected[..], &mut observed)?;
    if let Some(path) = output {
        let mut file = File::create_new(path)?;
        if let Err(error) = file.write_all(&observed) {
            drop(file);
            let _ = std::fs::remove_file(path);
            return Err(error.into());
        }
    }
    Ok(summary)
}

pub fn replay(path: &Path) -> Result<Summary> {
    verify(BufReader::new(File::open(path)?), std::io::sink())
}

fn verify(mut reader: impl BufRead, mut output: impl Write) -> Result<Summary> {
    let mut driver = Driver::new()?;
    let mut line = Vec::new();
    loop {
        line.clear();
        let size = reader
            .by_ref()
            .take(MAX_LINE_BYTES + 1)
            .read_until(b'\n', &mut line)?;
        if size == 0 {
            break;
        }
        if size as u64 > MAX_LINE_BYTES {
            return Err("oversized trace record".into());
        }
        let sequence = driver.summary.steps + 1;
        let recorded: Record =
            serde_json::from_slice(&line).map_err(|err| format!("record {sequence}: {err}"))?;
        if recorded.schema != SCHEMA || recorded.sequence != sequence {
            return Err(format!("invalid schema or sequence at record {sequence}").into());
        }
        let observed = driver.step(recorded.source_ns, recorded.available_ns, recorded.input)?;
        if observed != recorded {
            return Err(format!("replay diverged at record {sequence}").into());
        }
        serde_json::to_writer(&mut output, &observed)?;
        output.write_all(b"\n")?;
    }
    if !driver.ended {
        return Err("missing end of trace".into());
    }
    Ok(driver.summary)
}
