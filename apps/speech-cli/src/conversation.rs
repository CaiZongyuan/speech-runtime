use super::{Result, print_json};
use serde_json::json;
use speech_runtime::{
    SegmentId, SessionId, SpeechError,
    duplex::DuplexSession,
    responder::{MockResponder, Responder},
    turn::{Action, Evidence, POLICY_VERSION, Thresholds},
};

/// Synthetic 10 ms observations and fake sink. The policy and scheduler are the SDK's.
pub fn simulate(path: Option<&std::path::Path>) -> Result<()> {
    let mut recorder = path
        .map(|p| crate::turn_trace::Recorder::new(p, true))
        .transpose()?;
    let mut session = DuplexSession::new(SessionId(1), Thresholds::default(), 2)?;
    let mut responder = MockResponder("Local reply.".to_owned());
    let mut pending = None;
    let mut actions = 0;
    for tick in 0..121 {
        let at_ms = tick * 10;
        let voiced = matches!(tick, 0..=14 | 38..=42 | 67..=89);
        let evidence = match tick {
            12 | 74 => Evidence::Words,
            42 => Evidence::Backchannel,
            _ => Evidence::None,
        };
        let step = session.observe(at_ms, voiced, evidence, matches!(tick, 14 | 89))?;
        if let Some(recorder) = &mut recorder {
            recorder.append(step.observation, step.action)?;
        }
        if step.action == Action::Wait {
            continue;
        }
        actions += 1;
        let mut events = step.events;
        match step.action {
            Action::Respond { turn, .. } => {
                let ticket = session.active().ok_or("missing reply")?.clone();
                let id = ticket.id();
                let mut response = String::new();
                responder.stream(&ticket, "fixture", &mut |delta| {
                    response.push_str(delta);
                    Ok(())
                })?;
                if response.is_empty() {
                    return Err("missing response".into());
                }
                events.push(session.accept_token(id)?);
                let block = session.queue_pcm(id, SegmentId(1), 240)?;
                if turn.0 == 1 {
                    pending = Some(block);
                } else {
                    events.push(session.report_render(block)?);
                    events.extend(session.release(id)?);
                }
            }
            Action::Interrupt => {
                let receipt = pending.take().ok_or("no active audio to interrupt")?;
                let id = receipt.request;
                events.extend(session.confirm_cutoff(id, true)?);
                if session.accept_token(id) != Err(SpeechError::Stale)
                    || session.report_render(receipt) != Err(SpeechError::Stale)
                {
                    return Err("accepted invalidated output".into());
                }
                events.extend(session.release(id)?);
            }
            _ => (),
        }
        print_json(
            &json!({"synthetic":true,"policy":POLICY_VERSION,"at_ms":at_ms,"action":step.action,"request":step.request,"events":events}),
        )?;
    }
    if !session.is_idle() || actions != 6 {
        return Err("unexpected duplex state".into());
    }
    if let Some(recorder) = recorder {
        recorder.finish()?;
    }
    Ok(())
}
