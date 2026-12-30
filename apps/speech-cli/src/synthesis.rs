use super::{Result, Terms, print_json};
use clap::{Args, ValueEnum};
use hound::{SampleFormat, WavSpec, WavWriter};
use serde_json::json;
#[cfg(feature = "mili")]
use speech_runtime::tts::{MiliTts, MiliVoice};
#[cfg(feature = "neutts")]
use speech_runtime::tts::{NeuTts, NeuTtsConfig};
use speech_runtime::tts::{SAMPLE_RATE, Segmenter, TtsEngine, TtsError, TtsEvent, TtsRequest};
use speech_runtime::{Policy, Scheduler, SessionId, reply::synthesize_segment};
use std::{
    env,
    io::BufWriter,
    path::{Path, PathBuf},
    time::Instant,
};
use tempfile::NamedTempFile;

#[derive(Clone, Copy, ValueEnum)]
enum Engine {
    #[cfg(feature = "neutts")]
    Neutts,
    #[cfg(feature = "mili")]
    Mili,
}

#[derive(Args, Clone)]
pub struct Voice {
    /// Synthesis backend. The combined build defaults to NeuTTS.
    #[arg(long = "tts-engine", visible_alias = "engine", value_enum)]
    #[cfg_attr(feature = "neutts", arg(default_value = "neutts"))]
    #[cfg_attr(not(feature = "neutts"), arg(default_value = "mili"))]
    engine: Engine,
    /// Directory with the verified Mili voice and Yomi GGUF files.
    #[cfg(feature = "mili")]
    #[arg(long)]
    mili_models: Option<PathBuf>,
    /// Verify the locked Mini 1 Q8 weights, stock Mei voice and frontend before loading.
    #[cfg(feature = "neutts")]
    #[arg(long)]
    verify_stock: bool,
    /// Mili voice ID (suqing, linxi, luchuan) or NeuTTS .mtv path (defaults to TTS_VOICE).
    #[arg(long)]
    voice: Option<PathBuf>,
    /// Output language, independent of the reference voice language.
    #[arg(long, default_value = "zh")]
    pub lang: String,
    /// NeuTTS worker threads (default 4). Mili uses one worker.
    #[cfg(feature = "neutts")]
    #[arg(long)]
    tts_threads: Option<u16>,
    #[arg(long, default_value_t = 42)]
    pub seed: u64,
}

#[cfg(feature = "neutts")]
fn required(name: &str) -> Result<String> {
    env::var(name).map_err(|_| format!("configure {name} for NeuTTS (see docs/TTS.md)").into())
}

#[cfg(feature = "neutts")]
fn verify_stock(config: &NeuTtsConfig) -> Result<()> {
    use speech_models::manifest::Manifest;
    let lock = Manifest::parse(
        include_str!("../../../models/neutts-mini-1.toml"),
        &config.data_dir,
    )?;
    for asset in &lock.models()[0].assets {
        let path = match asset.role.as_str() {
            "backbone" => config.backbone.clone(),
            "decoder" => config.decoder.clone(),
            "voice" => config.voice.clone(),
            "voice_metadata" => config.voice.with_file_name("voices.json"),
            _ => config.data_dir.join(
                asset
                    .path
                    .strip_prefix("cache/neutts/neutts-data/")
                    .ok_or("unknown frontend asset")?,
            ),
        };
        asset.verify_file(&path)?;
        if asset.role == "voice_metadata" {
            let catalog: serde_json::Value = serde_json::from_reader(std::fs::File::open(path)?)?;
            if catalog["mei"]["language"] != config.voice_language
                || catalog["mei"]["transcript"] != config.transcript
            {
                return Err(
                    "reference language or transcript differs from the selected stock voice".into(),
                );
            }
        }
    }
    Ok(())
}

impl Voice {
    pub fn open(&self) -> Result<Box<dyn TtsEngine>> {
        match self.engine {
            #[cfg(feature = "neutts")]
            Engine::Neutts => {
                #[cfg(feature = "mili")]
                if self.mili_models.is_some() {
                    return Err("--mili-models requires --tts-engine mili".into());
                }
                Ok(Box::new(self.open_neutts()?))
            }
            #[cfg(feature = "mili")]
            Engine::Mili => {
                #[cfg(feature = "neutts")]
                if self.verify_stock || self.tts_threads.is_some() {
                    return Err("--verify-stock and --tts-threads apply to NeuTTS only".into());
                }
                if !MiliTts::supports_language(&self.lang) {
                    return Err(TtsError::UnsupportedLanguage.into());
                }
                let voice = match &self.voice {
                    Some(id) => id.to_str().ok_or("expected a Mili voice ID")?.parse()?,
                    None => MiliVoice::default(),
                };
                let dir = self
                    .mili_models
                    .clone()
                    .or_else(|| env::var_os("SPEECH_MILI_MODELS").map(PathBuf::from))
                    .unwrap_or_else(|| PathBuf::from("models/cache/mili-tts"));
                Ok(Box::new(MiliTts::open(dir, voice)?))
            }
        }
    }

    #[cfg(feature = "neutts")]
    #[allow(unsafe_code)]
    fn open_neutts(&self) -> Result<NeuTts> {
        let library = PathBuf::from(required("TTS_LIBRARY")?);
        if !library.is_absolute() {
            return Err("TTS_LIBRARY must be a trusted absolute library path".into());
        }
        let voice = match self.voice.clone() {
            Some(path) => path,
            None => required("TTS_VOICE")?.into(),
        };
        let config = NeuTtsConfig {
            library,
            voice,
            threads: self.tts_threads.unwrap_or(4),
            backbone: required("TTS_BACKBONE")?.into(),
            decoder: required("TTS_DECODER")?.into(),
            data_dir: required("TTS_DATA")?.into(),
            transcript: required("TTS_TRANSCRIPT")?,
            voice_language: required("TTS_VOICE_LANGUAGE")?,
        };
        if self.verify_stock {
            verify_stock(&config)?;
        }
        // SAFETY: the operator supplies an absolute trusted NeuTTS 2.0.1 library
        // through process configuration. The adapter checks its ABI on this worker.
        let engine = unsafe { NeuTts::open(&config) }?;
        if !engine.supports_language(&self.lang)? {
            return Err(TtsError::UnsupportedLanguage.into());
        }
        Ok(engine)
    }
}

#[derive(Args)]
pub struct Synthesize {
    #[arg(long)]
    text: String,
    #[command(flatten)]
    voice: Voice,
    #[command(flatten)]
    terms: Terms,
    /// Write new mono 24 kHz PCM16 WAV. Existing files are protected.
    #[arg(long, alias = "out", required_unless_present = "stream")]
    output: Option<PathBuf>,
    /// Play through the native output as PCM arrives.
    #[arg(long, alias = "play")]
    stream: bool,
    #[arg(long, requires = "stream")]
    output_device: Option<String>,
    /// Include the engine's normalized text in the command output.
    #[arg(long)]
    normalise: bool,
}

/// A partial synthesis keeps its samples private in the temporary file.
pub struct WaveOutput {
    path: PathBuf,
    temp: NamedTempFile,
    writer: WavWriter<BufWriter<std::fs::File>>,
}

impl WaveOutput {
    pub fn new(path: &Path) -> Result<Self> {
        if path.try_exists()? {
            return Err("output file already exists".into());
        }
        let temp = NamedTempFile::new_in(path.parent().unwrap_or(Path::new(".")))?;
        let writer = WavWriter::new(
            BufWriter::new(temp.reopen()?),
            WavSpec {
                channels: 1,
                sample_rate: SAMPLE_RATE,
                bits_per_sample: 16,
                sample_format: SampleFormat::Int,
            },
        )?;
        Ok(Self {
            path: path.into(),
            temp,
            writer,
        })
    }
    pub fn write(&mut self, samples: &[f32]) -> Result<()> {
        for &x in samples {
            if !x.is_finite() {
                return Err("non-finite synthesized PCM".into());
            }
            self.writer
                .write_sample((x.clamp(-1.0, 1.0) * 32768.0).round() as i16)?;
        }
        Ok(())
    }
    pub fn commit(self) -> Result<()> {
        self.writer.finalize()?;
        self.temp.persist_noclobber(self.path)?;
        Ok(())
    }
}

pub fn run(args: Synthesize) -> Result<()> {
    let dictionary = args.terms.load()?;
    let text = dictionary.spoken_input(&args.text, args.terms.project.as_deref())?;
    let mut segmenter = Segmenter::default();
    let mut segments = segmenter.push(&text, 0)?;
    segments.extend(segmenter.finish());
    if segments.is_empty() {
        return Err("provide --text containing pronounceable letters or numbers".into());
    }
    let mut file = args.output.as_deref().map(WaveOutput::new).transpose()?;
    #[cfg(all(
        feature = "native",
        any(target_os = "windows", target_os = "linux", target_os = "macos")
    ))]
    let mut player = if args.stream {
        Some(speech_runtime::audio::PcmPlayer::open(
            args.output_device.as_deref(),
        )?)
    } else {
        None
    };
    #[cfg(not(all(
        feature = "native",
        any(target_os = "windows", target_os = "linux", target_os = "macos")
    )))]
    if args.stream {
        return Err("--stream requires the native desktop audio feature".into());
    }
    let start = Instant::now();
    let mut engine = args.voice.open()?;
    let load_ms = start.elapsed().as_secs_f64() * 1000.;
    let mut jobs = Scheduler::new(1, 0, 1)?;
    let ticket = jobs.submit(SessionId(1), Policy::Queue)?.ticket;
    let mut frames = 0u64;
    let mut words = 0u64;
    let mut first_pcm_ms = None;
    let started = Instant::now();
    for segment in segments {
        let req = TtsRequest {
            request: ticket.id(),
            segment: segment.id,
            text: &segment.text,
            language: &args.voice.lang,
            seed: args.voice.seed,
        };
        if args.normalise {
            print_json(
                &json!({"type":"normalised","segment":segment.id,"text":engine.normalise(req.text,req.language)?}),
            )?;
        }
        let offset = frames;
        let mut sink_error = None;
        let mut receive = |event: TtsEvent| -> Result<()> {
            match event {
                TtsEvent::Word(word) => {
                    words += 1;
                    print_json(
                        &json!({"type":"generated_word","segment":word.segment,"index":word.index,"text":word.text,"start_s":offset as f64/f64::from(SAMPLE_RATE)+word.start_s,"end_s":offset as f64/f64::from(SAMPLE_RATE)+word.end_s}),
                    )?;
                }
                TtsEvent::Pcm(chunk) => {
                    first_pcm_ms.get_or_insert_with(|| started.elapsed().as_secs_f64() * 1000.0);
                    if let Some(writer) = &mut file {
                        writer.write(&chunk.samples)?;
                    }
                    #[cfg(all(
                        feature = "native",
                        any(target_os = "windows", target_os = "linux", target_os = "macos")
                    ))]
                    if let Some(output) = &mut player {
                        output.push(&chunk.samples)?;
                    }
                    print_json(
                        &json!({"type":"pcm","segment":chunk.segment,"first_frame":frames,"frames":chunk.samples.len()}),
                    )?;
                    frames += chunk.samples.len() as u64;
                }
            }
            Ok(())
        };
        let result = synthesize_segment(&ticket, &mut engine, req, |e| {
            receive(e).map_err(|e| {
                sink_error = Some(e);
                TtsError::Sink
            })
        });
        if let Some(err) = sink_error {
            return Err(err);
        }
        result?;
    }
    jobs.release(ticket.id())?;
    if frames == 0 {
        return Err("no PCM generated".into());
    }
    let elapsed_ms = started.elapsed().as_secs_f64() * 1000.;
    #[cfg(all(
        feature = "native",
        any(target_os = "windows", target_os = "linux", target_os = "macos")
    ))]
    if let Some(player) = player {
        print_json(&json!({"type":"render","report":player.finish()?}))?;
    }
    if let Some(file) = file {
        file.commit()?;
    }
    print_json(
        &json!({"type":"final","sample_rate":SAMPLE_RATE,"frames":frames,"words":words,"load_ms":load_ms,"first_pcm_ms":first_pcm_ms,"elapsed_ms":elapsed_ms}),
    )
}
