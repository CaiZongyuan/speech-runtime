use crate::{
    Result, print_json,
    recognition::Decoder,
    synthesis::{Voice, WaveOutput},
};
use clap::Args;
use serde_json::json;
use speech_runtime::{
    Policy, Scheduler, SessionId, audio,
    reply::{ReplyConfig, ReplyEvent, stream_reply},
    responder::{MockResponder, Responder},
    tts::{TtsError, TtsEvent},
};
use std::path::PathBuf;
use std::time::Instant;

#[derive(Args)]
pub struct Cascade {
    #[arg(long)]
    file: PathBuf,
    #[arg(long)]
    output: PathBuf,
    #[command(flatten)]
    decoder: Decoder,
    #[command(flatten)]
    voice: Voice,
    /// Offline deterministic reply. Only the finalized recognition can start a reply.
    #[arg(long, default_value = "收到。我们继续。")]
    reply: String,
    /// Opt in to sending finalized text to this OpenAI-compatible chat URL.
    #[cfg(feature = "http-responder")]
    #[arg(long, requires = "model", conflicts_with = "reply")]
    endpoint: Option<String>,
    #[cfg(feature = "http-responder")]
    #[arg(long, requires = "endpoint")]
    model: Option<String>,
}

impl Cascade {
    fn responder(&self) -> Result<Box<dyn Responder>> {
        #[cfg(feature = "http-responder")]
        if let (Some(url), Some(model)) = (&self.endpoint, &self.model) {
            return Ok(Box::new(speech_runtime::responder::HttpResponder::new(
                url,
                model,
                std::env::var("SPEECH_RESPONDER_KEY").ok(),
                std::time::Duration::from_secs(30),
            )?));
        }
        Ok(Box::new(MockResponder(self.reply.clone())))
    }
}

pub fn run(args: Cascade) -> Result<()> {
    let mut file = WaveOutput::new(&args.output)?;
    let mut responder = args.responder()?;
    let dictionary = args.decoder.terms.load()?;
    let mut recognizer = args.decoder.open(&dictionary)?;
    let started = Instant::now();
    let input_frames = audio::visit_wav_16k(&args.file, |block| {
        for event in recognizer
            .push(block)
            .map_err(|e| audio::AudioError::Visitor(e.to_string()))?
        {
            print_json(&event).map_err(|e| audio::AudioError::Visitor(e.to_string()))?;
        }
        Ok(())
    })?;
    for event in recognizer.finish()? {
        print_json(&event)?;
    }
    let text = recognizer.transcript().stable();
    if text.trim().is_empty() {
        return Err("recognition produced no stable text".into());
    }
    let project = args.decoder.terms.project.as_deref();
    let accepted = dictionary
        .clean(text, project)
        .unwrap_or_else(|_| text.to_owned());
    let asr_ms = started.elapsed().as_secs_f64() * 1000.0;
    let mut engine = args.voice.open()?;
    let mut scheduler = Scheduler::new(1, 0, 1)?;
    let ticket = scheduler.submit(SessionId(1), Policy::Queue)?.ticket;
    let request = Instant::now();
    let mut output_frames = 0u64;
    let mut first_pcm_ms = None;
    let mut sink_error = None;
    let result = stream_reply(
        &ticket,
        &accepted,
        &mut *responder,
        &mut engine,
        &ReplyConfig {
            language: &args.voice.lang,
            seed: args.voice.seed,
            dictionary: &dictionary,
            project,
        },
        || request.elapsed().as_millis() as u64,
        |event| {
            let result = match event {
                ReplyEvent::TextDelta(delta) => {
                    print_json(&json!({"type":"text_delta","text":delta}))
                }
                ReplyEvent::Segment(part) => {
                    print_json(&json!({"type":"segment","id":part.id,"text":part.text}))
                }
                ReplyEvent::Generated(TtsEvent::Word(word)) => print_json(
                    &json!({"type":"generated_word","segment":word.segment,"index":word.index,"start_s":word.start_s,"end_s":word.end_s,"text":word.text}),
                ),
                ReplyEvent::Generated(TtsEvent::Pcm(chunk)) => {
                    first_pcm_ms.get_or_insert_with(|| request.elapsed().as_secs_f64() * 1000.0);
                    output_frames += chunk.samples.len() as u64;
                    file.write(&chunk.samples)
                }
            };
            result.map_err(|error| {
                sink_error = Some(error);
                TtsError::Sink
            })
        },
    );
    scheduler.release(ticket.id())?;
    if let Some(error) = sink_error {
        return Err(error);
    }
    result?;
    file.commit()?;
    print_json(
        &json!({"type":"cascade_complete","asr_ms":asr_ms,"input_frames_16k":input_frames,"reply_first_pcm_ms":first_pcm_ms,"output_frames_24k":output_frames,"rendered_frames":null}),
    )
}
