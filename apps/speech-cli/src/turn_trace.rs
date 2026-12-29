//! Replay the exact evidence available to the turn policy. No text or PCM is persisted.
use crate::Result;
use serde::{Deserialize, Serialize};
use speech_runtime::turn::{Action, InteractionPolicy, Observation, POLICY_VERSION};
use std::{
    fs::File,
    io::{BufRead, BufReader, BufWriter, Read, Write},
    path::Path,
};

#[derive(Serialize, Deserialize)]
#[serde(tag = "type", rename_all = "snake_case", deny_unknown_fields)]
enum Row {
    Header {
        schema: u32,
        policy: String,
        synthetic: bool,
    },
    Step {
        observation: Observation,
        action: Action,
    },
    End {
        steps: u64,
    },
}

pub struct Recorder {
    out: BufWriter<File>,
    steps: u64,
}
impl Recorder {
    pub fn new(path: &Path, synthetic: bool) -> Result<Self> {
        let mut writer = Self {
            out: BufWriter::new(File::create_new(path)?),
            steps: 0,
        };
        writer.row(Row::Header {
            schema: 1,
            policy: POLICY_VERSION.into(),
            synthetic,
        })?;
        Ok(writer)
    }
    fn row(&mut self, row: Row) -> Result<()> {
        serde_json::to_writer(&mut self.out, &row)?;
        self.out.write_all(b"\n")?;
        Ok(())
    }
    pub fn append(&mut self, observation: Observation, action: Action) -> Result<()> {
        self.row(Row::Step {
            observation,
            action,
        })?;
        self.steps += 1;
        Ok(())
    }
    pub fn finish(mut self) -> Result<()> {
        self.row(Row::End { steps: self.steps })?;
        self.out.flush()?;
        Ok(())
    }
}

#[derive(Serialize)]
pub struct Report {
    policy: &'static str,
    synthetic: bool,
    steps: u64,
    decisions: u64,
}

fn next(reader: &mut impl BufRead) -> Result<Option<Row>> {
    let mut line = Vec::new();
    let size = reader.by_ref().take(4097).read_until(b'\n', &mut line)?;
    if size > 4096 {
        return Err("oversized policy trace row".into());
    }
    if size == 0 {
        return Ok(None);
    }
    Ok(Some(serde_json::from_slice(&line)?))
}

pub fn replay(path: &Path, version: &str) -> Result<Report> {
    let mut reader = BufReader::new(File::open(path)?);
    let Some(Row::Header {
        schema: 1,
        policy,
        synthetic,
    }) = next(&mut reader)?
    else {
        return Err("missing turn trace v1 header".into());
    };
    if policy != version || version != POLICY_VERSION {
        return Err("unexpected policy version".into());
    }
    let mut session = InteractionPolicy::default();
    let mut result = Report {
        policy: POLICY_VERSION,
        synthetic,
        steps: 0,
        decisions: 0,
    };
    loop {
        match next(&mut reader)? {
            Some(Row::Step {
                observation,
                action,
            }) => {
                if observation.at_ms != result.steps * speech_runtime::turn::BLOCK_MS {
                    return Err("missing or unordered policy observation".into());
                }
                let observed = session
                    .observe(observation)
                    .map_err(|e| format!("policy error: {e:?}"))?;
                if observed != action {
                    return Err(format!("policy diverged at {} ms", observation.at_ms).into());
                }
                result.steps += 1;
                result.decisions += u64::from(action != Action::Wait);
            }
            Some(Row::End { steps })
                if steps > 0 && steps == result.steps && next(&mut reader)?.is_none() =>
            {
                return Ok(result);
            }
            _ => return Err("incomplete or invalid turn trace".into()),
        }
    }
}
