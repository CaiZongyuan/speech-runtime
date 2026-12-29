//! One committed turn. Run on a synthesis worker, with the caller handling final playback.
use crate::{
    Ticket,
    dictation::Dictionary,
    responder::{Responder, ResponseError},
    tts::{Segment, Segmenter, TtsEngine, TtsError, TtsEvent, TtsRequest},
};

pub struct ReplyConfig<'a> {
    pub language: &'a str,
    pub seed: u64,
    pub dictionary: &'a Dictionary,
    pub project: Option<&'a str>,
}

pub enum ReplyEvent<'a> {
    TextDelta(&'a str),
    Segment(&'a Segment),
    Generated(TtsEvent),
}

#[derive(Debug)]
pub enum ReplyError {
    Response(ResponseError),
    Synthesis(TtsError),
    Dictionary(crate::dictation::Error),
    Empty,
}

impl std::fmt::Display for ReplyError {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        match self {
            Self::Response(error) => error.fmt(f),
            Self::Synthesis(error) => error.fmt(f),
            Self::Dictionary(error) => error.fmt(f),
            Self::Empty => f.write_str("responder emitted no speech"),
        }
    }
}
impl std::error::Error for ReplyError {}

/// Forward one segment's ordered events, checking the ticket at every callback.
/// The returned source frame count describes generated PCM, independent of playback.
pub fn synthesize_segment(
    ticket: &Ticket,
    engine: &mut dyn TtsEngine,
    request: TtsRequest<'_>,
    mut emit: impl FnMut(TtsEvent) -> Result<(), TtsError>,
) -> Result<u64, TtsError> {
    if request.request != ticket.id() {
        return Err(TtsError::InvalidInput("mismatched generation"));
    }
    let stopped = || ticket.is_cancelled() || ticket.is_released();
    if stopped() {
        return Err(TtsError::Cancelled);
    }
    let mut next_frame = 0;
    engine.synthesize(request, &stopped, &mut |event| {
        if stopped() {
            return Err(TtsError::Cancelled);
        }
        let (generation, part) = match &event {
            TtsEvent::Pcm(chunk) => {
                if chunk.first_frame != next_frame || chunk.samples.is_empty() {
                    return Err(TtsError::InvalidOutput("discontinuous PCM"));
                }
                next_frame += chunk.samples.len() as u64;
                (chunk.request, chunk.segment)
            }
            TtsEvent::Word(word) => (word.request, word.segment),
        };
        if generation != ticket.id() || part != request.segment {
            return Err(TtsError::InvalidOutput("stale generation or segment"));
        }
        emit(event)
    })?;
    Ok(next_frame)
}

/// Pull responder deltas into the segmenter and synthesize each completed segment.
/// The sink can apply backpressure or cancel. No full reply waveform is accumulated.
pub fn stream_reply(
    ticket: &Ticket,
    committed_text: &str,
    responder: &mut dyn Responder,
    engine: &mut dyn TtsEngine,
    config: &ReplyConfig<'_>,
    mut clock_ms: impl FnMut() -> u64,
    mut emit: impl FnMut(ReplyEvent<'_>) -> Result<(), TtsError>,
) -> Result<(), ReplyError> {
    if committed_text.trim().is_empty() {
        return Err(ReplyError::Empty);
    }
    if ticket.is_cancelled() {
        return Err(ReplyError::Response(ResponseError::Cancelled));
    }
    let mut segmenter = Segmenter::default();
    let mut frames = 0u64;
    let mut speak =
        |segment: Segment, sink: &mut dyn FnMut(ReplyEvent<'_>) -> Result<(), TtsError>| {
            if ticket.is_cancelled() {
                return Err(ReplyError::Synthesis(TtsError::Cancelled));
            }
            let text = config
                .dictionary
                .spoken_input(&segment.text, config.project)
                .map_err(ReplyError::Dictionary)?;
            sink(ReplyEvent::Segment(&segment)).map_err(ReplyError::Synthesis)?;
            let request = TtsRequest {
                request: ticket.id(),
                segment: segment.id,
                text: &text,
                language: config.language,
                seed: config.seed,
            };
            frames += synthesize_segment(ticket, engine, request, |event| {
                sink(ReplyEvent::Generated(event))
            })
            .map_err(ReplyError::Synthesis)?;
            Ok(())
        };
    let mut sink_error = None;
    let response = responder.stream(ticket, committed_text, &mut |delta| {
        if ticket.is_cancelled() || sink_error.is_some() {
            return Err(ResponseError::Cancelled);
        }
        let mut handle = || -> Result<(), ReplyError> {
            emit(ReplyEvent::TextDelta(delta)).map_err(ReplyError::Synthesis)?;
            for segment in segmenter
                .push(delta, clock_ms())
                .map_err(ReplyError::Synthesis)?
            {
                speak(segment, &mut emit)?;
            }
            Ok(())
        };
        handle().map_err(|error| {
            sink_error = Some(error);
            ResponseError::Backpressure
        })
    });
    if let Some(error) = sink_error {
        return Err(error);
    }
    response.map_err(ReplyError::Response)?;
    if let Some(tail) = segmenter.finish() {
        speak(tail, &mut emit)?;
    }
    if ticket.is_cancelled() {
        return Err(ReplyError::Synthesis(TtsError::Cancelled));
    }
    if frames == 0 {
        return Err(ReplyError::Empty);
    }
    Ok(())
}
