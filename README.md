# Speech Runtime

[English](README.md) · [简体中文](README.zh-CN.md)

**Lightweight, cross-platform, local-first streaming speech infrastructure in Rust.**

The **embeddable Rust SDK** provides independent streaming recognition, dictation, synthesis and duplex control. An application can supply timestamped PCM and drive each session on its own workers. Device adapters, model engines and network responders are optional.

> **Development snapshot.** Local TinyASR, NeuTTS and Mili-TTS inference and WAV-to-WAV cascades have run on Windows. An Android ARM64 phone ran the C recognizer and Java/JNI lifecycle checks. Live acoustic performance, human listening and the frozen B0 baseline remain open. [Evidence and limitations](docs/VALIDATION.md)

## Run the M0 checks

Use Rust 1.98.0 from the repository root. Local development uses [huacnlee/cargo](docs/PLAN.md#local-development). These commands use synthetic inputs and run headlessly. The first build needs access to the locked crates or a populated Cargo cache.

```sh
cargo test --locked --workspace
cargo run --locked -p speech-cli -- conformance
cargo run --locked -p speech-cli -- replay --trace benchmarks/fixtures/cancellation-v1.jsonl
cargo run --locked -p speech-cli -- models verify
```

The cancellation case checks 16 observations, 480 rendered frames, two stale rejections, one duplicate receipt and one cancellation. These are synthetic assertions. [Replay format](benchmarks/README.md) · [Model manifest](docs/MODELS.md)

Desktop audio is opt-in. Run `cargo run --locked -p speech-cli --features native -- devices` to enumerate devices. The same feature enables `record` and `play`. Linux needs ALSA development headers. [Desktop audio](docs/AUDIO.md)

## Run streaming speech

For Mandarin speech, [Mili-TTS](docs/MILI.md) provides three local voices with Rust inference. Select `suqing`, `linxi` or `luchuan` in the CLI or the desktop voice selector. These commands install the public Q8_0 assets and write a new WAV.

```sh
cargo build --release --locked -p speech-cli --features mili,fetch
target/release/speech models fetch --manifest models/mili-tts.toml
target/release/speech tts --tts-engine mili --voice suqing --text "你好，欢迎使用本地语音。" --output mili.wav
```

The default build runs without weights. Start with the deterministic two-turn scenario, then configure the [TinyASR engine](docs/ASR.md) and [NeuTTS installation](docs/TTS.md) for the optional commands. The TinyASR fetch command explicitly installs the two public language packs and auxiliary assets. NeuTTS uses separately authorized local files. Choose a new output path for every synthesis.

```sh
cargo run --locked -p speech-cli -- duplex
cargo build --release --locked -p speech-cli --features engines,fetch
target/release/speech models fetch --manifest models/tinyasr.toml
target/release/speech asr --file input.wav --language zh-Hans
target/release/speech tts --text "你好，欢迎使用本地语音。" --lang zh --output sample.wav
target/release/speech cascade --file sample.wav --reply "已收到。" --output reply.wav
```

`cascade` processes a single file with an offline responder. For continuous capture and playback, choose **Start conversation** in [Desktop Realtime](docs/DESKTOP.md#realtime) or use [`talk --mic`](docs/LIVE.md). Both hosts embed the same full-duplex worker. The [dictation API](docs/DICTATION.md) supports protected edits and scoped vocabulary. The [evaluation tools](docs/EVALUATION.md) score recorded observations.

## Embed the SDK

Choose **Model settings** in the Windows app to use an existing Claude Code, Codex or Pi provider for Realtime replies. The desktop app reads local model lists and keeps credentials in the native host. [Provider setup](docs/DESKTOP.md#model-settings)

Open **Realtime → Monitor** to inspect request context, HTTP and reasoning signals, stage timing, synthesis input and failure details. Voice-first replies start enabled. Recent conversation history is opt-in and limited to fully played turns. [Latency definitions](docs/LIVE.md#timing-a-reply) · [LiveKit comparison](docs/LIVEKIT.md)

- [Rust async recognition](docs/ASR.md#read-ordered-events-asynchronously) · [Android JNI](docs/ANDROID.md) · [iOS Swift](docs/IOS.md)
- [Mobile PCM lifecycle](docs/MOBILE.md) · [C streaming recognition](docs/ASR-FFI.md) · [C scheduling](crates/speech-ffi/README.md)
- [Browser Worker and Node.js](docs/WEB.md) · [Python](bindings/python/README.md) · [NSH development host](docs/DESKTOP.md)

## First targets

The CLI exercises the Rust SDK. Desktop and Web are development, testing and demo hosts. Core acceptance uses SDK tests, replay, CLI traces and real device measurements. The first reference machine runs Windows 11 with WASAPI. [Runtime boundary](docs/PLAN.md#runtime-and-hosts)

- **Streaming dictation** — live provisional text, second-pass revisions, context/hotwords, conservative text cleanup and user-controlled output.
- **Streaming TTS** — low-latency PCM playback, word timing, safe cancellation, and an explicit Chinese–English pronunciation evaluation.
- **Full-duplex speech** — persistent capture, echo cancellation, turn-taking, barge-in, and a replaceable streaming responder.

## Architecture

```mermaid
flowchart LR
    Mic[Microphone] --> Audio[Audio I/O + DSP / AEC]
    Audio --> ASR[Streaming ASR]
    Audio --> Policy[Interaction policy]
    ASR --> Dictation[Revision + text cleanup]
    ASR --> Policy
    Policy <--> LLM[Responder interface]
    LLM --> Seg[Text segmenter]
    Seg --> TTS[Streaming TTS]
    TTS --> Render[Render queue]
    Render --> Speaker[Speaker]
    Render -. actual render reference .-> Audio
    ASR -. events .-> Lab[Benchmarks / Replay / HL]
    Policy -. events .-> Lab
    Render -. timing .-> Lab
```

Initial engine candidates: [TinyASR](https://github.com/dkaraush/tinyasr), [NeuTTS Mini 1](https://github.com/neuphonic/neutts), [CPAL](https://github.com/RustAudio/cpal), [WebRTC APM](https://github.com/tonarino/webrtc-audio-processing), [Euphon VAD-R](https://huggingface.co/tetiai/euphon-vad-r) and [DuplexTurn](https://github.com/rittim/DuplexTurn). The baseline uses native Rust/C bindings, not a Python runtime. Engines are optional and independently versioned.

## Development plan

- [Core SDK contract and first conformance case](docs/CORE.md)
- [Full engineering plan (English)](docs/PLAN.md)
- [完整开发计划（简体中文）](docs/PLAN.zh-CN.md)
- [Parallel work and acceptance criteria](docs/PLAN.md#5-delivery-plan) · [Local Cargo and worktree setup](docs/PLAN.md#local-development) · [Glossary](GLOSSARY.md)
- [Master roadmap #1](https://github.com/CaiZongyuan/speech-runtime/issues/1)

| Issue | Work package |
| --- | --- |
| [#7](https://github.com/CaiZongyuan/speech-runtime/issues/7) | Rust speech core, audio I/O, model manifests and CI |
| [#3](https://github.com/CaiZongyuan/speech-runtime/issues/3) | Streaming ASR and intelligent dictation baseline |
| [#6](https://github.com/CaiZongyuan/speech-runtime/issues/6) | Cancellable streaming TTS and Chinese-English pronunciation tests |
| [#4](https://github.com/CaiZongyuan/speech-runtime/issues/4) | Asynchronous full-duplex cascade baseline and turn-taking adapters |
| [#5](https://github.com/CaiZongyuan/speech-runtime/issues/5) | Reproducible benchmarks, trace schema and deterministic replay |
| [#8](https://github.com/CaiZongyuan/speech-runtime/issues/8) | Heuristic Learning lab: controlled candidate search and Pareto evaluation |
| [#2](https://github.com/CaiZongyuan/speech-runtime/issues/2) | Cross-platform SDKs, browser/mobile feasibility and redistribution review |

Start with the core/audio foundation, independently validate ASR and TTS, complete the cascade and freeze the benchmark baseline. Only then run candidate optimization experiments. Cross-platform design begins immediately; portability claims require actual platform checks.

## Heuristic Learning

Inspired by [Beating Neural Nets with Code](https://trinkle23897.github.io/beating-neural-nets/): coding agents may propose versioned algorithms for recognition refinement, pronunciation, turn decisions and scheduling. Fixed benchmarks, causal replay, separate held-out evaluation, quality constraints, review and rollback determine promotion. No live self-modifying runtime.

## Scope and licenses

v0.1 integrates existing engines and measures capabilities per platform. Model training and a complete agent product are outside its scope. Raw audio and private transcripts stay local by default. Research recording requires consent.

Speech Runtime’s own code and documentation are [MIT licensed](LICENSE). Third-party code, weights, voices and datasets retain their own terms. Review each combination before distribution. Model downloads are opt-in.
