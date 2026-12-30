# Verification record · 2026-12-30

[Engineering plan](PLAN.md) · [中文计划](PLAN.zh-CN.md) · [Core SDK](CORE.md)

The runtime is in development. These observations identify the inputs, machines and boundaries exercised. The current fixed turn policy is a baseline candidate. A B0 freeze still needs independently reviewed data, acoustic measurements and listening results.

## Headless checks

From the repository root use Rust 1.98.0 and the [local development setup](PLAN.md#local-development). Linux desktop audio requires pkg-config and ALSA headers. Native engine integration tests are opt-in. Keep credentials, weights, voice data, recordings and transcript-bearing reports local.

```sh
cargo fmt --all --check
cargo clippy --locked --workspace --all-targets --all-features -- -D warnings
cargo test --locked --workspace --all-features
cargo run --locked -p speech-cli -- conformance
cargo run --locked -p speech-cli -- duplex --trace target/turns.jsonl
cargo run --locked -p speech-cli -- replay --trace target/turns.jsonl --policy fixed-vad-eou-v1
```

Use a fresh path for the trace. The deterministic duplex scenario contains 121 observations at 10 ms intervals. Its six decisions are reply, pause, backchannel, pause, interrupt and reply. The longer virtual-clock test covers 360,000 ticks and checks that every cycle retires its work. A real-time 60-minute microphone and speaker run is still required. [Duplex tests](../crates/speech-runtime/tests/duplex.rs) · [Live host](LIVE.md)

At `fefe73f` Windows passed 94 default workspace tests and 146 with all features and opt-in local engines (`cargo test --locked --workspace --all-features -- --include-ignored`). The [ASR](ASR.md) and [TTS](TTS.md) guides describe the required local inputs. Additional checks passed for 16 Python host tests, eight ASR producer tests, four TTS timing tests and nine Node tests. The SDK with `async-events,tinyasr` passed checks for wasm32 and all three ARM64 mobile targets.

## Realtime regression checks

Windows 11 x64, Core i7-12700H, local NeuTTS 2.0.1 with the verified Q8 stock assets. The CLI reproduced status 1 after the first segment of `好呀！！没问题。`. It also reproduced the failure with an emoji or Markdown separator alone between lines of otherwise valid speech. After excluding standalone symbol fragments, 24 synthetic prompts containing speech completed, including mixed English, numbers, Markdown and long Mandarin text. Symbols alone yield no synthesis work. [Segmentation fixtures](../crates/speech-tts/tests/segment.rs)

The no-punctuation timing probe held the text stream open and used an immediate fake synthesizer. On this host one baseline run reached the first PCM callback at 516 ms. The early live boundary reached it at 194 ms in the first rerun. This measures buffering with a synthetic producer. The stalled TCP, TLS and SSE loopback tests observed cancellation to reader exit in 25–29 ms in one integrated run. The microphone-to-speaker path and provider response times need separate measurements. [Monitor definitions](LIVE.md#timing-a-reply)

```sh
cargo test --locked -p speech-runtime --features live,http-responder --lib -- --include-ignored --nocapture
cargo test --locked -p speech-tts --test segment
cargo test --locked -p speech-cli --features engines,http-responder live::
```

## Recognition and synthesis

Windows 11 x64, Intel Core i7-12700H, 32 GiB RAM. The native TinyASR library was built from revision `8bdecc4d2bdd3eb53f3c7961372f8b102ea86dd0` with ABI 10. The installed Mini 1 DLL reported version 2.0.1, SHA-256 `33a324e76351ba5c9cb02845c2e643258ffbb0b50cb2caed4291dc997ed0d7bd`. Its precise source commit is unverified. Mini 1 used the [Q8 stock profile](../models/neutts-mini-1.toml) with four CPU threads and seed 42. The following are local integration checks with synthetic inputs.

- The Mandarin prompt below produced 101,760 mono frames at 24 kHz. TinyASR received 67,840 resampled frames at 16 kHz. Both `zh-Hans` and `zh-Hant` yielded the expected wording in the selected script. With the verified profile, the offline mock reply produced 36,480 frames. File output leaves render evidence unknown.
- A loopback HTTP server streamed scripted SSE deltas to `cascade` with the process proxy set to an unreachable address. Local recognition and synthesis completed with 32,640 generated frames. This covers the streaming transport with a scripted responder. [Responder options](LIVE.md#opt-in-to-a-hardware-run)
- The English round trip with the same Mandarin reference voice lost words. The prompt “This is a test of the local speech runtime.” yielded “This is a test of the list...”. This test alone cannot isolate recognition from synthesis errors.
- An independent evaluator scored a release CLI on 40 LibriSpeech dev-clean clips. CER was 7.34%, WER 19.94%, and session RTF 0.4133 against a 0.2 target. All five re-scored artifacts matched byte for byte. Dataset overlap with training is unknown. [Procedure, pins and definitions](ASR-BENCH.md)
- Four development runs used the same 14 synthetic technical clips and fixed labels. With beam 4 and hints, the recognizer recovered 10 of 11 target terms with zero insertions in 129 absent-term opportunities. All four runs reproduced their reports on re-score. [Technical sample](ASR-BENCH.md#technical-sample-results-2026-12-29)
- The NeuTTS callback cancellation test restarted synthesis on the same model and processed all 14 bilingual prompts. Warm first PCM took 25.38 ms at p50 and 30.40 ms at p95. Human pronunciation, prosody and voice-continuity ratings are pending. [Timing and listening procedure](TTS.md#local-cpu-timing-2026-12-29)

After configuring the trusted [ASR library and assets](ASR.md) and [NeuTTS environment variables](TTS.md), use a fresh output file for each run.

```sh
cargo build --locked -p speech-cli --features engines
target/debug/speech tts --text "欢迎使用本地语音识别。今天我们测试语音合成。" --lang zh --verify-stock --output target/mandarin.wav
target/debug/speech asr --file target/mandarin.wav --language zh-Hant
target/debug/speech cascade --file target/mandarin.wav --language zh-Hans --lang zh --verify-stock --reply "好的，已经收到。" --output target/reply.wav
```

## Mili-TTS

The [Mili setup](MILI.md) was exercised on Windows 11 x64, Core i7-12700H, Rust 1.98.0, huacnlee/cargo 0.103.0-6, optimized CLI, seed 42, one synthesis worker. A fresh fetch and a cache-only retry verified the four Q8_0 files against [the pinned lock](../models/mili-tts.toml). Each row used a fresh CLI process for the same text, `你好，欢迎使用本地语音合成。今天的天气很好，我们去公园散步吧。` OS file caches could already be warm. First PCM starts after model loading and includes the first phrase's synthesis. These are single-run development observations.

| Voice | Load (ms) | First PCM (ms) | Generated frames | PCM chunks | Generated spans |
| --- | ---: | ---: | ---: | ---: | ---: |
| Su Qing | 124.83 | 35.36 | 147,712 | 64 | 31 |
| Lin Xi | 128.09 | 39.99 | 153,088 | 65 | 31 |
| Lu Chuan | 127.93 | 26.77 | 131,584 | 56 | 31 |

All three mono 24 kHz WAVs had contiguous PCM ranges, bounded timings and spans that reproduced the prompt. The original Lu Chuan sample hit PCM16 full scale once. Applying gain to the over-range sentence brought its peak to 32,440. TinyASR read back the entire Su Qing prompt and the offline cascade generated 60,160 Lin Xi reply frames. The Python binding generated speech with all three voices. [Rust tests](../crates/speech-tts/tests/mili.rs) also exercised cancellation, backpressure, voice reuse and rule-only inference after releasing the source bytes.

The Mili-only CLI produced 30,208 frames for `今天去銀行。` with `--voice linxi --lang zh-Hant`. In separate optimized Lin Xi runs, repeated punctuation and an emoji-only line between sentences both completed. Longer inputs showed the cost of sentence inference. With `你好` repeated 100 times without punctuation, the first PCM took 433.77 ms after load. A stress case of 60 consecutive Latin `W` characters took 2,247.83 ms to first PCM. The 2,400-sample output chunk limit bounds delivery size, while the first chunk waits for the whole first sentence or split to finish.

The Windows release showed the engine and three voice controls. Rust release builds with `mili` passed for Android ARM64, iOS device and simulator ARM64, and wasm32. Physical speaker timing, perceptual ratings and inference on those targets remain open.

## Android

The OnePlus PHK110 running Android 16 executed local test binaries built for ARM64 with NDK 27.1.12297006, API 26. The C PCM checks, 16-step scheduler conformance and Java lifecycle test under ART with JNI checks passed. The [ASR C caller](ASR-FFI.md) exercised cancel, release, new-session creation, partial and stable words and finalization. Inputs were generated offline with Windows System.Speech, 16 kHz mono signed 16-bit PCM. No phone microphone was opened.

| Input | Samples | Events | Final observed session time |
| --- | ---: | ---: | ---: |
| Zira English | 79,360 | 18 | 1,671 ms |
| Huihui Mandarin, simplified | 101,920 | 19 | 2,761 ms |
| Same Mandarin, traditional | 101,920 | 18 | 3,337 ms |

These are one-shot session observations, including processing and event delivery. The English output matched the synthetic sentence. The Chinese outputs changed an internal comma to a full stop. Input SHA-256 values were `fc573fc7b28832d302790ef9c4dc0b664c00fb3bd52886598678fdee0b0c38d8` and `9bcf5810bba7f038f16ace5d4acd53eaa6d0c1ffc2c9907c9dc6d902e4a6480c`. Test files were removed from the phone.

On an Android 16 x86-64 emulator, the first inference test crashed at thread exit in `pthread_key_clean_all` after unloading the Rust engine. Android now retains the engine code mapping with `RTLD_NODELETE` while releasing models normally. Both synthetic speech and three-language silence tests passed after the fix.

On the same emulator, [Java streaming recognition](ANDROID.md) ran under ART with `-Xcheck:jni` on the two inputs above. Each language mode produced 19 ordered events. Final raw and stable text matched the ARM64 C caller in each mode. The smoke test also exercised wrong-thread calls, cancellation with queued revisions, repeated finish and invalid buffer ranges. The number of interim events varies with engine refresh timing. Real routing, focus, microphone, playback and battery tests still require host application runs. [Mobile guide](MOBILE.md)

## Platform evidence and release gates

| Surface | Evidence | Still open |
| --- | --- | --- |
| Windows audio | WASAPI enumerated two inputs and three outputs. A 500 ms synthetic silence WAV at 24 kHz rendered 24,000 stereo frames at 48 kHz in 47 callbacks, zero underruns. Maximum observed callback 36.8 µs. | Actual acoustic latency, mic loop, double-talk, physical device changes and sustained operation |
| AEC and barge-in | Sonora 0.3.0 synthetic echo loop, bounded queue, pause/resume, delayed cutoff and stale-event tests | Live tuning and false-cutoff measurements across speakers and headsets |
| iOS | ARM64 device and simulator archives, C consumer links, XCFramework and [model-free Swift tests on an x86-64 iPhone 16 simulator, iOS 18.5](https://github.com/CaiZongyuan/speech-runtime/actions/runs/52552060327/job/162596695826) | Recognition with verified assets, app permissions, session changes and physical iPhone validation |
| Web / Node | Rust WASM, real TinyASR WASM in Node and simulated browser Worker and AudioWorklet APIs | Browser microphone tests across Chromium, Safari and Firefox, browser-local synthesis feasibility |
| Desktop | Windows x64 NSH release launched in WebView2. The Rust workspace passed 180 all-feature tests with local engines. The host passed 35 native tests including local discovery, plus 23 UI tests. The Python binding passed 17 tests. | Calibrated echo and interruption timing, device changes, extended stability and system input tests |
| Model configuration | The [native catalog](DESKTOP.md#model-settings) loaded user-level Claude Code, Codex and Pi settings. Local fixture servers verified streaming Chat Completions, Responses and Messages, including cancellation and redaction. | Authenticated live replies from individual upstream providers |

For a release, review the exact engine, model, data and voice terms for each distribution. Project code uses MIT. TinyASR uses GPL-3.0-or-later with an app-store permission, NeuTTS Mini 1 uses the NeuTTS Open License 1.1 and its stock voice sources carry their own conditions. This repository stores lock metadata and uses separate local installations. [ASR terms](ASR.md) · [TTS terms](TTS.md) · [Evaluation and baseline review](EVALUATION.md#b0-review)

The remaining research work includes the independent held-out evaluations, comparative turn and speech engines and human listening. Preserve the run manifests, reviewed evaluator and rollback commit before starting #8. No baseline promotion or automatic deployment is part of these checks.
