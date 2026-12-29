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

/// Synthetic mono PCM at 24 kHz, one 10 ms block per queue operation.
pub fn conformance(output: Option<&Path>) -> Result<Summary> {
    use Command::*;
    let a = RequestId::new(1, 1);
    let b = RequestId::new(1, 2);
    let segment = SegmentId(1);
    let submit = Submit {
        session: a.session,
        policy: Policy::Queue,
    };
    let pcm = |request| Pcm {
        request,
        segment,
        frames: 240,
    };
    let render = |request| Render {
        receipt: Receipt {
            request,
            segment,
            first_frame: 0,
            frames: 240,
        },
    };
    // Source and availability differ for late engine output. Never sort by source time.
    let steps = [
        (0, 0, submit),
        (0, 1, pcm(a)),
        (1, 2, pcm(a)),
        (10, 10, render(a)),
        (11, 11, Cancel { request: a }),
        (11, 11, Cancel { request: a }),
        (
            12,
            12,
            Cutoff {
                request: a,
                success: true,
            },
        ),
        (13, 13, submit),
        (9, 14, Token { request: a }),
        (10, 14, pcm(a)),
        (15, 15, Release { request: a }),
        (16, 16, pcm(b)),
        (26, 26, render(b)),
        (26, 27, render(b)),
        (28, 28, Release { request: b }),
        (29, 29, End),
    ];
    let mut driver = Driver::new()?;
    let mut jsonl = Vec::new();
    for (source_ms, available_ms, command) in steps {
        let row = driver.step(source_ms * 1_000_000, available_ms * 1_000_000, command)?;
        serde_json::to_writer(&mut jsonl, &row)?;
        jsonl.push(b'\n');
    }
    if let Some(path) = output {
        let mut file = File::create_new(path)?;
        file.write_all(&jsonl)?;
    }
    Ok(driver.summary)
}

pub fn replay(path: &Path) -> Result<Summary> {
    let mut reader = BufReader::new(File::open(path)?);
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
    }
    if !driver.ended {
        return Err("missing end of trace".into());
    }
    Ok(driver.summary)
}
