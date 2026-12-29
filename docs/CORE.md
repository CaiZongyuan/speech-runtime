# Speech Runtime Core SDK v0.1

[简体中文](CORE.zh-CN.md) · [Engineering plan](PLAN.md) · [Glossary](../GLOSSARY.md)

**v0.1 development contract.** `speech-runtime` exposes `HostAudioStream`, `Transcript`, `Scheduler`, `Ticket`, `models::ModelRegistry`, `asr`, `dictation`, `tts`, `duplex`, `responder` and `reply`. Rust callers use ordered batches and callback sinks. The optional `async-events` feature adds a bounded [ASR event reader](ASR.md#read-ordered-events-asynchronously). [Build and verify](../README.md#run-the-m0-checks) · [Validation](VALIDATION.md)

## Two ways to supply audio

| Path | Caller responsibilities | Runtime responsibilities |
| --- | --- | --- |
| Host-managed PCM | Supply timestamped capture blocks, consume generated PCM, enforce cancellation at the final output queue and report actual render progress | Accept audio, produce ordered events and PCM tagged by generation, and reconcile render receipts |
| Managed devices | Select devices, start a session, consume events and issue controls | Run a replaceable audio backend, map device clocks, convert formats and feed the same PCM and receipt interfaces |

In duplex mode the playback owner also supplies the time-aligned signal actually sent to the device, including silence and gain changes, for echo cancellation. A cursor alone cannot reconstruct that signal. When render feedback is unavailable, delivery remains unknown. Offline synthesis can return a complete audio file without claiming any playback. [ADR 0004](adr/0004-drive-the-core-with-timestamped-pcm.md)

Use `words::WordPlayback` with the generation ticket, word timings and accepted 24 kHz render receipts. Process the final submitted prefix before cutoff. Keep incomplete words out of confirmed dialogue history. [Word delivery and cancellation](LIVE.md#match-generated-words-to-playback)

## Execution and composition

- **Portable core.** Explicit observations, time and current state produce deterministic actions. Keep clock reads, I/O and execution scheduling in the caller. The core can run synchronously in a WASM build.
- **Engine adapters.** Bind third-party implementations through public Rust traits such as `AsrEngine`, `TtsEngine`, `VadEngine` and `Responder`. The application injects implementations at construction. Cargo features select optional dependencies. An external crate must be able to supply a test engine using only public contracts. v0.1 uses static linking for these extensions. A dynamic plugin ABI is deferred.
- **Runtime SDK.** Schedule workers with bounded resources. Offer synchronous driving and optional async event streams over the same state and event ordering. Tokio, a host executor or a browser Worker can drive the outer layer. Audio callbacks only move preallocated blocks and timing metadata.
- **Independent capabilities.** Expose ASR, TTS and duplex as independent session entry points. Allow callers to compose capture, playback, resampling, echo cancellation, VAD, endpoint and turn detection, transcript revision, normalization, pronunciation and segmentation. For example, a host with external ASR can feed its observations to the turn policy. Open each interface with its first tested consumer and keep related modules together.

## Engines, models and sessions

1. Query capabilities before opening a session. Report supported formats, languages, timing, cancellation support, model sharing and maximum concurrent calls per model.
2. A registry loads verified local assets on demand. Match the engine revision, asset hashes and load configuration before reuse. Bound resident models, memory, worker threads and concurrent sessions. A failed load must release reservations and leave a retryable state.
3. Each session owns its language, context, stream history, revisions and cancellation state. TinyASR can share a read-only model across sessions. NeuTTS serializes synthesis per model. Keep a model alive until all dependent sessions, voices and in-flight calls have released it. Close voices before their model. [TinyASR ownership](https://github.com/dkaraush/tinyasr/blob/8bdecc4d2bdd3eb53f3c7961372f8b102ea86dd0/src/lib.rs#L147-L155) · [NeuTTS contract](https://github.com/neuphonic/neutts/blob/508ae30ef672c0c523365d1671fbbd29851ada4d/runtime/include/neutts.h#L21-L22)

## Request lifecycle

### Cancellation and release

1. **Invalidate immediately.** `cancel()` targets a session and generation. Remove its queued work, invalidate its output, reject late tokens and PCM, and request cooperative engine shutdown. Keep duplex capture active. Repeated calls for the same generation are idempotent.
2. **Confirm the output cutoff.** The owner of the final output queue discards pending data for that generation and guards against further submissions. Emit `Cancelled` exactly once when the owner confirms the cutoff. For host-managed playback the host supplies this acknowledgement. For managed devices the backend supplies it. When work has never reached an external output queue, the runtime can confirm locally. Account for audio already submitted to hardware separately.
3. **Observe engine release independently.** Callers can use `wait_released()` to wait for the targeted engine call, callbacks and per-request resources to finish. A serialized engine can accept its next call only after the prior call exits. The shared model may stay loaded. Keep waits off the audio callback. [ADR 0005](adr/0005-cancellation-and-engine-release.md)

Record invalidation, output confirmation and engine release separately. An engine can return before the host confirms the cutoff. An output failure that prevents confirmation must surface as a fault. A delayed acknowledgement for A can only settle A, even after B starts.

### Admission on a shared model

Apply the configured policy per request, respecting the engine’s concurrency limit. Segments of one generation belong to the same request.

| Policy | Default use | When capacity is occupied |
| --- | --- | --- |
| `Reject` | Caller requires immediate execution | Return retryable `Busy` without admitting work. |
| `Queue` | Ordinary TTS | Wait in a bounded queue. A queued request can be cancelled before execution. A full queue returns `Busy`. |
| `Replace` | Real-time conversation | Supersede only older replies from the same session. Cancel them through the normal path. Wait for engine capacity if needed. Other sessions retain their work. |

Check capacity and admit a replacement atomically, accounting for any queued slot it would free. If the replacement cannot fit, return `Busy` and preserve the earlier request. A cancelled queued item frees its slot immediately and cannot start later.

### Model unloading

- `try_unload()` is the default. Unload an idle model immediately. Return `InUse` if sessions, pending work, voices or active calls still hold it. Preserve the current admission state so a retry cannot reopen a draining model.
- `unload_when_idle()` closes admission to new sessions for this model and lets existing sessions finish. Close dependent voices before unloading the model exactly once when the last dependency is released. Serialize session admission with the decision to drain so a racing session either acquires a valid reference or is refused.
- For immediate reclamation, the caller explicitly cancels affected work, waits for release and closes dependent sessions and voices before retrying unload. Model management runs outside the audio callback.

## Streaming API and events

| Operation | Required behavior |
| --- | --- |
| `create_session` | Validate capabilities and limits, assign a session ID and initialize isolated state. |
| `push_audio` / `push_text` | Report what was accepted. Preserve input order, timestamp discontinuities and the caller’s ability to retry unaccepted data. Text enters a bounded segmenter before synthesis. |
| `try_next_event` / async `next_event` | Distinguish an empty queue from a completed stream. Drain events in session order. Async consumers observe the same logical sequence. |
| `report_render` | Match session, generation, segment and sample range. Advance delivered history once for actual output. Flag gaps and reject duplicate advancement. |
| `finish` | End input, drain accepted work and publish final revisions or generated audio. Track playback completion separately. |
| `cancel` | Invalidate the generation immediately. The final output owner confirms the cutoff through the [cancellation protocol](#cancellation-and-release). |
| `wait_released` | Wait for the target’s engine resources to be released independently of output confirmation. |
| `close` | Stop outstanding work and release owned buffers and handles when workers and callbacks are finished. |

An audio block identifies its clock domain, rate, channels, sample format, first frame, frame count, monotonic timestamp and discontinuity. Frame offsets count time positions across all channels. For borrowed input the caller can reuse memory when the call returns. Asynchronous retention requires owned storage or an explicit lease. Copy borrowed engine data into bounded storage before its validity ends. [NeuTTS callbacks](https://github.com/neuphonic/neutts/blob/508ae30ef672c0c523365d1671fbbd29851ada4d/runtime/include/neutts.h#L146-L165)

Each event carries a schema version, session ID, sequence, source time, time first observable by the consumer, typed payload and relevant utterance, turn, generation, segment or revision IDs. Distinguish recognition updates (`Partial`, `Commit`, `ReplaceDraft`), turn decisions, text deltas, generated audio and words, render receipts, cancellation and faults. Raw recognition revisions and application submission remain separate. [ADR 0001](adr/0001-separate-recognition-from-submission.md)

| Error family | Caller-visible recovery |
| --- | --- |
| Invalid input, unsupported capability or invalid state | Explain the rejected operation and preserve accepted state. |
| Admission or unload conflict | `Busy` means the request was refused and can be retried. `InUse` means an unload attempt found live dependencies. |
| Stream pressure or resource limit | Report pressure and the unaccepted input. A live source that loses audio reports the missing range as a discontinuity. |
| Stale generation or duplicate receipt | Reject stale output, preserve the current cursor and expose the reason in diagnostics. |
| Device, model or engine failure | Identify the affected scope, whether retry is possible and any continuity loss. End failed work explicitly. |

## Binding boundary

Rust is the primary API. Design the SDK’s C ABI in M0 and validate a small subset in M1. Use opaque handles, fixed-width status codes, explicit buffer lengths and an ABI version check. Document which party releases each handle and how long returned event data remains valid. Keep Rust panics inside the FFI boundary. The C caller must be able to observe an empty event queue, a completed stream and an error as distinct outcomes.

Validate the C caller against the Rust fixture and test incompatible versions, invalid arguments and cancellation with outstanding buffers. Preserve distinct `Busy` and `InUse` statuses, output acknowledgement and the independent release wait. Stabilization and distributable artifacts follow in M5. WASM and TypeScript/Node.js are also P1 integration targets. Python, Swift and Kotlin/JNI are P2. Engine-specific C APIs remain private to their adapters.

## Live, Offline and Replay

| Mode | Clock and inputs | Evidence |
| --- | --- | --- |
| Live | Monotonic time, device clocks or live host PCM | Actual capture and render timing, loss, queue pressure and measured hardware latency |
| Offline | Files or PCM with sample-derived time | Recognition, generated audio, word timings and compute time measured separately |
| Replay | Virtual clock, ordered observations and optional authorized PCM | Deterministic policy actions using observation availability time, with sequence as the tie-breaker |

### First conformance case

Use synthetic 24 kHz mono output, a fake sink and a serialized engine with one waiting slot. Each block lasts 10 ms (240 frames). These are expected fixture values.

| Step | Stimulus | Expected observation |
| --- | --- | --- |
| 1 | Queue two blocks for A and render only its first block. | A has 240 rendered frames and 240 pending. |
| 2 | Cancel A twice before the next block. Delay the engine’s return and let the fake sink confirm the cutoff. | Discard A’s pending block once. Emit one `Cancelled` on confirmation. A stays at 240 rendered frames while its release wait is pending. |
| 3 | Admit B. Deliver a late token and PCM block for A, then let A’s engine call return. | Reject both late inputs. A’s release wait completes. B can now run on the serialized model. |
| 4 | Render B’s first block and repeat its receipt. | B advances exactly 240 frames. A contributes zero frames after the output cutoff. |
| 5 | Replay with the same observation times. | The ordered actions and render counts match, including the stale data rejection. |

Drive the case through an external Rust consumer and CLI in M0. In M1 run the same case from a minimal C program. For the managed path, add real device tests and separately measure samples already buffered by hardware at cancellation. [Implementation sequence](PLAN.md#first-integration-and-parallel-work)

### Lifecycle regression cases

Use a fake model with one execution slot and one waiting slot. Run each case independently.

| Case | Expected result |
| --- | --- |
| A’s engine exits before its host confirms cancellation. | The release wait completes. `Cancelled` arrives only with A’s acknowledgement and is emitted once even if the acknowledgement repeats. |
| A is running. Submit B with `Reject`, then retry with `Queue`. Submit C with `Queue` and cancel B. | The first B and first C attempts return `Busy`. B never runs. A retry of C takes the freed slot. |
| Session X is running A. Session Y queues B. Y replaces B with C. | Only B is cancelled. A continues. C runs when A releases the engine. |
| X is running A and Y has the only waiting slot. X tries to replace A. | The replacement returns `Busy`. A and Y’s request are preserved. |
| Two sessions share a model. Try immediate unload, then request deferred unload. | Immediate unload returns `InUse`. Deferred unload rejects new sessions. Closing one session preserves the other. Final release unloads the model exactly once. |
