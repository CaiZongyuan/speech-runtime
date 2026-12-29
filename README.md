# Speech Runtime

[English](README.md) · [简体中文](README.zh-CN.md)

**Lightweight, cross-platform, local-first streaming speech infrastructure in Rust.**

Speech Runtime aims to make low-latency speech recognition, speech synthesis and full-duplex interaction reusable across desktop applications, mobile apps, browsers and agent runtimes. It will pair replaceable speech engines with a measurable, deterministic interaction layer and an offline Heuristic Learning research loop.

> **Status: planning / pre-implementation.** The repository currently contains the development specification and issues, not a working engine. No performance results or platform support are claimed until measured.

## First targets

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

- [Full engineering plan (English)](docs/PLAN.md)
- [完整开发计划（简体中文）](docs/PLAN.zh-CN.md)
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

No new model training, complete agent product, or guaranteed full platform parity in v0.1. Raw audio and private transcripts stay local by default; use opt-in recording for research. Project license selection is pending owner approval. Upstream code, model weights, voices and datasets retain their own terms; TinyASR's GPL and NeuTTS's conditional license must be reviewed before distribution. No model weights are bundled.
