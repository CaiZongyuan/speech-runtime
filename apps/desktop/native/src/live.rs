use serde::Deserialize;
use serde_json::{Value, json};
use speech_runtime::{
    audio::{self, DeviceInfo, PlaybackCancellation},
    dictation::{Dictionary, MAX_TEXT_BYTES},
};
use std::{
    collections::VecDeque,
    sync::{
        Arc, Mutex, OnceLock,
        atomic::{AtomicBool, Ordering},
    },
    thread::{self, JoinHandle},
    time::{Duration, Instant},
};

mod providers;
mod realtime;
mod recognition;
#[cfg(all(windows, feature = "push-to-talk"))]
mod shortcut;
mod synthesis;
#[cfg(test)]
mod tests;

type Result<T> = std::result::Result<T, &'static str>;

#[derive(Clone, Deserialize)]
#[serde(deny_unknown_fields)]
pub(super) struct Terms {
    dictionary: String,
    project: Option<String>,
}

impl Terms {
    fn load(&self) -> Result<Dictionary> {
        if self
            .project
            .as_ref()
            .is_some_and(|p| p.len() > 128 || p.trim().is_empty())
        {
            return Err("dictionary");
        }
        if self.dictionary.is_empty() {
            Ok(Dictionary::default())
        } else {
            Dictionary::from_json(&self.dictionary).map_err(|_| "dictionary")
        }
    }
}

#[derive(Deserialize)]
#[serde(tag = "type", rename_all = "snake_case", deny_unknown_fields)]
pub(super) enum Action {
    Devices {},
    Providers {},
    Realtime(realtime::Options),
    #[cfg(all(windows, feature = "push-to-talk"))]
    Shortcut {
        key: shortcut::Key,
        language: String,
        device: Option<u32>,
        terms: Terms,
    },
    Capture {
        language: String,
        device: Option<u32>,
        terms: Terms,
        clean: bool,
    },
    Speak {
        #[serde(default)]
        tts_engine: synthesis::Engine,
        mili_voice: Option<speech_runtime::tts::MiliVoice>,
        language: String,
        device: Option<u32>,
        text: String,
        terms: Terms,
    },
    Clean {
        text: String,
        terms: Terms,
    },
    Poll {
        job: u32,
    },
    Stop {
        job: u32,
    },
    Cancel {
        job: u32,
    },
}

#[derive(Default)]
pub struct Host {
    active: Option<Job>,
    devices: Vec<DeviceInfo>,
    providers: providers::Catalog,
}

struct Job {
    id: u32,
    control: Arc<Control>,
    worker: JoinHandle<Result<Output>>,
}

enum Output {
    Devices(Vec<DeviceInfo>),
    Providers(providers::Catalog),
    #[cfg(all(windows, feature = "push-to-talk"))]
    Draft(String),
    Finished,
    Stopped,
}

struct Control {
    stop: AtomicBool,
    cancelled: AtomicBool,
    playback: OnceLock<PlaybackCancellation>,
    progress: Mutex<Progress>,
}

struct Progress {
    polled: Instant,
    realtime: Option<realtime::Snapshot>,
    #[cfg(all(windows, feature = "push-to-talk"))]
    shortcut: Option<shortcut::Status>,
    listening: bool,
    levels: VecDeque<f32>,
    jsonl: String,
}

impl Control {
    fn new() -> Self {
        Self {
            stop: AtomicBool::new(false),
            cancelled: AtomicBool::new(false),
            playback: OnceLock::new(),
            progress: Mutex::new(Progress {
                polled: Instant::now(),
                realtime: None,
                #[cfg(all(windows, feature = "push-to-talk"))]
                shortcut: None,
                listening: false,
                levels: VecDeque::with_capacity(96),
                jsonl: String::new(),
            }),
        }
    }

    fn stop(&self) {
        self.stop.store(true, Ordering::Release);
        if let Some(output) = self.playback.get() {
            output.cancel();
        }
    }

    fn cancel(&self) {
        self.cancelled.store(true, Ordering::Release);
        self.stop();
        if let Ok(mut progress) = self.progress.lock() {
            progress.jsonl = String::new();
            progress.levels.clear();
            progress.realtime = None;
        }
    }

    fn stopping(&self) -> bool {
        self.stop.load(Ordering::Acquire)
    }

    // A lost WebView must not leave an unattended device open.
    fn disconnected(&self) -> bool {
        self.cancelled.load(Ordering::Acquire)
            || !self
                .progress
                .lock()
                .is_ok_and(|p| p.polled.elapsed() <= Duration::from_secs(10))
    }
}

impl Host {
    pub fn reply(&mut self, message: &str) -> String {
        let Some(request) = super::parse(message) else {
            return super::invalid();
        };
        let super::Command::Native { action } = request.command else {
            return super::replay_reply(request);
        };
        let id = request.id;
        match self.dispatch(id, action) {
            Ok(result) => json!({"version": 1, "id": id, "result": result}),
            Err(error) => json!({"version": 1, "id": id, "error": error}),
        }
        .to_string()
    }

    fn dispatch(&mut self, id: u32, action: Action) -> Result<Value> {
        match action {
            Action::Providers {} => self.start(id, |_| {
                Ok(Output::Providers(providers::Catalog::discover()))
            }),
            Action::Realtime(options) => options.start(self, id),
            #[cfg(all(windows, feature = "push-to-talk"))]
            Action::Shortcut {
                key,
                language,
                device,
                terms,
            } => {
                let language = language.parse().map_err(|_| "language")?;
                let device = self.device(device, true)?;
                self.start(id, move |control| {
                    shortcut::run(control, key, language, device, terms)
                })
            }
            Action::Devices {} => self.start(id, |_| {
                let devices = audio::devices().map_err(|_| "device")?;
                if devices.len() > 256 || devices.iter().any(|d| d.name.len() > 1024) {
                    return Err("device");
                }
                Ok(Output::Devices(devices))
            }),
            Action::Capture {
                language,
                device,
                terms,
                clean,
            } => {
                let language = language.parse().map_err(|_| "language")?;
                let device = self.device(device, true)?;
                self.start(id, move |control| {
                    recognition::run(control, language, device, terms, clean)
                })
            }
            Action::Speak {
                tts_engine,
                mili_voice,
                language,
                device,
                text,
                terms,
            } => {
                let voice = tts_engine.select(&language, mili_voice)?;
                if text.trim().is_empty() || text.len() > MAX_TEXT_BYTES || text.contains('\0') {
                    return Err("text");
                }
                let device = self.device(device, false)?;
                self.start(id, move |control| {
                    synthesis::run(control, id, voice, language, device, text, terms)
                })
            }
            Action::Clean { text, terms } => {
                let clean = terms
                    .load()?
                    .clean(&text, terms.project.as_deref())
                    .map_err(|_| "text")?;
                Ok(json!({"text": clean}))
            }
            Action::Poll { job } => self.poll(job),
            Action::Stop { job } => {
                self.job(job)?.control.stop();
                Ok(json!({"job": job}))
            }
            Action::Cancel { job } => {
                self.job(job)?.control.cancel();
                Ok(json!({"job": job}))
            }
        }
    }

    fn device(&self, index: Option<u32>, input: bool) -> Result<Option<String>> {
        let Some(index) = index else { return Ok(None) };
        let endpoint = self.devices.get(index as usize).ok_or("device")?;
        if (input && !endpoint.input) || (!input && !endpoint.output) {
            return Err("device");
        }
        Ok(Some(endpoint.id.clone()))
    }

    fn job(&self, id: u32) -> Result<&Job> {
        self.active
            .as_ref()
            .filter(|job| job.id == id)
            .ok_or("stale")
    }

    fn start(
        &mut self,
        id: u32,
        work: impl FnOnce(&Control) -> Result<Output> + Send + 'static,
    ) -> Result<Value> {
        if let Some(previous) = &self.active {
            if !previous.worker.is_finished() || !previous.control.disconnected() {
                return Err("busy");
            }
            self.shutdown();
        }
        let control = Arc::new(Control::new());
        let shared = control.clone();
        let worker = thread::Builder::new()
            .name("speech-host".into())
            .spawn(move || work(&shared))
            .map_err(|_| "worker")?;
        self.active = Some(Job {
            id,
            worker,
            control,
        });
        Ok(json!({"job": id}))
    }

    fn poll(&mut self, id: u32) -> Result<Value> {
        let job = self.job(id)?;
        let control = job.control.clone();
        if control.disconnected() {
            control.cancel();
            return Err("stale");
        }
        // Test completion before draining, so a concurrent final batch is never skipped.
        let finished = job.worker.is_finished();
        let mut progress = control.progress.lock().map_err(|_| "worker")?;
        progress.polled = Instant::now();
        let jsonl = std::mem::take(&mut progress.jsonl);
        let levels = progress.levels.drain(..).collect::<Vec<_>>();
        let listening = progress.listening;
        let realtime = progress.realtime.clone();
        #[cfg(all(windows, feature = "push-to-talk"))]
        let shortcut = progress.shortcut;
        drop(progress);
        let mut result = json!({
            "job": id, "done": finished, "listening": listening, "jsonl": jsonl, "levels": levels,
        });
        if let Some(mut snapshot) = realtime {
            snapshot.refresh_clock();
            result["realtime"] = json!(snapshot);
        }
        #[cfg(all(windows, feature = "push-to-talk"))]
        if let Some(status) = shortcut {
            result["shortcut"] = json!(status);
        }
        if let Some(playback) = control.playback.get() {
            result["submitted"] = playback.submitted_source_frames().into();
        }
        if finished {
            let job = self.active.take().unwrap();
            match job.worker.join().unwrap_or(Err("worker")) {
                Ok(Output::Providers(catalog)) => {
                    result["catalog"] = json!(catalog);
                    self.providers = catalog;
                }
                Ok(Output::Devices(devices)) => {
                    result["devices"] = devices
                        .iter()
                        .map(|d| {
                            json!({
                                "name": d.name, "input": d.input, "output": d.output,
                            })
                        })
                        .collect();
                    self.devices = devices;
                }
                Ok(Output::Stopped) => result["stopped"] = true.into(),
                #[cfg(all(windows, feature = "push-to-talk"))]
                Ok(Output::Draft(text)) => result["draft"] = text.into(),
                Ok(Output::Finished) => {}
                Err(reason) => result["fault"] = reason.into(),
            }
        }
        Ok(result)
    }

    pub fn cancel(&self) {
        if let Some(job) = &self.active {
            job.control.cancel();
        }
    }

    pub fn shutdown(&mut self) {
        if let Some(job) = self.active.take() {
            job.control.cancel();
            let _ = job.worker.join();
        }
    }
}

impl Drop for Host {
    fn drop(&mut self) {
        self.shutdown();
    }
}
