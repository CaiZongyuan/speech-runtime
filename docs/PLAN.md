# Speech Runtime — Engineering Development Plan v0.1

[简体中文](PLAN.zh-CN.md) · [Roadmap #1](https://github.com/CaiZongyuan/speech-runtime/issues/1)

**Date:** 2026-12-29 · **Status:** proposed specification, before implementation.

## 1. Product thesis and constraints

Build an embeddable streaming speech substrate, not a dictation-only product, voice-model training framework, or a monolithic agent framework. The initial real users are people who dictate Chinese/English technical text and developers integrating conversational voice into their own clients. The first repeatable workflow is speak → see evolving transcript → correct/clean → commit; the second is speak/listen simultaneously → decide whose turn → respond → pause/cancel when interrupted. Both reuse audio, model adapters, typed events, and telemetry. The compounding assets are consented failure cases, language-specific fixtures, benchmark traces and validated reusable policies.

**Design:** CPU-first, offline-capable, Rust-first, bounded queues, explicit cancellation, no mandatory Python/LLM/cloud/runtime provider, model-agnostic. Browser building blocks must be considered in M0; don't force native C++ dependencies or Tokio into shared pure core. Use modern native SIMD and existing inferencing implementations rather than rewriting kernels.

**Non-goals:** neural model training, an all-in-one Agent UI, real-time vision, computer-use or autonomous tool execution; forced OS-wide IME on all platforms; unreviewed self-modifying online systems.

## 2. Baseline architecture and project layout

```text
speech-runtime/
  Cargo.toml                 # workspace, planned
  crates/
    speech-core/             # IDs, frames, events, traits, transcript, pure policy
    speech-audio/            # native CPAL, clocks, DSP, AEC, ring buffers
    speech-asr/              # session, revisions, hotwords, cleanup
    speech-tts/              # text frontend, segmenter, streaming PCM, playback model
    speech-duplex/           # controller, turn policy, cancellation, responder
    speech-runtime/          # SDK facade / host orchestration
  engines/
    tinyasr/                 # optional pinned Rust adapter
    neutts/                  # optional pinned C ABI + C++ build
    sherpa/                  # optional comparator
    euphon/                  # optional neural turn comparator
    duplexturn/              # optional neural turn comparator
  bindings/                  # C ABI, WASM, Swift and Kotlin/JNI
  apps/                      # CLI first; dictation editor; playground later
  models/manifest.toml       # model/asset locks, not weights
  benchmarks/                # dataset manifests, independent evaluator, fixtures
  lab/                       # deterministic replay, experiments, reports
  docs/
```

Start with coarse modules; create crates only when optional dependencies, platform boundaries or testing justify it. The proposed paths and commands are **contracts to implement**, not existing files.

### Ownership and interfaces

| Responsibility | Contract / state | Failure and recovery |
| --- | --- | --- |
| Audio backend | Capability enumeration; capture/render callbacks; device clock, sample offset and discontinuity | Bounded ring buffer with explicit overrun/underrun; reconfigure/reopen device on worker, never block callback |
| ASR engine | Model owns immutable weights; session owns language and streaming state; push samples and drain ordered events | End/cancel explicitly; protect host document revisions; fall back to raw transcript on cleanup errors |
| TTS engine | Model/voice handle, request with segment/generation IDs, stream PCM and word timing | Cancel callback + invalidate generation; serialized model requests; flush queued PCM; no stale output |
| Policy | Time-causal feature frame + orthogonal state → typed action(s) | Deterministic fallback; threshold config/version; never infer hidden future events |
| Responder | Request with turn ID, text delta stream, cancellation/error/final | Mock offline fixture; timeout; drop stale responses; side effects gated at confirmed intent |
| Evaluator | Immutable schemas, ground truth and split hashes; metrics per case | Independent tests; version evaluator; dev vs held-out split; reject leakage |

Audio callback responsibilities are intentionally tiny. Captured device-native frames are timestamped at ingestion; convert capture to mono float 16 kHz for ASR, TTS produces 24 kHz mono and resamples to device format. Use 10 ms APM blocks when applicable; separately assemble ASR/model-specific blocks (320 ms stream for TinyASR, 20/40 ms decision cadence for neural comparators). Timestamp actual packets/samples; resampling clocks and device drift must not be confused with wall-clock compute times. AEC reference is output actually sent for rendering after gains, pause and cancellation. Estimate hardware output latency and clearly label uncertain playback timing.

Control state is orthogonal: capture `Stopped/Active/Faulted`; conversation turn `Listening/EndpointCandidate/Committed`; response job `Idle/Generating/Cancelling`; output `Silent/Playing/Paused`. Each new utterance and response gets monotonic IDs. A fast interrupt pauses/ducks immediately, confirmation either cancels the active generation and clears its queues or resumes it. Only real render receipts advance delivered speech history.

### Proposed event and API contract

```rust
// Illustrative only: formalize in M0, do not depend on specific upstream types.
pub struct AudioFrame {
    pub sample_rate: u32,
    pub channels: u16,
    pub first_sample: u64,
    pub timestamp_ns: u64,
    pub discontinuity: bool,
    // PCM is preallocated/buffer-owned by the host.
}
pub enum SpeechEvent {
    Partial,       // replace current provisional span
    Commit,        // append newly stable ASR words
    ReplaceDraft,  // explicit document replacement, before external commit
    EndOfUtterance,
    TurnAction,
    TextDelta,
    PcmChunk,
    GeneratedWord,
    RenderedThrough,
    Cancelled,
    DeviceDiscontinuity,
    Fault,
}
```

Real variants carry typed IDs, payload, source time and version. Do not conflate model Commit with application Commit: after tinypar's session-wide Replace, already submitted system text may only change via explicit user edit/replacement. Expose ASR session, TTS streaming and duplex session independently (no compulsory LLM/agent). A local Axum or other HTTP bridge is an optional host adapter, not the core SDK. Provide opaque C handles, documented lifecycle and C error codes; use wasm-bindgen wrapper for pure/compatible engine core. APIs evolve before 1.0.

### Build/iterate order

| Phase | Prove | Dependency and gate |
| --- | --- | --- |
| M0 | Core/audio contracts, fixtures, model lock, CI | Hardware-independent tests; minimal real I/O |
| M1 | Independently useful ASR and TTS | Correct streaming/commit/cancel, measured on declared hardware |
| M2 | Dictation and full-duplex cascade | AEC, live overlap, mock responder, safe cancellation; log the baseline |
| M3 | Repeatable frozen B0 and public/internal evaluation | Replay and independent evaluator; metrics and manifests |
| M4 | Neuro-heuristic candidates vs B0 | No regression or test leakage, review & rollback |
| M5 | Portable SDK and native/browser/mobile validation | Capability matrix incl. missing support, license gate |

The dictation editor can be completed during M1; benchmark schema/test harness starts in M0. Browser-local ASR spike can proceed while native cascade is built, but full-browser NeuTTS is not a dependency of B0.

## 3. Work packages and acceptance criteria

The issue tracker is authoritative for execution. Each work package below is scoped so a coding agent can implement measurable changes. Complete dependent work first; don't mark a checkbox complete without test evidence.

| Issue | Work package |
| --- | --- |
| [#7](https://github.com/CaiZongyuan/speech-runtime/issues/7) | Rust speech core, audio I/O, model manifests and CI |
| [#3](https://github.com/CaiZongyuan/speech-runtime/issues/3) | Streaming ASR and intelligent dictation baseline |
| [#6](https://github.com/CaiZongyuan/speech-runtime/issues/6) | Cancellable streaming TTS and Chinese-English pronunciation tests |
| [#4](https://github.com/CaiZongyuan/speech-runtime/issues/4) | Asynchronous full-duplex cascade baseline and turn-taking adapters |
| [#5](https://github.com/CaiZongyuan/speech-runtime/issues/5) | Reproducible benchmarks, trace schema and deterministic replay |
| [#8](https://github.com/CaiZongyuan/speech-runtime/issues/8) | Heuristic Learning lab: controlled candidate search and Pareto evaluation |
| [#2](https://github.com/CaiZongyuan/speech-runtime/issues/2) | Cross-platform SDKs, browser/mobile feasibility and redistribution review |

### 3.1 [M0] Rust speech core, audio I/O, model manifests and CI

Tracking issue: [#7](https://github.com/CaiZongyuan/speech-runtime/issues/7)

## Scope
Create the minimum reusable Rust workspace and typed streaming contracts. Do not integrate a GUI or train models here. Keep the core compilable for WASM without device, network, threads or native FFI dependencies.

- [ ] Cargo workspace: core, audio, ASR, TTS, duplex, engine adapters, runtime/facade and CLI; features select optional engines; tests with fake capture/render and fake inference. Avoid premature microcrates.
- [ ] Contracts: `SessionId`, `UtteranceId`, `GenerationId`, `SegmentId`, monotonic/sample-clock timestamps, `AudioFrame` (sample rate, channels, domain, sample offset, discontinuity), typed events, cancellation, errors, engine capabilities and ownership. Stable committed transcript distinct from editable draft.
- [ ] Device backend CPAL: microphone and speaker enumeration/selection, native sample format negotiation, resample/downmix capture to 16 kHz, TTS 24 kHz to render rate. Device time and host monotonic clock mapping; drift/underrun/overrun reporting. Hotplug/error recovery with explicit discontinuity.
- [ ] Preallocated SPSC bounded buffers; no model work, blocking locks, allocation or network I/O in audio callback. Overflow policy explicit; report loss instead of silently pretending continuous audio. Separate worker budgets for ASR, TTS, DSP and control. Use native threads or native async at host boundary; core policy pure functions.
- [ ] APM adapter behind native feature: use fixed 10 ms capture/render blocks, actual render samples including gain/silence, align time/delay and handle discontinuities. First test with WAV loopback; live AEC tuning after independent ASR/TTS.
- [ ] Model lock manifest: URI/source revision, SHA-256, size, language, sample rate, quantization, runtime revision, license and optional assets (frontend data, decoder, voices/VAD). User-initiated fetch only; checksum verification and offline mode; no tokens/audio/model weights committed. Add third-party notices, license review task before redistribution.
- [ ] Minimal CLI: `speech devices`, `speech record`, `speech play`, `speech models list/verify` (proposed command names). Use fixtures and JSONL trace format from benchmark issue.

## Done when
- `cargo fmt --check`, clippy, tests pass; CI compiles core on Windows/macOS/Linux and wasm32 and runs hardware-independent tests, no requirement to download gated weights in CI.
- Capture→resample→WAV and WAV→render work on a real desktop; simulated backend tests cover clock discontinuity, overflow, device failure and cleanup. Report measured callback/queue statistics.
- Model manifests and audio contracts documented; engine adapters can be tested without hardware or cloud.
- Native packaging and Web feature availability explicitly documented; no claim of identical platform support.

## Source anchors
[CPAL platform/backend README](https://github.com/RustAudio/cpal/blob/371bcadeaae13d0f8f05a78da10f324c745fa83c/README.md); [WebRTC APM Processor](https://github.com/tonarino/webrtc-audio-processing/blob/07b220c62ab57f3a2bd16f03dc6efae599d251aa/src/lib.rs) (10 ms frames, process_capture_frame/process_render_frame); [TinyASR C header](https://github.com/dkaraush/tinyasr/blob/8bdecc4d2bdd3eb53f3c7961372f8b102ea86dd0/include/tinyasr.h) (16 kHz mono); [NeuTTS C header](https://github.com/neuphonic/neutts/blob/508ae30ef672c0c523365d1671fbbd29851ada4d/runtime/include/neutts.h) (24 kHz mono).

---

### 3.2 [M1] Streaming ASR and intelligent dictation baseline

Tracking issue: [#3](https://github.com/CaiZongyuan/speech-runtime/issues/3)

## Upstream behavior to preserve
TinyASR's [Session](https://github.com/dkaraush/tinyasr/blob/8bdecc4d2bdd3eb53f3c7961372f8b102ea86dd0/src/session.rs) accepts arbitrary-length 16 kHz float PCM, internally processes 40 ms frames and streaming chunks of 320 ms. It re-decodes an open region with left context; streaming greedy and full-context decode are different. Language is fixed per session; use LID/routing only as an experiment. [Event](https://github.com/dkaraush/tinyasr/blob/8bdecc4d2bdd3eb53f3c7961372f8b102ea86dd0/src/lib.rs) has Commit, Replace, Partial { open, tail }, Eou. Commit appends stable words, Partial replaces the provisional tail, tinypar can emit Replace for the whole document at finish. [ContextGraph](https://github.com/dkaraush/tinyasr/blob/8bdecc4d2bdd3eb53f3c7961372f8b102ea86dd0/src/context.rs) uses multi-token BPE phrase paths with score refunds; single-token phrases are excluded at this revision. No claim that a hotword improves all partial outputs.

## Tasks
- [ ] Pin TinyASR Rust and model revisions; compare Rust integration vs optional C ABI (do not copy upstream code); create model/session ownership with controlled lifetime. Configure language, beam, threads, VAD and explicit error states.
- [ ] `speech asr --file` + `--mic --language zh/en` produce live partial/commit/eou JSONL and final transcript; use upstream finish and timestamp semantics, preserve join flags/words. Keep raw ASR separate from user-facing document.
- [ ] Revision protocol: monotonic revisions with utterance/segment IDs, provisional replacement, append committed region, explicit document replacement; handle tinypar full Replace only before app-level submission or show a suggested replacement. Never silently modify already inserted external text. Unit-test duplicate/out-of-order events, pause, finish and cancel.
- [ ] Dynamic context manager: explicit hotwords and prioritized context text (project vocabulary, user-approved terms), bounded candidate count, scores, lifetime, source provenance. Compare on/off, beam=1 vs beam>1, rare vs common and absent hotword precision; hotwords are hints, not arbitrary text injection.
- [ ] 3 text modes: Verbatim (preserve spoken words), Clean (conservative punctuation/disfluency/formatting and dictionary corrections), Compose (explicitly requested rewriting; preview/diff). Start with deterministic normalization and dictionary; optional provider interface for text correction at low confidence, no automatic remote upload, no fabricated entities/numbers.
- [ ] Editor demo with provisional/stable ranges, pause/resume/final/cancel, configurable correction and manual accept/undo; raw and cleaned output comparison. Desktop global hotkey/clipboard/IME insertion is a separately gated platform adapter.
- [ ] Code-switching spike: benchmark TinyASR Chinese and English sessions; test bilingual Zipformer/Paraformer from sherpa-onnx as an alternative. Do not assert arbitrary mixed recognition.

## Acceptance
- Live stream never duplicates or loses committed words; end-of-session full replacement handled explicitly. Repeated start/stop/cancel/overload covered.
- Reproducible CER/WER, domain hotword recall and false insertions, partial stability (edit distance/revision counts), first partial latency, final latency and cleanup latency, RTF/peak RSS; preserve raw transcript for comparisons.
- User can dictate Chinese technical sentences with English terms and correct output without waiting for an entire long recording. Proposed first partial p95 goal ≤500 ms on declared test device, measured not assumed.
- Clean mode regression tests protect names, negation, numbers, units, code; Compose only on user request. Correction failure falls back to raw text, and no correction changes committed host text without consent.

---

### 3.3 [M1] Cancellable streaming TTS and Chinese-English pronunciation tests

Tracking issue: [#6](https://github.com/CaiZongyuan/speech-runtime/issues/6)

## Source findings
[NeuTTS C ABI](https://github.com/neuphonic/neutts/blob/508ae30ef672c0c523365d1671fbbd29851ada4d/runtime/include/neutts.h) emits 24 kHz mono float PCM through `neutts_synthesize_stream` / `neutts_synthesize_stream_words`; return 0 in audio callback to stop. Calls on a model are serialized; callback text/audio data ownership is documented. Each call accepts complete UTF-8 text and is limited to ~30 s; do not misrepresent output streaming as infinite incremental input. [Chinese G2P](https://github.com/neuphonic/neutts/blob/508ae30ef672c0c523365d1671fbbd29851ada4d/runtime/src/runtime/text/src/frontend/zh_g2p.cpp) groups Han runs but splits non-Han runs into codepoints (except CRLF); JoinSink separates raw units. [Normalizer](https://github.com/neuphonic/neutts/blob/508ae30ef672c0c523365d1671fbbd29851ada4d/runtime/src/runtime/text/src/chinese/normalise.cpp) deliberately spells certain uppercase acronym runs. These explain likely frontend behavior, not proof that a model can synthesize fluent code-switching.

## Tasks
- [ ] Native optional C++ adapter linked against pinned NeuTTS build: RAII model/voice/PCM ownership, safe callback boundary, errors, telemetry off by default; same-thread serialization; do not multiplex calls on the same model. Model/backbone/decoder/frontend data and voice metadata tracked separately.
- [ ] CLI `speech tts --text ... --lang zh --voice ... --stream` with file and real playback. Use bound chunk queue, backpressure; do not accumulate full unbounded waveform. Measure cold/warm load and time-to-first PCM vs first actual audible render separately.
- [ ] Streaming token→clause/segment buffer: sentence/phrase boundaries, abbreviations, decimals, code spans, max length/time budget, incremental text assembly and no repeated tokens. Synthesis chunks carry generation and segment IDs.
- [ ] Stop/restart: cancel callback, invalidate generation, flush/stop queued playback and reject all late stale chunks. Word timings are generated timestamps; derive spoken history only from render cursor/receipts and disclose estimated hardware latency.
- [ ] Add bilingual pronunciation corpus with ordinary English words (hello, transformer), acronyms (API, GPU), mixed case (PyTorch, AlphaFold), numbers/units (5 mg/mL, v2.1), code identifiers and names. Separate cases intended to spell vs speak as words.
- [ ] Freeze T0 upstream. Compare T1 grouping Latin runs; T2 pronunciation lexicon and acronym classification; T3 language-aware G2P only if compatible with model symbols; T4 marked language spans/segment-level synthesis with cross-language continuity tests. Keep patches small, review upstream licenses and propose upstream issue/PR if verified. No model fine-tuning in first pass.
- [ ] Optional alternative multilingual TTS via sherpa-onnx; do not require it for baseline. Browser local NeuTTS is an explicit feasibility spike, not an advertised feature.

## Acceptance
- 24 kHz synthesized PCM plays as chunks arrive; no truncation on expected text, explicit warning/segmentation on limit; immediate cancellation under queue pressure with no stale playback.
- Bilingual pronunciation test includes raw text, intended reading, normalization/G2P trace, audio reference, model/voice/seed and human listening ratings (word correctness, prosody, voice continuity); independent ASR can assist but cannot replace listening.
- Report TTFA engine vs audible, RTF, exact render stop delay, underruns and concurrent ASR resource cost. Proposed warm engine TTFA ≤100 ms on declared hardware without claiming all platforms.
- If frontend-only fix does not produce natural mixed speech, record negative results and retain upstream baseline rather than claim solved.

---

### 3.4 [M2] Asynchronous full-duplex cascade baseline and turn-taking adapters

Tracking issue: [#4](https://github.com/CaiZongyuan/speech-runtime/issues/4)

## Baseline
```
microphone → AEC/NS → 16k capture → ASR + fast VAD/EOU
                                    ↓
                  pure InteractionPolicy + Controller
                                    ↕
             cancellable Responder (mock / text LLM)
                                    ↓
               segmenter → NeuTTS → render queue → speaker
                real rendered audio ↗    → AEC & turn detector
```

## Tasks
- [ ] Capture stays active during generation and playback. AEC uses time-aligned actual render reference (not synthesized but never played audio); disable redundant AEC if host provides verified one. Test headset, speakers, noise, mic gain, device changes and double-talk.
- [ ] Fast path separate from 320 ms ASR chunks: VAD/energy after AEC can request provisional pause/duck. Confirmation from speech persistence, transcript and policy differentiates genuine interruption from short backchannel or cough. Cap pause duration, restore on false alarm; avoid repeating or replaying old content.
- [ ] Baseline policy B0: endpoint from TinyASR EOU + silence fallback and explicit thresholds, interrupt from fast VAD + confirmation; define WAIT, PREFILL (off by default for B0), COMMIT/RESPOND, PAUSE, RESUME, CANCEL/BARGE_IN, BACKCHANNEL. Log decision reason, confidence if available and version. Do not assume ASR EOU equals conversation EOT.
- [ ] Orthogonal capture/turn/output states; unique generation and turn IDs. Capture remains live even when responder waits. Cancel generation and TTS concurrently, clear render buffer, reject stale tokens/PCM. Update context only with what was actually rendered plus explicit estimates/unknown.
- [ ] `Responder` interface: streaming text delta, final/error/cancel, no provider required. Mock deterministic fixture responses; generic optional HTTP streaming adapter; Pi/Agent bridge intentionally external. Guard against duplicate response commits; speculative text drafts never execute state-changing tools.
- [ ] Reference duplex CLI/playground shows live transcript, turn status, generated vs played words, interrupt/cancel and event trace. No training, vision or computer-use scope.
- [ ] Comparator adapters: Euphon VAD-R (model card reports dual input, 20 ms), DuplexTurn Nano (upstream example 40 ms aligned user/agent frames). Pin exact ONNX graphs and runtime/thresholds; separate mono EOT from true two-channel barge/backchannel models. Explicitly verify supported heads, state inputs/outputs, actual playback flags, latency, and Chinese generalization. Call models continuously when required for state; disabling must not drop history silently.

## Acceptance
- User can interrupt while speaker plays and ASR runs; no feedback self-turn on controlled echo-only tests; backchannel/hesitation cases do not indiscriminately cancel. Under mixed noise, document errors rather than overclaim.
- Replay with mock responder deterministically exercises silence, user continuation, overlap, cancel race, late token/chunk, device error, responder failure and stop/resume. All queues bounded; 60-minute soak on named devices with no sustained growth.
- Report false cutoff vs endpoint wait, interruption P/R, false interruption/backchannel rate, speech onset→pause/stop, EOT→first audible reply, CPU/RSS and p50/p95; proposed stop goal ≤150 ms, measured at render path. Use live play sessions in addition to replay.

## References
[TinyASR session](https://github.com/dkaraush/tinyasr/blob/8bdecc4d2bdd3eb53f3c7961372f8b102ea86dd0/src/session.rs); [APM capture/render](https://github.com/tonarino/webrtc-audio-processing/blob/07b220c62ab57f3a2bd16f03dc6efae599d251aa/src/lib.rs); [DuplexTurn upstream integration/readme](https://github.com/rittim/DuplexTurn/blob/9ff713ae163a5e67c7e91ebb20fd3e1c6875c8e4/README.md); [browser demo](https://github.com/rittim/DuplexTurn/blob/9ff713ae163a5e67c7e91ebb20fd3e1c6875c8e4/demo/browser.html) (EOU graph example, not proof all dual-channel heads run in every browser); [Euphon VAD-R](https://huggingface.co/tetiai/euphon-vad-r); [LiveKit eot-bench](https://github.com/livekit/eot-bench/blob/40ecb13606bab9f284b71ae7ab04b6fa2345ceca/README.md).

---

### 3.5 [M0–M3] Reproducible benchmarks, trace schema and deterministic replay

Tracking issue: [#5](https://github.com/CaiZongyuan/speech-runtime/issues/5)

## Datasets
- ASR: FLEURS (zh/en subset), AISHELL-1, LibriSpeech; documented tests for domain words, code switching, noise and absent hotwords. Pin exact dataset revision, split and normalized text policy rather than using training data as test.
- TTS: bilingual pronunciation and numbers/units corpus with expected reading; independent ASR, human listening, fixed voice/seed, reference alignment. Do not judge naturalness using CER alone.
- Turn: [eot-bench](https://github.com/livekit/eot-bench/blob/40ecb13606bab9f284b71ae7ab04b6fa2345ceca/README.md) (hold/eot labeled pauses, false-cutoff vs delay trade-off) and [TurnBench v2](https://turnbench.sesame.com/). Keep duplex and end-of-turn metrics separate; use only released/licensed data. Supplement own Chinese dialogue, multi-speaker/background, cough, hesitation, backchannel, overlapped interruption, speaker leakage. Split by speaker/session/source; do not tune on held-out.
- [ ] Write dataset manifests/split hashes/license/source, local download scripts and a small CC/consented fixture set. No private recordings or unapproved transcript data in Git; permission and retention recorded; opt-in local collection.

## Trace contracts and replay
- [ ] Versioned JSONL events, monotonic timestamps/sample indices, session/utterance/segment/generation IDs, actual capture/render PCM references (audio optional), sample rates, revisions and commit/replace, VAD/EOU/turn probabilities, chosen action & reason, responder delta, TTS generated and playback cursor, pause/cancel, queue depth, errors/discontinuity.
- [ ] Run manifest with repository commit, package lock, model and dataset revisions/checksums, hardware/OS, SIMD/backend, thread counts, config/seed, cold/warm state, real-time vs offline mode. Artifact schema: metrics.json, per-case JSONL, trace.jsonl, summary.md, optional consented audio.
- [ ] Replay virtual clock uses only observations available at that time (no look-ahead); deterministic mock responder and recorded PCM order; separate event-level replay from raw audio end-to-end replay. Simulate jitter, queue backpressure, echo, pause/resume, failures. Test ordering, version, loss and equality of expected policy actions.
- [ ] Proposed CLI: `speech bench asr|tts|duplex --manifest ...`, `speech replay --trace ... --policy ...`, `speech compare --baseline ... --candidate ...`. Stable exit codes and machine-readable outputs.
- [ ] Measure CER/WER with fixed normalization; hotword specificity/recall; revision edit distance; ASR first/final delay; TTS TTFA generation and audible, RTF and naturalness; EOT false cutoff vs delay at fixed error budget; barge-in precision/recall & false interruptions, onset→pause/stop; p50/p95/p99 CPU/RSS, cold/warm model load, real-time factor, underrun count, queue high-water, soak. Report clip counts/uncertainty and hardware; distinguish compute time from algorithmic waiting and device buffering.
- [ ] CI runs tiny public fixtures and invariants without weights; full bench on local declared devices/optional runners. Baseline reports versioned, reproducible instructions and raw per-case outcomes, no invented performance claims.
- [ ] Offline replay cannot model how humans change behavior in response to a new agent policy; include a small consented live human A/B, particularly turn-taking and naturalness.

## Acceptance
One pinned B0 run can be repeated from clean environment and compared across commits using identical fixtures/config. Golden trace tests and independent evaluation detect stale PCM, illegal commit mutation, look-ahead, metrics changes and leakage. Publish held-out results only after freeze; no automatic optimization access to hidden test labels.

---

### 3.6 [M4] Heuristic Learning lab: controlled candidate search and Pareto evaluation

Tracking issue: [#8](https://github.com/CaiZongyuan/speech-runtime/issues/8)

## Experiment hypotheses
- H-ASR: choose second-pass cadence/beam and hotwords based on uncertainty, dictionary/context cleanup and stable partials. Improve CER/domain recall or cost at fixed quality; protect absent hotwords and semantic integrity.
- H-TTS: compare T0 upstream with pronunciation/grouping lexicon, compatible mixed G2P and language segmentation, evaluated by listening and independent recognition. Minimize TTFA/RTF costs without trading away pronunciation/voice continuity.
- H-TURN: B0 fixed VAD/EOU; H1 deterministic acoustic+text policy; N1 Euphon or DuplexTurn; H2 neural + heuristic; A1 adaptive policy with safe state warmup. Compare false cutoff and latency under the same budgets; separate EOT and interruption.
- H-SCHED: bounded worker/thread budgets, dynamic re-decode, segment size, queue watermarks, speculative responder prefill (text only; cannot trigger tools before commitment); lower CPU/latency without starving audio or losing content.
- H-DSP is later, not replace mature AEC prematurely; compare configuration and feature extraction using controlled echo/noise scenarios.

## Lab mechanics
- [ ] Candidate policy is a versioned Rust function/config/adapter with fixed schema; `policy(features, state) -> Action` or explicit processing stages. Runtime never modifies its code. Build artifacts carry policy version, code hash and feature contract.
- [ ] Agent can inspect train/dev failures, propose changes in isolated worktree, run predeclared command budget, and generate patches + report. It cannot change evaluator, test split/hash, golden fixtures, permissions, baseline, target budgets or deploy artifacts. Log prompt/agent/version, commit, runtime and experiment seed.
- [ ] Run identical baseline + candidate on development split, record Pareto quality/latency/CPU/resource results rather than one hackable reward. Pre-register acceptable limits and hard invariants (no stale output, no unexplained data loss, no unauthorized cloud upload, no semantic corruption).
- [ ] Reviewer independently reruns held-out evaluation and regression/mutation tests. Separate test split from iterative agent access; compare by speaker/session and language; report confidence intervals or sample counts. Reject candidates with regressions; keep negative results and reason.
- [ ] Promotion via reviewed PR only after evidence; versioned policy config and feature flag, canary/manual opt-in, rollback to frozen B0. No uncontrolled self-modification or unreviewed model/data downloads. Prefer small interpretable changes.
- [ ] At least one reproducible example experiment per ASR, TTS and turn policy; compare with neural baseline where applicable; report cost of optimization itself.

## Acceptance
- One command reproduces accepted and rejected candidates against the same B0.
- Candidate cannot alter evaluator or hold-out result; review confirms time-causal features and no leakage or metric gaming.
- At least one measurable improvement or well-documented negative result; no arbitrary performance requirement that encourages benchmark hacking.
- A release can toggle/revert policy without changing the engine stack. Human A/B verifies improvements where offline metrics cannot.

---

### 3.7 [M5] Cross-platform SDKs, browser/mobile feasibility and redistribution review

Tracking issue: [#2](https://github.com/CaiZongyuan/speech-runtime/issues/2)

## Tasks
- [ ] Define capability matrix (native ASR/TTS/duplex; web-local engine, web-connected engine, global input, AEC, threading). Test real Windows/macOS/Linux x64/arm64 where available; record OS/CPU/backend. Release no unverified claims. Pin native dependencies.
- [ ] Rust API + stable C ABI, opaque handles, ownership, cancellation, errors and version handshake. Native host adapters Swift/iOS and Kotlin/JNI/Android; test interruptions, route changes, microphone permissions, low-memory/thermal behavior and active lifecycle. No background mic without OS-compliant UX/consent.
- [ ] Browser-local ASR + turn spike: core compiles wasm32; AudioWorklet captures/renders, worker runs TinyASR WASM and optional ONNX Runtime Web. SharedArrayBuffer with COOP/COEP where allowed; transferable-message fallback; HTTPS/user gesture; smaller single-thread path and memory budget. Explicit echo handling via browser media constraints vs APM; avoid double AEC. Test Safari/Chromium/Firefox rather than assume parity.
- [ ] NeuTTS browser feasibility: C++/ggml compile and text frontend data/ICU, filesystem/mmap replacement, WASM SIMD/thread memory, gated weights/voices, PCM streaming and cancel. If not viable, provide explicit local/remote service adapter with opt-in or alternate WASM TTS (sherpa-onnx); measure actual performance and annotate limitations. Browser ASR alone may ship first.
- [ ] Desktop dictation host: local editor before global shortcut/clipboard/OS text injection; restore clipboard only if unchanged, require user-confirmed target, never insert into protected fields, handle Wayland constraints. Android IME composing/commit; iOS host app first because custom keyboards cannot directly dictate via microphone. Browser only edits authorized page input by default.
- [ ] Publish optional bindings/demo packages and channel-specific checks (native crates/FFI artifacts/WASM). Core remains no inference engine compiled by default unless explicitly chosen, no remote host required.
- [ ] **License gate:** inspect TinyASR GPL-3.0-or-later + app-store exception and model terms; NeuTTS Open License 1.1, runtime and third-party notices (commercial revenue threshold, gated weights); separately verify Euphon/DuplexTurn model files and ONNX runtime terms. Choose project/core license with owner before licensing any code. Document exact distribution combinations and compliance; feature separation is not legal clearance. Do not bundle weights or gated terms without authorization.

## Acceptance
- Matrix lists validated/experimental/unsupported for each environment, version and device. At least one browser-local ASR demo, native desktop full cascade, and native phone audio/ASR smoke tests before claiming broad portability.
- C API contracts tested for resource ownership and cancel; wasm build + browser benchmark reproducible. Missing browser NeuTTS path is visible and fallback clearly labeled local vs network.
- Dependency, weight and dataset manifests include license and checksum; agreed licensing before distributing releases. No accidental audio/telemetry upload.

## Sources
[CPAL platform table and WASM features](https://github.com/RustAudio/cpal/blob/371bcadeaae13d0f8f05a78da10f324c745fa83c/README.md); [TinyASR](https://github.com/dkaraush/tinyasr); [NeuTTS C ABI](https://github.com/neuphonic/neutts/blob/508ae30ef672c0c523365d1671fbbd29851ada4d/runtime/include/neutts.h); [DuplexTurn browser demo](https://github.com/rittim/DuplexTurn/blob/9ff713ae163a5e67c7e91ebb20fd3e1c6875c8e4/demo/browser.html); [sherpa-onnx WASM TTS](https://k2-fsa.github.io/sherpa/onnx/tts/wasm/index.html); [MDN AudioWorklet](https://developer.mozilla.org/en-US/docs/Web/API/AudioWorklet); [Android InputConnection](https://developer.android.com/reference/android/view/inputmethod/InputConnection); [Apple custom keyboard restrictions](https://developer.apple.com/library/archive/documentation/General/Conceptual/ExtensibilityPG/CustomKeyboard.html); [NeuTTS license](https://github.com/neuphonic/neutts/blob/508ae30ef672c0c523365d1671fbbd29851ada4d/LICENSE).

## 4. Performance targets and definitions

These are proposed warm-run prototype goals, not measured claims; report exact device/configuration and own baselines before treating them as release criteria.

| Metric | Definition and target |
| --- | --- |
| ASR first partial p95 | speech onset (annotated) → first non-empty provisional display; ≤500 ms target |
| ASR final | end of utterance → final model/application text; report p50/p95 and revision count |
| ASR RTF | compute wall time / duration on a documented offline stream; target ≤0.2 for chosen CPU device, report real-time queue latency separately |
| TTS TTFA | request → first PCM generated; warm-engine target ≤100 ms; also report request → actually audible (output buffering) |
| Barge-in pause/stop | annotated true user speech onset → render pause/stop (both report); target fast pause ≤150 ms without undue false pauses |
| EOT delay | true endpoint → decision; compare at constrained false-cutoff rate (e.g. 5%, as appropriate) |
| End-to-end response | user true endpoint → first audible answer; decompose decision, responder TTFT, segmenting, generation, output buffer |
| Quality | CER/WER with fixed normalization; domain term recall/precision; content preservation; pronunciation and naturalness human panel |
| Resource | process/thread CPU, RSS, cold/warm load, energy if available, underruns & high-water, 60-minute session with no sustained queue growth |

Report per-language/category, P50/P95/P99, counts, errors and hardware; not only aggregate throughput. Compare matching model variants, sample rates and test conditions. Use recorded double-talk + on-device live trials; use benchmark performance budgets rather than measuring from an upstream marketing chart.

## 5. Practical engineering sequence for v0.1

1. Core building and tests without model weights. Pin read source revisions and fetch model/weight gated assets with user-initiated download (M0). Use mock engines and file/audio backends.
2. ASR + TTS isolated native CLI. Baseline raw TinyASR and T0 original NeuTTS, capture actual traces. Add dictation editor and conservative cleanup as separate stage.
3. First duplex B0 deterministic responder; wired live ASR/EOU + VAD + AEC + cancellable playback; then optional real text LLM streaming. Freeze baseline and run fixtures before neural adapters.
4. Extend replay alongside live tests; collect permissioned Chinese/code-switching fixtures, freeze dataset/evaluator and holdout. Run all three benchmarks reproducibly.
5. Agent proposes narrowly scoped changes in isolated lab; compare B0/H/N strategies and publish evidence including failures. Adopt only reviewed candidates. Avoid premature reimplementation of DSP/ASR/TTS neural kernels.
6. Release portable SDKs only after capability matrix, real tests and legal review. Optional models and bindings can ship independently. Decide repository license with owner before publishing code releases.

## 6. Reproducibility, security and upstream policy

Use fixed dependency lockfiles, model/data checksums and explicit config. Public reports contain aggregated metrics and licensed fixtures, not sensitive raw transcripts. Do not upload raw audio or send context to cloud models without opt-in; explicitly disable upstream telemetry when possible. Keep credentials in host secrets; no credentials/audio/weights in version control. No activation of microphone on page load. Voices require authorization; no voice-cloning workflow in the initial product.

Use upstream source links in the issue bodies, including commits for primary code referenced as of this plan. Model revisions must be separately locked in implementation; a source commit is not a weight checksum. Reuse upstream code only under compatible terms. No blanket open-source or performance claim about all engines. In particular, TinyASR uses GPL-3.0-or-later and additional app store permissions; NeuTTS uses Open License 1.1 with limited commercial rights, including a $1M annual-revenue threshold. Check exact runtime, weight, voice, and dataset notices independently. Decide how to license the project's own code with the owner; neither adapters nor dynamic linking automatically remove license obligations.

The English plan is canonical; update the Chinese version when changing decisions or milestones. Document uncertainty and negative experiments rather than making speculative capabilities look implemented.
