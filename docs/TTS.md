# Streaming TTS and the NeuTTS Mini 1 baseline

[Issue #6](https://github.com/CaiZongyuan/speech-runtime/issues/6) · [SDK lifecycle](CORE.md#request-lifecycle) · [Listening cases](../benchmarks/tts/listening-v1.tsv)

`speech-tts` supplies a portable text segmenter and a synchronous `TtsEngine` interface. The `neutts` feature loads a native library on a worker. The optional [`mili` feature](MILI.md) runs Mandarin synthesis in Rust with three local voices. The caller supplies the clock, a cancellation predicate, admission policy, bounded output storage and render receipts. The crate opens no audio devices.

## Reproduce the headless checks

Run from the workspace root using the [local Rust setup](PLAN.md#local-development).

```sh
cargo test --locked -p speech-tts
cargo test --locked -p speech-tts --features neutts
cargo clippy --locked -p speech-tts --all-targets --all-features -- -D warnings
cargo build --locked -p speech-tts --target wasm32-unknown-unknown
```

The default checks use an [external Rust engine](../crates/speech-tts/tests/external_engine.rs), a virtual clock and every two-part token split in the [segmentation fixtures](../crates/speech-tts/tests/segment.rs). With `neutts` on desktop, the [ABI test](../crates/speech-tts/tests/native.rs) builds a temporary [C mock](../crates/speech-tts/tests/mock.c) using Visual Studio C tools on MSVC or `cc` on Linux and macOS. It checks telemetry, ownership on failed opens, callback lifetime, errors, panic containment, late data, truncation and cleanup. The default WASM build includes the portable interfaces. Enable `mili` to compile the Rust engine for WASM with host-supplied model bytes.

## Drive a generation

1. Create one `Segmenter` per request. Feed append-only UTF-8 deltas with `push(delta, now_ms)`. A rejected delta leaves the buffer and clock intact. Split deltas larger than 64 KiB at UTF-8 boundaries. Discard late deltas when their ticket is cancelled.
2. Pass an empty delta on a timer. The default policy flushes after 500 ms from the oldest pending input. `Segmenter::new(max_chars, max_wait_ms)` configures the limits. The default length is 96 Unicode scalars and the largest configurable value is 600. A length split prefers whitespace or the start of a code span. Hard limits can split a long identifier or an open code block. The delimiter state survives the split.
3. The segmenter trims edge whitespace. Only fragments containing Unicode letters or numbers get segment IDs. Punctuation, emoji and backticks inside those segments are preserved. This avoids submitting standalone delimiters to NeuTTS. The segmenter protects matching backtick runs, including fenced blocks. ASCII periods, commas and colons use one character of lookahead for abbreviations, initials, identifiers, decimals, grouped numbers and times. These are heuristics. A sentence ending in an abbreviation can stay joined to the next one. Call `finish()` once at end of input to collect the tail. The live conversation path uses a [shorter initial wait](LIVE.md#timing-a-reply).
4. Pass complete segments to `synthesize` serially, keeping one `RequestId` and using each `Segment.id`. The [local consumer](../crates/speech-tts/tests/local_neutts.rs) demonstrates the callback API. A scheduler worker passes `&|| ticket.is_cancelled()` as the predicate. Route each event by session, generation and segment. Validate the ticket again at the final sink. A full queue can return `TtsError::Backpressure`, which ends the call. A caller implementing a bounded wait must continue checking cancellation while waiting.
5. Each `PcmChunk` owns mono `f32` samples at 24,000 Hz. `first_frame` starts at zero per segment. `GeneratedWord` uses zero-based indices and segment-relative seconds. A word can arrive before its last PCM frame. The native adapter clamps negative start-time rounding within half a sample to zero and rejects invalid timings. Derive delivered speech only from actual render receipts on the corresponding sample clock. Delivery remains unknown for a file or headless run.

Invalidation, output cutoff and engine release have independent timing. Cancellation suppresses later events and returns zero from the next native audio callback. The word callback returns void, so any failure there is latched until the next audio callback or the end of the call. A worker receiving `TtsError::Cancelled` must still let the final output owner discard queued data and acknowledge the cutoff. Release the scheduler slot after the call returns. [Cancellation protocol](adr/0005-cancellation-and-engine-release.md)

## Native installation and private smoke test

The T0 source pin is [neuphonic/neutts at 508ae30ef672c0c523365d1671fbbd29851ada4d](https://github.com/neuphonic/neutts/tree/508ae30ef672c0c523365d1671fbbd29851ada4d/runtime), version `2.0.1`. For a source build, use a full checkout at that revision with its pinned ggml and ICU dependencies. From that checkout run the following commands. On Windows add `-T ClangCL` to the configure command. [Upstream prerequisites](https://github.com/neuphonic/neutts/blob/508ae30ef672c0c523365d1671fbbd29851ada4d/runtime/README.md#build)

```sh
git rev-parse HEAD
cmake -S runtime -B build -DNEUTTS_SHARED=ON -DNEUTTS_TELEMETRY_DEFAULT=-1 -DCMAKE_BUILD_TYPE=Release
cmake --build build --config Release
```

`NeuTts::probe` and `NeuTts::open` are unsafe because loading a file executes native code. Supply a trusted build and dependencies implementing the [pinned header](https://github.com/neuphonic/neutts/blob/508ae30ef672c0c523365d1671fbbd29851ada4d/runtime/include/neutts.h), including same-thread, non-overlapping callbacks. The loader checks the version and required exports. Verify the binary provenance and [asset hashes](MODELS.md) separately. The adapter sets `options.telemetry = 0` on every open. Use authorized, already installed model and voice assets.

| `NeuTtsConfig` field | Local smoke test variable | Value |
| --- | --- | --- |
| `library` | `TTS_LIBRARY` | Explicit shared library file |
| `backbone`, `decoder` | `TTS_BACKBONE`, `TTS_DECODER` | Respective Mini 1 GGUF files |
| `data_dir` | `TTS_DATA` | Frontend directory containing `base/acronyms.txt` |
| `voice` | `TTS_VOICE` | Existing authorized `.mtv` file |
| `transcript`, `voice_language` | `TTS_TRANSCRIPT`, `TTS_VOICE_LANGUAGE` | Exact recording transcript and language from the same voice metadata |
| `threads` | Fixed to 4 in the smoke test | Zero requests upstream defaults |

Open the model on its synthesis worker. The adapter owns one voice and its model, serializes calls by exclusive borrow and closes the voice before the model. Query `supports_language` for the synthesis language independently of the voice language. `normalise` copies the frontend string for an opt-in local trace. Ordinary errors carry a status and operation or a static reason. Keep transcripts and local asset paths out of logs.

For the Q8 Mini 1 release and stock `mei` voice, add `--verify-stock` to `tts`, `cascade` or `talk`. It checks the backbone, decoder, voice, adjacent `voices.json`, reference language and transcript, and eight frontend files. [Asset lock](../models/neutts-mini-1.toml) · [Voice sources](https://github.com/neuphonic/neutts/blob/508ae30ef672c0c523365d1671fbbd29851ada4d/neutts/voices/VOICES.md)

```sh
cargo run --locked -p speech-cli --features neutts -- tts --text "请说 hello 然后继续。" --lang zh --verify-stock --output target/reading.wav
```

After setting the table variables privately, run in PowerShell from the workspace root.

```powershell
$env:NEUTTS_TELEMETRY = '0'
$env:DO_NOT_TRACK = '1'
cargo test --locked -p speech-tts --features neutts --test local_neutts -- --ignored --nocapture
```

The smoke test cancels at the first PCM callback, restarts on the same model and streams all 14 corpus cases once with seed 42. It drops each chunk after checking continuity. It prints counts and timings only. NeuTTS retains a bounded result per call to expose `neutts_audio_cut_short`. A flagged result or a stream exceeding 30 seconds yields `TtsError::Truncated`. A rejected overlong request can also fail before the first callback. On failure account for any already delivered prefix and discard the incomplete queued result before retrying with shorter segments.

**Local evidence, 2026-12-29.** On Windows 11 x64, Core i7-12700H, Rust 1.98.0, the installed 2.0.1 library and an authorized stock voice passed the cancellation and restart smoke check. The 14 cases produced 727,680 frames in 85 chunks and 110 generated word timings. The installed binary reported the expected ABI version. Its exact source revision remains unverified. Device playback, hardware stop latency, perceptual quality and repeatable performance measurements remain open. Mobile and WASM builds are compilation evidence only.

## Measure one local development run

The [timing runner](../benchmarks/tts/run.py) drives the ignored Rust test above in one locked, offline release build. Use Python 3.11+ with the standard library, Git and the [local Rust setup](PLAN.md#local-development) at the repository root. The first command checks the calculations and privacy rules with synthetic inputs. The next two commands each run one pass using the private environment variables above. The runner disables telemetry for the child process.

```powershell
python3.13 -m unittest discover -s benchmarks/tts -v
python3.13 benchmarks/tts/run.py
python3.13 benchmarks/tts/run.py --out runs/tts-01 --cpu (Get-CimInstance Win32_Processor).Name.Trim() --backend CPU
```

By default the runner prints the initialization time and aggregate numbers only. `--out` opts into keeping text and measurements in a fresh directory under this checkout's ignored `runs/`. Use the actual CPU and backend on your machine. Omit `--backend` when unknown. The runner drops all PCM and keeps the reference transcript and asset paths out of the report.

| Measurement | Boundary |
| --- | --- |
| `init_ms` | One initial `NeuTts::open` in a fresh test process, including library, model and voice. The OS file cache may already be warm. |
| Warm cases | Cancel the first request on its first PCM callback. Exclude that request. Reuse the same engine with four threads and seed 42 for the 14 unchanged prompts in file order, one segment each. |
| `first_pcm_ms` and `synthesis_ms` | Start the monotonic timer just before `synthesize`, after the separate `normalise` inspection. Observe first PCM at the first Rust PCM callback and total time at return, including callback work. |
| `generated_ms` and `rtf` | Divide mono frames by 24,000 Hz and convert to milliseconds. Divide synthesis time by generated duration per case. Overall RTF divides the sums over completed cases. |
| p50 / p95 / p99 | Nearest rank `ceil(n × p / 100)` over completed warm cases for first PCM, synthesis time and per-case RTF. With 14 cases both upper percentiles select the maximum. Empty groups have null percentiles. |

The saved files use a local timing schema for development. [Independent evaluation](EVALUATION.md) and blinded listening require separate evidence.

- `cases.jsonl` pairs the original corpus fields and normalized input with generation and segment IDs, stream counts, timings and status. Failed or truncated cases retain observed prefixes and have null RTF. A failed case makes the command exit nonzero.
- `metrics.json` records the ABI version and source pin, run settings, initialization and summaries overall, by language and by category. It reports successful and failed counts. G2P, render and audible timing, hardware cutoff, underruns, concurrent ASR effects and perceptual quality remain unmeasured.
- `run.json` is written last. Check `success` and the report hashes. It records the checkout revision, test and runner hashes, toolchain, hardware and lockfile hashes. The dirty flag covers Cargo inputs, crates, the TTS benchmark and model manifest. The runner checks the SHA-256 of the UTF-8 corpus with LF line endings and hashes available local assets by role after synthesis. `stock_file_hashes_match` compares the [stock profile](../models/neutts-mini-1.toml) file hashes only. The installed library's source revision remains unknown. Keep the checkout and assets fixed for the run.

### Local CPU timing, 2026-12-29

Windows 11 x64 build 26300, Core i7-12700H, official Rust/Cargo 1.98.0, release build at `fefe73f3bc81211fbdf617f159ec7b6f21d5ab4a`. All 12 locked stock file hashes matched. The local DLL reported 2.0.1. The initial open took 138.462 ms. After the cancellation warmup, all 14 requests succeeded on the same engine. The 727,680 frames represented 30.320 s of generated audio in 1.415 s of synthesis work, duration-weighted RTF 0.0467.

| Warm sample | Count | First PCM p50 / p95 / p99 (ms) | Synthesis p50 / p95 / p99 (ms) |
| --- | ---: | ---: | ---: |
| Mandarin with technical terms | 10 | 25.38 / 30.00 / 30.00 | 103.32 / 132.71 / 132.71 |
| English | 4 | 24.77 / 30.40 / 30.40 | 78.64 / 118.37 / 118.37 |
| All | 14 | 25.38 / 30.40 / 30.40 | 100.54 / 132.71 / 132.71 |

The cases SHA-256 was `6f60e27b6045d835e4f0f239df1940639d83bb880da8ea25c507cecfcd38164c`. The metrics SHA-256 was `8c9a1a010de2b35ff20bd51d83cd243376ad85b93dcda732c3af3a7e7d773666`. The timing test drops PCM after delivery to the Rust callback. First audible sound and pronunciation quality require playback and human assessment.

## Listening and timing report

Use [listening-v1.tsv](../benchmarks/tts/listening-v1.tsv) as a development set of original prompts. The target column identifies the span to judge. `spell` requests separate letter names. `word` requests a lexical pronunciation. The remaining rows give an explicit intended reading for each technical term, name, unit or version. Keep the source text unchanged for T0.

1. Record the corpus SHA-256, runtime and engine commits, binary, weights, frontend and voice identifiers and hashes, voice metadata revision, OS, CPU, compute backend, thread count, seed, build flags and toolchain. Store permitted artifacts under an ignored run directory. Keep the same voice, seed and segmentation across comparable runs.
2. For each case record the case ID, condition, raw prompt, intended reading, language, segment IDs, `normalise` result and generated timings. Capture G2P separately if instrumented, otherwise mark it unavailable. Retain an authorized local audio reference and checksum only when permitted. Include failed and truncated cases.
3. For each blinded, randomized listening trial record the reviewer ID, case, target correctness, observed reading, prosody and voice continuity. Use 1–5 scales for prosody and continuity, from clearly disruptive to natural. Report counts and disagreement by language and category. Independent ASR may supplement listener judgments. Record negative results and retain T0. Grouping, lexicon, mixed G2P and language-span candidates require separate evidence.
4. For timing runs separate cold load, segmentation wait, request to first PCM, synthesis wall time divided by generated duration, and request to audible sound. Log cancellation request, cutoff acknowledgement, engine return, last actual render, hardware buffering uncertainty, underruns and queue peak. Report p50/p95/p99 and sample counts with and without concurrent ASR. Leave unobserved fields unknown.
