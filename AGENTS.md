# Agent development guide

Read [docs/PLAN.md](docs/PLAN.md) (canonical) and [docs/PLAN.zh-CN.md](docs/PLAN.zh-CN.md). Check [current evidence and remaining gates](docs/VALIDATION.md), run the [verification commands](README.md#run-the-m0-checks) and track work in [roadmap #1](https://github.com/CaiZongyuan/speech-runtime/issues/1).

**The product is the embeddable Rust speech runtime and SDK.** Verify each runtime capability through the public API, headless tests and the CLI before relying on a demo. Desktop and Web are optional development, testing and demonstration hosts. Keep UI dependencies, shortcuts, storage and presentation in the hosts. Core builds, tests and benchmarks must run independently of both UIs. [Runtime boundary](docs/adr/0003-runtime-and-reference-hosts.md)

Follow the [Core SDK contract](docs/CORE.md) for host PCM, managed devices, model ownership, engine traits and Live/Offline/Replay behavior. Keep synchronous policy logic independent of executors. Run the shared cancellation case through Rust and the CLI in M0, then a minimal C consumer in M1.

## Execution order

1. [Core/audio foundation #7](https://github.com/CaiZongyuan/speech-runtime/issues/7) and initial [trace/benchmark contracts #5](https://github.com/CaiZongyuan/speech-runtime/issues/5).
2. Independently runnable [ASR #3](https://github.com/CaiZongyuan/speech-runtime/issues/3) and [TTS #6](https://github.com/CaiZongyuan/speech-runtime/issues/6); no unnecessary frameworks.
3. [Full-duplex cascade #4](https://github.com/CaiZongyuan/speech-runtime/issues/4) using an offline mock responder before an optional real LLM.
4. Freeze reproducible B0 and evaluator. Only then [HL #8](https://github.com/CaiZongyuan/speech-runtime/issues/8). Validate platform boundaries early; package after [portability/license review #2](https://github.com/CaiZongyuan/speech-runtime/issues/2).

## Rules

- Use [huacnlee/cargo for local Rust development](docs/PLAN.md#local-development). Keep pinned upstream source references in `.references/` and parallel Git worktrees in `.worktrees/` under the main checkout. Both are local. Resolve build dependencies from versioned manifests.
- Keep the Rust core WASM-compatible, engine-agnostic, streaming-first and local-first. Native and browser audio backends are replaceable.
- Treat Android and iOS embedding as a core requirement. Keep the host PCM path independent of desktop features. Check ARM64 Android, iOS device and iOS simulator builds, and distinguish cross-compilation from device evidence. [Mobile lifecycle](docs/MOBILE.md)
- Audio callback is a realtime boundary: no blocking, heavy compute or unbounded memory. Explicit backpressure and errors; timestamp capture and actual render.
- Preserve ASR provisional vs stable text and explicit replacements; never silently rewrite already submitted user text. Use turn/generation IDs, cancel and reject stale tokens/PCM.
- Pin exact engine/model/data versions; gated assets only through user-approved download. Do not commit weights, raw private recordings, credentials or undisclosed transcriptions.
- Benchmarks use causal observations, independent held-out data and versioned metrics. Never edit evaluation or labels to improve results. Report negative results, timings and actual hardware.
- No model training, production deployment, live self-modification, or additional Agent features outside v0.1 scope. Speculative responses must not trigger side effects.
- All project docs/issues English first; keep Chinese README/plan in sync. No working-feature claims until verified.
- No implicit project license choice or third-party redistribution. Review exact upstream code/weights/voices/dataset terms before distribution.

## Definition of done

A change includes reproducible tests, documented commands/setup, relevant trace or benchmark artifact, and updated status/limitations. Use small reviewed PRs and retain the frozen B0/rollback path. Required real hardware tests cannot be replaced by mocked results; label both clearly.
