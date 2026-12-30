# Speech Runtime — Engineering Development Plan v0.1

[简体中文](PLAN.zh-CN.md) · [Roadmap #1](https://github.com/CaiZongyuan/speech-runtime/issues/1) · [Glossary](../GLOSSARY.md) · [Delivery plan](#5-delivery-plan)

**2026-12-30 · Development build.** Local ASR, TTS and the offline cascade run through the SDK and CLI. The live host and evaluator are implemented. Hardware and holdout evidence still gate B0. [Verification record](VALIDATION.md)

## 1. Product thesis and constraints

**The product is the embeddable Rust speech runtime and SDK.** A developer should be able to stream audio into an ASR session, consume cancellable TTS output or integrate a duplex conversation in an existing application. Chinese and English technical dictation is the first end-to-end use case. Desktop and Web serve development, testing and demonstrations. Each core milestone must pass independently of both interfaces. [ADR 0003](adr/0003-runtime-and-reference-hosts.md)

**Design:** CPU-first, offline-capable, Rust-first, bounded queues, explicit cancellation, no mandatory Python/LLM/cloud/runtime provider, model-agnostic. Browser building blocks must be considered in M0; don't force native C++ dependencies or Tokio into shared pure core. Use modern native SIMD and existing inferencing implementations rather than rewriting kernels.

**Non-goals:** neural model training, an all-in-one Agent UI, real-time vision, computer-use or autonomous tool execution; forced OS-wide IME on all platforms; unreviewed self-modifying online systems.

## 2. Baseline architecture and project layout

### Runtime and hosts

| Boundary | Owns | How to verify it |
| --- | --- | --- |
| Portable core (`speech-core`) | IDs, time domains, stream events, revision rules, deterministic policy and cancellation semantics | Native fixture tests with a virtual clock and a wasm32 build |
| Embeddable SDK (`speech-runtime`) | Public ASR, TTS and duplex sessions, orchestration, optional dictation and shared vocabulary | A Rust caller drives each session using public APIs, with no application event loop or UI build |
| Adapters | Model engines, native audio, browser audio, clocks and render receipts | Contract tests against fakes, followed by pinned engine tests and real device runs |
| Hosts | The CLI, desktop demo, Web demo and downstream apps provide inputs, consume events and handle presentation, persistence and platform actions | CLI traces and replay for the runtime, separate smoke tests for each host |

Dependencies point from hosts to the SDK. Keep CPAL, native FFI, browser APIs, NSH and JavaScript tooling out of the portable core. A clean Rust checkout must be able to build and test the SDK and CLI without Node, NSH, WebView2 or a running local service. Model-free tests use fixtures. Platform support still requires the corresponding hardware and browser checks.

```text
speech-runtime/
  Cargo.toml                 # Rust workspace
  crates/
    speech-core/             # IDs, frames, events, traits, transcript, pure policy
    speech-audio/            # optional desktop CPAL, ring buffers, WAV conversion
    speech-models/           # registry, session and call leases, optional manifest
    speech-ffi/              # experimental C boundary for mobile host PCM
    speech-asr/              # streaming TinyASR and injected decoders
    speech-dictation/        # protected edits, review, vocabulary and cleanup
    speech-bench/            # independent scoring and baseline audit
    speech-wasm/             # portable browser and Node entry points
    speech-tts/              # text frontend, segmenter, streaming PCM, playback model
    speech-runtime/          # SDK facade, duplex state, streaming replies and scheduling
  engines/                   # planned comparison adapters
    sherpa/                  # optional comparator
    euphon/                  # optional neural turn comparator
    duplexturn/              # optional neural turn comparator
  bindings/                  # C ABI, WASM, Node.js, Python, Swift and Kotlin/JNI
  apps/                      # headless CLI plus optional desktop and Web demos
  models/manifest.toml       # model/asset locks, not weights
  benchmarks/                # dataset manifests, independent evaluator, fixtures
  lab/                       # deterministic replay, experiments, reports
  docs/
```

See the [workspace](../Cargo.toml) and [quick start](../README.md#run-the-m0-checks) for implemented entry points. TinyASR, NeuTTS and Mili-TTS adapters live inside the corresponding speech crates. The engines directory describes future alternatives.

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

Control state is orthogonal: capture `Stopped/Active/Faulted`; conversation turn `Listening/EndpointCandidate/Committed`; response job `Idle/Generating/Cancelling`; output `Silent/Playing/Paused`. Each new utterance and response gets monotonic IDs. A suspected interruption pauses playback. Confirmation cancels the active generation and clears its queues. A false alarm resumes it from the first unrendered sample. Only real render receipts advance delivered speech history.

### Proposed event and API contract

The [Core SDK contract](CORE.md) defines the two audio paths and their common tests. A host can push timestamped PCM, consume chunks and report actual render progress. Managed devices adapt to this same interface. The portable core makes synchronous decisions from explicit state and observations. The runtime schedules workers and can expose async streams. Live, Offline and Replay supply different clocks and inputs to the same policies. [ADR 0004](adr/0004-drive-the-core-with-timestamped-pcm.md)

Separate the engine implementation, loaded model and session. Use a bounded registry for lazy loading, compatible model reuse and explicit unload. Respect the engine’s sharing and concurrency limits. Applications can compose individual capabilities and supply third-party Rust trait implementations through static dependencies, feature selection and injection.

Ordinary synthesis defaults to bounded `Queue`, conversational replies to same-session `Replace`. Callers needing immediate execution can choose `Reject`. Refused requests return retryable `Busy`. Use `try_unload()` by default, returning `InUse` for live dependencies. Explicit `unload_when_idle()` stops new sessions and drains existing ones. [Request lifecycle](CORE.md#request-lifecycle)

```rust
// Illustrative only: formalize in M0, do not depend on specific upstream types.
pub struct AudioFrame {
    pub clock_domain: ClockDomain,
    pub sample_rate: u32,
    pub channels: u16,
    pub sample_format: SampleFormat,
    pub first_frame: u64,
    pub frame_count: u32,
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
    Cancelled,     // final output owner has confirmed the cutoff
    DeviceDiscontinuity,
    Fault,
}
```

Real events carry typed IDs, payload, source time, observation time, per-session sequence and schema version. An ASR `Commit` advances stable text. The dictation layer accepts manual edits and submission receipts for specific revisions. It applies safe updates to untouched spans and reports conflicts with edited or submitted text as explicit suggestions. [ADR 0001](adr/0001-separate-recognition-from-submission.md)

Expose ASR, TTS and duplex sessions independently. The CLI and the NSH desktop host each embed the Rust SDK directly. Clients that need cross-process access can use an optional HTTP adapter. Provide opaque C handles, documented lifecycle and C error codes, plus a wasm-bindgen wrapper for the portable core and compatible engines. APIs evolve before 1.0.

### Initial engine choices

| Capability | First implementation | Alternative or comparison |
| --- | --- | --- |
| Recognition | TinyASR with its required Silero VAD asset | sherpa-onnx bilingual ASR |
| Synthesis | NeuTTS Mini 1, upstream T0 and optional [Mili-TTS](MILI.md) for Mandarin | sherpa-onnx TTS |
| Device I/O and echo control | CPAL and WebRTC APM | Platform audio and verified system AEC |
| Fast interruption detection | Lightweight local VAD on echo-cancelled audio | Silero VAD evaluated on this path separately |
| Turn decisions | Fixed B0 rules with EOU and silence fallback | Euphon VAD-R and DuplexTurn |
| Text cleanup | Local rules and a dictionary | User-requested Compose via a local or opt-in remote LLM |

TinyASR loads its own VAD with the recognizer. Pin both assets in the model manifest. The duplex pause detector runs independently so it can react during an ASR chunk. [TinyASR model loader](https://github.com/dkaraush/tinyasr/blob/8bdecc4d2bdd3eb53f3c7961372f8b102ea86dd0/src/lib.rs#L138-L174)

### Build/iterate order

| Phase | Prove | Dependency and gate |
| --- | --- | --- |
| M0 | Core/audio contracts, fixtures, model lock, CI | Hardware-independent tests; minimal real I/O |
| M1 | Independent ASR, dictation and TTS APIs exercised through the CLI | Live revisions, protected edits, submission and playback cancellation measured on the reference PC |
| M2 | Full-duplex cascade | AEC, live overlap, mock responder, safe cancellation, baseline trace |
| M3 | Repeatable frozen B0 and public/internal evaluation | Replay and independent evaluator; metrics and manifests |
| M4 | Neuro-heuristic candidates vs B0 | No regression or test leakage, review & rollback |
| M5 | Portable SDK and native/browser/mobile validation | Capability matrix incl. missing support, license gate |

Start the benchmark harness in M0. Once the SDK exposes the required events, a desktop editor can demonstrate dictation and a browser demo can exercise the portable code. Track their integration results separately from the runtime milestones.

## 3. Work packages and acceptance criteria

Use the issue tracker for execution. Where an issue includes both SDK and demo work, track their evidence separately. Advance runtime work when its SDK criteria pass and leave pending host tasks open until tested.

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
Keep the portable core usable without devices, networking, threads or native FFI. The following checks distinguish local implementation evidence from pending hardware and CI runs.

- [x] Workspace with portable core, runtime, CLI, model registry, optional desktop audio and mobile C probe. Verify host PCM layout, stream interruptions and clock continuity with [public tests](../crates/speech-core/tests/host_pcm.rs).
- [x] Typed IDs, bounded scheduler, two-phase cancellation, render receipts and raw transcript revisions with independent drafts and frozen submissions. [Lifecycle tests](../crates/speech-runtime/tests/lifecycle.rs) · [Transcript tests](../crates/speech-core/tests/transcript.rs)
- [x] On-demand model loading with resource reservations and unload policies. Offline size and SHA-256 checks use the synthetic model fixture. [Model tests](MODELS.md)
- [x] CLI conformance, JSONL replay and model commands. CPAL 0.18.2 device enumeration verified on Windows. [Desktop audio](AUDIO.md)
- [x] ARM64 static library builds for Android, iOS devices and iOS simulators, Android NDK cross-link and WASM runtime build. [Mobile scope](MOBILE.md)
- [x] Hosted Windows, macOS, Linux, wasm32, Android and iOS build checks passed at `4a52855`. [CI matrix](../.github/workflows/ci.yml) · [Run history](https://github.com/CaiZongyuan/speech-runtime/pull/12/checks)
- [ ] Test mobile application linking, real interruption recovery and route changes.
- [x] Synthetic tests cover 16 kHz capture conversion, 24 kHz source resampling, bounded SPSC queues, input overflow, output starvation, clock resets and device errors. [Audio tests](../crates/speech-audio/src/callback.rs)
- [ ] Exercise real device selection, hotplug and discontinuity recovery. Confirm callback budgets during concurrent ASR, TTS and DSP work. Keep inference, allocation, locks and network I/O off the device callback.
- [x] Optional Sonora 0.3.0 WebRTC AEC3 adapter, paired 10 ms capture and actual render blocks, timestamp mapping, discontinuity handling and a synthetic echo loop. [Audio implementation](AUDIO.md)
- [x] TinyASR public asset lock and explicit fetch. Mini 1 Q8 stock profile verification for separately authorized files. [ASR](ASR.md) · [TTS](TTS.md)
- [ ] Exercise `speech record` and `speech play` on an authorized real device, retain callback statistics and document explicit reopen after failure.

## Done when
- Run `cargo fmt --check`, Clippy and tests. CI compiles the portable core on Windows, macOS, Linux and wasm32. Run a public API integration test as an external Rust caller using fake audio and engines, then exercise the same fixture through the CLI. Check event order and cancellation with no UI tools or gated weights installed.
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
- [x] Pin TinyASR ABI 10, model assets, ownership, beam, thread and language controls. Tested runtime-loaded and optional linked C interfaces. [Adapter](ASR.md) · [C consumer](ASR-FFI.md)
- [x] Provide bounded [asynchronous recognition events](ASR.md#read-ordered-events-asynchronously) with retryable input pressure, terminal delivery and decoder failure propagation. [Tests](../crates/speech-asr/tests/events.rs)
- [x] Expose ordered partial, stable, replacement and end-of-utterance events through the SDK and JSONL CLI (`speech asr --file <wav>` or `speech asr --mic --language zh-Hans`). Preserve word join flags, timestamps and the raw transcript. Default recognition to `zh-Hans`, also offer `zh-Hant` and `en`, and start a new session on language change. Evaluate automatic language routing separately. [TinyASR language selection](https://github.com/dkaraush/tinyasr/blob/8bdecc4d2bdd3eb53f3c7961372f8b102ea86dd0/src/lib.rs#L89-L111) · [Model codes](https://github.com/dkaraush/tinyasr/blob/8bdecc4d2bdd3eb53f3c7961372f8b102ea86dd0/web/index.html#L278-L294)
- [x] Revision protocol: monotonic revisions with utterance/segment IDs, provisional replacement, append committed region, explicit document replacement; handle tinypar full Replace only before app-level submission or show a suggested replacement. Never silently modify already inserted external text. Unit-test duplicate/out-of-order events, pause, finish and cancel.
- [x] Combine explicit hotwords, scoped hints and approved context with bounded selection, score, expiry and provenance. Apply both fields in one graph update. Exercise common and technical terms and absent distractors at beam 1 and 4 with hints enabled and disabled. [SDK selection](ASR.md#select-hotwords-and-approved-context) · [Synthetic results](ASR-BENCH.md#technical-sample-results-2026-12-29)
- [x] Default to **Clean** using deterministic local punctuation, conservative disfluency removal, formatting and dictionary corrections. **Verbatim** preserves the spoken wording. **Compose** previews an explicit rewrite through a host-injected provider. Show a diff for acceptance and keep the original draft available if the user rejects the rewrite or the provider fails.
- [x] Provide an optional dictation layer for draft edits, conflict suggestions, accept, undo and redo. Exercise pause, resume, finish and cancel through the public session API. Keep raw recognition usable independently of the draft.
- [x] Accept a shared dictionary from the host. Each entry has a preferred spelling, aliases, ASR hints, TTS pronunciation hints, category and global or project scope. Use the applicable fields in recognition, Clean and synthesis. For example, “PyTorch” can have the alias “pytorch” and the spoken form “pie torch”. Test that project entries stay within scope and pronunciation hints never change displayed spelling.
- [ ] Benchmark TinyASR Chinese and English sessions against bilingual Zipformer/Paraformer from sherpa-onnx. Report results by language and by switches within a sentence. [sherpa-onnx Rust examples](https://github.com/k2-fsa/sherpa-onnx/blob/5050bf596f16ee971c104a585daa14a56cf32646/rust-api-examples/README.md)

## Acceptance
- Live stream never duplicates or loses committed words; end-of-session full replacement handled explicitly. Repeated start/stop/cancel/overload covered.
- Reproducible CER/WER, domain hotword recall and false insertions, partial stability (edit distance/revision counts), first partial latency, final latency and cleanup latency, RTF/peak RSS; preserve raw transcript for comparisons.
- Exercise a Chinese technical sentence with English terms through a headless caller. Change “React” to “React 19” mid-stream, then replay a full replacement that changes that span and a later untouched clause. Keep the edit, update the clause, emit a suggestion for the conflict and verify undo/redo. After submission, even a late full replacement must leave the submitted revision intact.
- Test Clean offline with a fixed dictionary. For example, with `rust → Rust`, the input “嗯，不要把 rust 的 timeout 改成 50 ms” must retain “不要”, “Rust”, “timeout” and “50 ms”. Check names, units, identifiers and negation across cases. Fall back to raw text on cleanup failure. A correction to submitted text requires explicit consent.

---

### 3.3 [M1] Cancellable streaming TTS and Chinese-English pronunciation tests

Tracking issue: [#6](https://github.com/CaiZongyuan/speech-runtime/issues/6)

## Source findings
[NeuTTS C ABI](https://github.com/neuphonic/neutts/blob/508ae30ef672c0c523365d1671fbbd29851ada4d/runtime/include/neutts.h) emits 24 kHz mono float PCM through `neutts_synthesize_stream` / `neutts_synthesize_stream_words`; return 0 in audio callback to stop. Calls on a model are serialized; callback text/audio data ownership is documented. Each call accepts complete UTF-8 text and is limited to ~30 s; do not misrepresent output streaming as infinite incremental input. [Chinese G2P](https://github.com/neuphonic/neutts/blob/508ae30ef672c0c523365d1671fbbd29851ada4d/runtime/src/runtime/text/src/frontend/zh_g2p.cpp) groups Han runs but splits non-Han runs into codepoints (except CRLF); JoinSink separates raw units. [Normalizer](https://github.com/neuphonic/neutts/blob/508ae30ef672c0c523365d1671fbbd29851ada4d/runtime/src/runtime/text/src/chinese/normalise.cpp) deliberately spells certain uppercase acronym runs. These explain likely frontend behavior, not proof that a model can synthesize fluent code-switching.

## Tasks
- [x] Native optional Mini 1 C ABI adapter with RAII handles, on-worker serialization, disabled telemetry and bounded callback lifetimes. The tested library reports ABI 2.0.1. Rebuilding the exact source pin remains a separate provenance check. [TTS](TTS.md)
- [x] Exercise file output, cancellation, initial model open and warm first PCM through 14 prompts. [CPU timing](TTS.md#local-cpu-timing-2026-12-29)
- [x] Integrate Mili-TTS Q8_0 and Yomi with three voices, host-supplied model bytes, source-aligned timings, bounded PCM and voice selection in the CLI, Python and desktop. [Windows verification](VALIDATION.md#mili-tts)
- [ ] Measure real playback through `speech tts --text ... --lang zh --voice ... --stream`, queue pressure, first audible sound and hardware tail after cutoff.
- [x] Streaming token→clause/segment buffer: sentence/phrase boundaries, abbreviations, decimals, code spans, max length/time budget, incremental text assembly and no repeated tokens. Synthesis chunks carry generation and segment IDs.
- [x] On cancellation, invalidate the generation immediately, reject stale chunks and request cooperative stop. Emit `Cancelled` once the final output owner confirms the cutoff. Offer a separate `wait_released()` for engine resources. Derive delivered history from render receipts and report estimated hardware latency. [ADR 0005](adr/0005-cancellation-and-engine-release.md)
- [x] Add bilingual pronunciation corpus with ordinary English words (hello, transformer), acronyms (API, GPU), mixed case (PyTorch, AlphaFold), numbers/units (5 mg/mL, v2.1), code identifiers and names. Separate cases intended to spell vs speak as words.
- [ ] Freeze T0 upstream. Compare T1 grouping Latin runs; T2 pronunciation lexicon and acronym classification; T3 language-aware G2P only if compatible with model symbols; T4 marked language spans/segment-level synthesis with cross-language continuity tests. Keep patches small, review upstream licenses and propose upstream issue/PR if verified. No model fine-tuning in first pass.
- [ ] Optional alternative multilingual TTS via sherpa-onnx; do not require it for baseline. Browser local NeuTTS is an explicit feasibility spike, not an advertised feature.

## Acceptance
- Stream 24 kHz PCM as chunks arrive. Segment long text or warn at the limit. Under queue pressure, verify immediate invalidation, one cutoff confirmation and zero further submissions from the cancelled generation after cutoff. Measure the hardware tail separately.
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
- [x] Fast path independent of the 320 ms ASR chunks. VAD or energy after AEC triggers a provisional pause. Use speech persistence and transcript evidence to distinguish a true interruption from a backchannel or cough. Bound the pause and resume from the render cursor on a false alarm.
- [ ] Baseline policy B0: endpoint from TinyASR EOU + silence fallback and explicit thresholds, interrupt from fast VAD + confirmation; define WAIT, PREFILL (off by default for B0), COMMIT/RESPOND, PAUSE, RESUME, CANCEL/BARGE_IN, BACKCHANNEL. Log decision reason, confidence if available and version. Do not assume ASR EOU equals conversation EOT.
- [ ] Orthogonal capture/turn/output states; unique generation and turn IDs. Capture remains live even when responder waits. Cancel generation and TTS concurrently, clear render buffer, reject stale tokens/PCM. Update context only with what was actually rendered plus explicit estimates/unknown.
- [x] Exercise `Responder` with an offline mock and an optional streaming HTTP adapter. Test deltas, completion, errors, cancellation and stale work. Keep provider execution outside the turn policy. [Controller tests](LIVE.md#verify-without-devices-or-models) · [Loopback test](VALIDATION.md#recognition-and-synthesis)
- [x] Expose recognition revisions, turn state, generated and rendered words, pause, resume and cancellation. Exercise the offline cascade and synthetic interruption through the CLI. [Word delivery](LIVE.md#match-generated-words-to-playback) · [Evidence](VALIDATION.md)
- [ ] Comparator adapters: Euphon VAD-R (model card reports dual input, 20 ms), DuplexTurn Nano (upstream example 40 ms aligned user/agent frames). Pin exact ONNX graphs and runtime/thresholds; separate mono EOT from true two-channel barge/backchannel models. Explicitly verify supported heads, state inputs/outputs, actual playback flags, latency, and Chinese generalization. Call models continuously when required for state; disabling must not drop history silently.

## Acceptance
- User can interrupt while speaker plays and ASR runs; no feedback self-turn on controlled echo-only tests; backchannel/hesitation cases do not indiscriminately cancel. Under mixed noise, document errors rather than overclaim.
- Replay with mock responder deterministically exercises silence, user continuation, overlap, cancel race, late token/chunk, device error, responder failure and stop/resume. All queues bounded; 60-minute soak on named devices with no sustained growth.
- Report false cutoff vs endpoint wait, interruption P/R, false interruption/backchannel rate, speech onset→pause and onset→stop, EOT→first audible reply, CPU/RSS and p50/p95. Use live play sessions in addition to replay.
- The **≤150 ms** target runs from annotated user speech onset to the first render block silenced by the fast pause. Record the cancellation decision and final stop separately. For a backchannel, record the false pause and time to resume. Report device buffering and its timing uncertainty alongside the render measurements.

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
- [ ] Record request admission policy, session and generation IDs, admission result, queue depth, invalidation, output cutoff acknowledgement, engine release and unload outcome. Replay both orders of cutoff confirmation and engine release. Keep the ≤150 ms fast-pause target tied to the first silenced render block.
- [ ] Versioned JSONL events, monotonic timestamps/sample indices, session/turn/utterance/segment/generation IDs, actual capture/render PCM references (audio optional), sample rates, revisions and commit/replace, VAD/EOU/turn probabilities, chosen action & reason, responder delta, TTS generated and playback cursor, pause/cancel, queue depth, errors/discontinuity.
- [ ] Run manifest with repository commit, package lock, model and dataset revisions/checksums, hardware/OS, SIMD/backend, thread counts, config/seed, cold/warm state, real-time vs offline mode. Artifact schema: metrics.json, per-case JSONL, trace.jsonl, summary.md, optional consented audio.
- [ ] Replay virtual clock uses only observations available at that time (no look-ahead); deterministic mock responder and recorded PCM order; separate event-level replay from raw audio end-to-end replay. Simulate jitter, queue backpressure, echo, pause/resume, failures. Test ordering, version, loss and equality of expected policy actions.
- [x] CLI commands [with examples](EVALUATION.md): `speech bench asr|tts|duplex --manifest ...`, `speech replay --trace ... --policy ...`, `speech compare --baseline ... --candidate ...`. Stable exit codes and machine-readable outputs.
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

The mobile SDK exposes timestamped PCM and streaming ASR through [Android JNI](ANDROID.md) and [Swift](IOS.md). OnePlus PHK110 tests cover native recognition and Java PCM. Java recognition ran on an Android 16 emulator. Model-free Swift tests ran on an iOS 18.5 simulator. Physical iPhone and audio-route validation are pending. [Platform evidence](VALIDATION.md#android)

Tracking issue: [#2](https://github.com/CaiZongyuan/speech-runtime/issues/2)

## Tasks
- [ ] Define capability matrix (native ASR/TTS/duplex; web-local engine, web-connected engine, global input, AEC, threading). Test real Windows/macOS/Linux x64/arm64 where available; record OS/CPU/backend. Release no unverified claims. Pin native dependencies.
- [ ] **P0 Rust SDK** is the primary integration path. **P1 C ABI** design begins in M0, a C caller validates it in M1 and M5 stabilizes the version handshake, opaque handles, ownership, errors and cancellation. Keep the SDK ABI independent of engine-specific C interfaces.
- [ ] **P1 WASM and TypeScript/Node.js** bindings follow the Rust contract. **P2 Python, Swift and Kotlin/JNI** wrappers follow as needed. Test mobile interruptions, route changes, microphone permissions, memory pressure, thermal behavior and lifecycle. Background capture requires platform-compliant user consent.
- [ ] Browser-local ASR + turn spike: core compiles wasm32; AudioWorklet captures/renders, worker runs TinyASR WASM and optional ONNX Runtime Web. SharedArrayBuffer with COOP/COEP where allowed; transferable-message fallback; HTTPS/user gesture; smaller single-thread path and memory budget. Explicit echo handling via browser media constraints vs APM; avoid double AEC. Test Safari/Chromium/Firefox rather than assume parity.
- [ ] NeuTTS browser feasibility: C++/ggml compile and text frontend data/ICU, filesystem/mmap replacement, WASM SIMD/thread memory, gated weights/voices, PCM streaming and cancel. If not viable, provide explicit local/remote service adapter with opt-in or alternate WASM TTS (sherpa-onnx); measure actual performance and annotate limitations. Browser ASR alone may ship first.
- [ ] Desktop dictation host: local editor before global shortcut/clipboard/OS text injection; restore clipboard only if unchanged, require user-confirmed target, never insert into protected fields, handle Wayland constraints. Android IME composing/commit; iOS host app first because custom keyboards cannot directly dictate via microphone. Browser only edits authorized page input by default.
- [ ] Publish optional bindings/demo packages and channel-specific checks (native crates/FFI artifacts/WASM). Core remains no inference engine compiled by default unless explicitly chosen, no remote host required.
- [ ] **Distribution review** — Include the [project MIT license](../LICENSE) and applicable notices for each build. Check NSH, TinyASR (GPL-3.0-or-later and app-store exception), NeuTTS Open License 1.1, ONNX and other selected dependencies at the exact revisions used. Review weights, voices and datasets separately. Gated downloads require explicit user action.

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
| ASR first partial p95 | Annotated speech onset → first non-empty provisional event at the SDK boundary. Report host display latency separately, retaining the ≤500 ms first-display goal when a display is present. |
| ASR final | end of utterance → final model/application text; report p50/p95 and revision count |
| ASR RTF | compute wall time / duration on a documented offline stream; target ≤0.2 for chosen CPU device, report real-time queue latency separately |
| TTS TTFA | request → first PCM generated; warm-engine target ≤100 ms; also report request → actually audible (output buffering) |
| Barge-in pause/stop | annotated interruption onset → render pause, target ≤150 ms. Report final stop latency and false pause rate separately. |
| EOT delay | true endpoint → decision; compare at constrained false-cutoff rate (e.g. 5%, as appropriate) |
| End-to-end response | user true endpoint → first audible answer; decompose decision, responder TTFT, segmenting, generation, output buffer |
| Quality | CER/WER with fixed normalization; domain term recall/precision; content preservation; pronunciation and naturalness human panel |
| Resource | process/thread CPU, RSS, cold/warm load, energy if available, underruns & high-water, 60-minute session with no sustained queue growth |

Report per-language/category, P50/P95/P99, counts, errors and hardware; not only aggregate throughput. Compare matching model variants, sample rates and test conditions. Use recorded double-talk + on-device live trials; use benchmark performance budgets rather than measuring from an upstream marketing chart.

## 5. Delivery plan

### First integration and parallel work

The shared [weight-free cancellation case](CORE.md#first-conformance-case) anchors #7 and #5. The following changes have independent acceptance criteria.

| Change | Depends on | Acceptance evidence |
| --- | --- | --- |
| M0 · #7 portable types and #5 event envelope | Initial workspace | Public Rust fixture with a fake sink, clock and engine. Native tests and wasm32 core build. |
| M0 · #5 trace and CLI replay | Event envelope | Versioned JSONL and run manifest. Compare original and replayed actions, receipt counts and rejected stale data. |
| M0 · #7 host PCM and managed audio | Frame and clock types | Bounded capture and output tests, explicit loss, device recovery and real microphone → WAV → speaker run. |
| M0 · #7 registry and extension traits | Session and error types | External fake adapter, isolation, failed-load retry, bounded admission, cancellation and shared-model unloading. Run the [lifecycle cases](CORE.md#lifecycle-regression-cases). |
| M0 · #2 C boundary design | Rust ownership and event contracts | Document handle and buffer lifetimes, version checks, `Busy`, `InUse`, cutoff acknowledgement and the independent release wait. |
| M1 · #3 ASR and #6 TTS | M0 audio, registry and trace | Independent Rust callers and CLI runs for each pinned engine. Verify the low-level and managed paths separately. |
| M1 · #2 C compatibility probe | C boundary design and shared fixture | Compile a small C caller, exercise create, push, drain, cancel and release, and compare the fixture outcome with Rust. |

| Start condition | Work that can proceed together | Evidence to advance |
| --- | --- | --- |
| Shared event fixture merged | M0 · #7 device I/O and model manifest, #5 JSONL recording and replay, #2 platform probes | Fixture replay and fault tests, desktop and wasm32 core CI, plus a real microphone → WAV → speaker run with queue statistics |
| M0 audio and event contracts usable | M1 · #3 TinyASR and dictation SDK plus #6 upstream NeuTTS (T0) in separate worktrees. Drive each through the public Rust API and CLI. | File and mic ASR with revision and submission tests. Streaming PCM, real playback and cancellation under pressure. Record each path’s trace and machine configuration. |
| Both live paths pass | M2 · #4 integrate AEC, the offline mock responder and duplex controls. | Reproducible mock replay plus live echo, interruption, resumption and 60-minute soak results. Add an optional streaming LLM after the mock path passes. |
| Measured cascade available | M3 · #5 include consented Chinese and mixed-language fixtures. Freeze B0, evaluator, splits and run manifests. | A clean checkout reproduces the three benchmark reports. Retain the frozen rollback path. |
| B0 and evaluator frozen | M4 · #8 test isolated candidates on dev cases, starting with ASR, pronunciation, turn policy and then scheduling | Independent held-out review, live listening where needed and reproducible negative results |
| Target-specific tests and rights review complete | M5 · #2 package each validated combination | Device matrix, MIT license, dependency and asset notices |

### Windows feasibility checks

The reference machine runs Windows 11 x64 with a Core i7-12700H, 32 GiB RAM, CPU inference and WASAPI. GPU acceleration remains a separate evaluation. [Current measurements](VALIDATION.md)

- **Audio** — Measure capture and render separately. WASAPI estimates playback time from buffering. Log queue starvation directly and label estimated times in the trace. [CPAL timing](https://github.com/RustAudio/cpal/blob/371bcadeaae13d0f8f05a78da10f324c745fa83c/src/host/wasapi/stream.rs#L1092)
- **Echo cancellation** — The current desktop build uses the Rust port Sonora 0.3.0. Its synthetic 10 ms loopback test passes. Actual speaker leakage, device changes and double-talk remain to be measured. [DSP setup](AUDIO.md#echo-cancellation-on-a-dsp-worker)
- **Synthesis** — The upstream top-level build can skip Mini 1 when Clang is missing. Probe `runtime/` directly with `-T ClangCL -DNEUTTS_SHARED=ON -DNEUTTS_TELEMETRY_DEFAULT=-1` and call `neutts_version()` from the DLL before loading weights. [Top-level check](https://github.com/neuphonic/neutts/blob/508ae30ef672c0c523365d1671fbbd29851ada4d/CMakeLists.txt#L38) · [Runtime requirements](https://github.com/neuphonic/neutts/blob/508ae30ef672c0c523365d1671fbbd29851ada4d/runtime/CMakeLists.txt#L73)

### Development and demo hosts

The desktop and Web demos are optional clients of the SDK. Scope each demo to a runtime capability under test. Report demo results independently and reproduce runtime defects at the SDK boundary. Use English, Simplified Chinese and Traditional Chinese UI strings from the first demo, following the OS locale with a manual override. Remember the last recognition choice locally and keep UI, recognition and synthesis languages independent.

The Web demo exercises the WASM bindings, Worker and AudioWorklet path. Test microphone consent, local ASR and cancellation in the browser. The Windows WebView uses native Rust inference, so its results count as native integration evidence. [Platform checks](#37-m5-cross-platform-sdks-browsermobile-feasibility-and-redistribution-review)

#### Desktop reference app

The Windows app will use **Longbridge Native Shell (NSH) + WebView2**. The NSH host embeds the Rust speech SDK in its process. Rust owns capture, playback, PCM buffers, model sessions and cancellation. The WebView renders a local Vite build of React 19 with TypeScript, TanStack Router, Tailwind CSS and shadcn `--base ui-sdk`. Pin the frontend packages and CLI when scaffolding. [ADR 0002](adr/0002-native-shell-desktop-host.md) · [shadcn CLI support](https://github.com/shadcn-ui/ui/blob/00d00f6a6c64c5854dcfa5be1351d9f00c57383c/packages/shadcn/CHANGELOG.md#4240) · [UI SDK](https://ui-sdk.dev/docs)

Pin NSH to `152dd3098499afd415371adbff4e603ac2efea47` for the first integration. Register `app-assets://app/` on the first WebView and serve the bundled entry point for application routes. Verify offline launch and reloading a nested route. The v0.11.1 tag documents subresource loading only. [Bundled pages](https://github.com/longbridge/nsh/blob/152dd3098499afd415371adbff4e603ac2efea47/website/docs/web-view-and-video.md#L365-L402) · [Tagged documentation](https://github.com/longbridge/nsh/blob/9b9260cd8ce04e797729e424c6188f79715bce85/website/docs/web-view-and-video.md#L311-L362)

Use the NSH message bridge for validated commands and versioned events. The UI receives transcript revisions, rate-limited levels, render progress, errors and cancellation status. Keep PCM in Rust. Exercise slow UI consumption, late events after cancellation and quitting during capture or playback. Stop sessions before process exit on Windows. [Message bridge](https://github.com/longbridge/nsh/blob/152dd3098499afd415371adbff4e603ac2efea47/website/docs/web-view-and-video.md#L206) · [Windows lifecycle](https://github.com/longbridge/nsh/blob/152dd3098499afd415371adbff4e603ac2efea47/website/docs/windows.md#L154-L161)

#### Demo coverage

| Area | First usable workflow | Later capabilities |
| --- | --- | --- |
| Playground | Dictation, Clean preview, protected edits, review, submission and draft playback. [Realtime](DESKTOP.md#realtime) uses the shared M2 worker for local echo, fixed or streamed replies. | Physical interruption, echo and output latency measurements |
| Library | Models and Dictionary for dictation | Voices for synthesis |
| Developer | Live events, [turn timing and request context](LIVE.md#timing-a-reply), observed reasoning, cancellation and optional completed-turn history. [LiveKit comparison](LIVEKIT.md) | Benchmarks and Replay using the same artifacts as the CLI |
| Settings | Audio devices, opt-in shortcuts and [Claude Code, Codex and Pi model configuration](DESKTOP.md#model-settings) | Live service and hardware validation |

The editor demonstrates provisional and stable ranges, raw and cleaned text, pause, resume, undo/redo and manual submission. Users can explicitly add corrections to the dictionary. Project terms, Markdown and code identifiers are possible later import sources.

After the editor, test **Windows push-to-talk** as a separate adapter. Holding a configurable shortcut selects the current destination, starts capture and shows a floating waveform and provisional text. Release finishes recognition and cleanup, then inserts once if the original field is still focused, editable and unprotected. A focus change keeps the draft for review. Escape cancels the attempt. Compose always requires preview and confirmation. [Submission rule](adr/0001-separate-recognition-from-submission.md)

NSH reports a global shortcut press once through `WM_HOTKEY`. The Windows adapter must also detect release while another application has focus. Test key release order, missed release on screen lock, overlay focus, target changes, protected fields, cancellation, clipboard changes and late replacements on Windows. [NSH shortcut implementation](https://github.com/longbridge/nsh/blob/152dd3098499afd415371adbff4e603ac2efea47/crates/nsh-platform-windows/src/global_shortcut.rs#L1-L14)

Use the ElevenLabs Playground as a visual reference. Give the document most of the space, place device and voice settings beside it, and use a compact transport with a live waveform. Show provisional words in a distinct style, highlight playback from render receipts and expose the event trace on demand. The waveform consumes levels from the active capture session so opening a view cannot start another microphone stream. [Playground](https://elevenlabs.io/docs/eleven-creative/playground/text-to-speech) · [Waveform source](https://github.com/elevenlabs/ui/blob/ab51fc716103525ec3746b4ec70cd868aae3a34c/apps/www/registry/elevenlabs-ui/ui/live-waveform.tsx#L255)

### Local development

Keep upstream source snapshots under `.references/` and parallel branches under `.worktrees/` in the main checkout. Both directories are ignored. Match the source commits in section 3 and the desktop app plan. Sparse checkouts are for reading. Build adapters from their pinned manifests so a clean checkout can reproduce them. On a fresh checkout, this PowerShell example uses Git 2.54 to fetch TinyASR source files.

```powershell
git clone --revision=8bdecc4d2bdd3eb53f3c7961372f8b102ea86dd0 --depth=1 --filter=blob:none --no-checkout https://github.com/dkaraush/tinyasr.git .references/tinyasr
git -C .references/tinyasr sparse-checkout set --no-cone '*.md' 'LICENSE*' '*.toml' '*.rs' '*.h'
git -C .references/tinyasr read-tree -mu HEAD
git -C .references/tinyasr rev-parse HEAD
```

Use [huacnlee/cargo](https://huacnlee.github.io/cargo/) for local Rust development across worktrees. On Windows x64, extract the verified [v0.103.0-6 MSVC archive](https://github.com/huacnlee/cargo/releases/tag/v0.103.0-6) into `local-data/tools/huacnlee-cargo/0.103.0-6/` in the main checkout. The ZIP SHA-256 is `e96d8cd6e8a645958285b177d366fc4d23904552387fa59f13eb9e7da36509fd`. Activate it in the current PowerShell session from any linked worktree.

```powershell
$speechRoot = Split-Path -Parent (git rev-parse --path-format=absolute --git-common-dir)
$speechBin = Join-Path $speechRoot 'local-data/tools/huacnlee-cargo/0.103.0-6'
$env:CARGO_FORK_AUTO_UPDATE = '0'
$env:Path = "$speechBin;$env:Path"
cargo -Vv
rustc -Vv
```

The fork shares intermediate build output and ignores `--target-dir`. Keep traces and benchmark runs under each worktree’s `runs/`. CI, formal benchmarks (including B0) and releases use official Rust/Cargo 1.98.0. Invoke it through `rustup run 1.98.0 cargo` after installing the pinned toolchain. Record `cargo -Vv` and `rustc -Vv` from the selected toolchain in every run manifest. [Build behavior](https://github.com/huacnlee/cargo/blob/v0.103.0-6/README.md#what-changes)

Once the common contracts land on `main`, create only the branches being worked on. For example, start these two lanes from the main checkout.

```powershell
git worktree add -b feat/3-asr .worktrees/3-asr main
git worktree add -b feat/6-tts .worktrees/6-tts main
git worktree list
```

## 6. Reproducibility, security and upstream policy

Hosts persist the dictionary, model settings and preferences locally. Keep unsent drafts in the current session. Local dictation history starts disabled. Default diagnostics contain anonymous local performance counters. Saving raw audio, enabling text history and recording full debug traces each require a separate explicit choice. Cloud sync is deferred. Reproducible tests use synthetic or authorized inputs with versioned manifests.

Use fixed dependency lockfiles, model/data checksums and explicit config. Public reports contain aggregated metrics and licensed fixtures, not sensitive raw transcripts. Do not upload raw audio or send context to cloud models without opt-in; explicitly disable upstream telemetry when possible. Keep credentials in host secrets; no credentials/audio/weights in version control. No activation of microphone on page load. Voices require authorization; no voice-cloning workflow in the initial product.

Speech Runtime’s own code and documentation use the [MIT license](../LICENSE). Link upstream commits in issue bodies and lock model revisions and weight checksums independently. Review each distribution combination under section 3.7.

The English plan is canonical; update the Chinese version when changing decisions or milestones. Document uncertainty and negative experiments rather than making speculative capabilities look implemented.
