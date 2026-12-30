# Mili-TTS Mandarin synthesis

Enable `mili` on `speech-runtime` or `speech-tts` for a pure Rust Mandarin engine. The same adapter drives file synthesis, live replies, desktop playback and the Python CLI binding. The three single-voice Q8_0 files are 苏晴 (`suqing`), 林溪 (`linxi`) and 陆川 (`luchuan`). The frontend accepts Simplified and Traditional Chinese, numbers and mixed Latin terms. Latin terms use Mandarin readings. Select NeuTTS for English speech.

## Install and run

From the repository root, use the [local Cargo setup](PLAN.md#local-development). Install the public models once with the pinned [Mili manifest](../models/mili-tts.toml). Use a fresh WAV path for each run.

```sh
cargo build --release --locked -p speech-cli --features mili,fetch
target/release/speech models fetch --manifest models/mili-tts.toml
target/release/speech models verify --manifest models/mili-tts.toml
target/release/speech tts --tts-engine mili --voice suqing --text "你好，欢迎使用本地语音合成。今天的天气很好，我们去公园散步吧。" --output suqing.wav
```

The download contains three 5,054,688-byte voices and one 3,003,648-byte Yomi pronunciation model, 18,167,712 bytes in total. Fetch accepts the embedded public manifest, follows up to three HTTPS redirects, checks temporary files and publishes each file once. A retry verifies installed assets. The engine verifies the bytes of the selected voice and Yomi before inference. The default model directory is `models/cache/mili-tts`. Set `SPEECH_MILI_MODELS` to its absolute path when launching outside the repository. CLI `--mili-models` overrides the environment variable.

A build with `mili` alone selects Mili automatically. The combined `engines` build defaults to NeuTTS. For Mili, `--engine mili` is an alias for `--tts-engine mili`. The default voice is `suqing`. The CLI accepts `--lang zh`, `zh-Hans` or `zh-Hant`. Stock verification, normalization tracing and thread count flags are specific to NeuTTS. Mili runs on one synthesis worker with the low 32 bits of the request seed.

For the following commands, install [TinyASR](ASR.md) for the cascade and live conversation. The last command explicitly starts microphone capture. The desktop audio feature is required for speaker output.

```sh
cargo build --release --locked -p speech-cli --features engines,fetch
target/release/speech tts --tts-engine mili --voice linxi --text "今天去銀行。" --stream
target/release/speech cascade --file suqing.wav --language zh-Hans --tts-engine mili --voice linxi --reply "收到，我们一起去公园吧！" --output reply.wav
target/release/speech talk --mic --seconds 30 --language zh-Hans --tts-engine mili --voice luchuan --reply "收到，请继续。"
```

In [Desktop Realtime](DESKTOP.md#realtime) or Dictation, select **Speech engine → Mili-TTS**, choose a voice and start a conversation or read a draft. The two pages share the selection. The monitor records the actual engine and voice for a session. Recognition language stays independent of synthesis. The [Python binding](../bindings/python/README.md#stream-local-files) accepts `engine="mili"`.

## Embed in Rust

```rust
use speech_runtime::{RequestId, SegmentId};
use speech_runtime::tts::{MiliTts, MiliVoice, TtsEngine, TtsError, TtsEvent, TtsRequest};

fn speak(voice: &[u8], yomi: &[u8], stopped: &dyn Fn() -> bool,
         sink: &mut dyn FnMut(TtsEvent) -> Result<(), TtsError>) -> Result<(), TtsError> {
    let mut engine = MiliTts::from_bytes(MiliVoice::Linxi, voice, Some(yomi))?;
    let request = TtsRequest {
        request: RequestId::new(1, 1), segment: SegmentId(1),
        text: "今天去银行。", language: "zh", seed: 42,
    };
    engine.synthesize(request, stopped, sink)
}
```

Open the engine once on a worker and reuse it across segments. Native callers can use `MiliTts::open(directory, MiliVoice::Linxi)`. For mobile and WASM callers, `from_bytes` accepts host-managed GGUF data and owns its verified storage after return. Passing `None` as Yomi selects rule-only pronunciation. The optional WebAssembly dependency pins `wasm-bindgen` 0.2.130, which also sets the compatible JS and Web API crate versions in both lockfiles.

- The upstream model produces a complete sentence at a time. The adapter splits text at sentence boundaries with a 60-character cap and emits audio before processing the next sentence. It sends at most 2,400 mono `f32` samples per chunk at 24 kHz. When the vocoder reaches full scale the adapter scales that sentence to a 0.99 peak.
- Generated word events use Mili’s original text spans and predicted symbol durations. Spans often represent one character. The frontend rounds to milliseconds. Word indices and PCM offsets continue across sentences within each SDK segment. Actual playback is tracked separately by [render receipts](LIVE.md#match-generated-words-to-playback).
- The worker checks cancellation before frontend work, during duration prediction, after inference and before each event. An active vocoder call can take until sentence completion to return. A sink error stops emission immediately. The final output owner still enforces cutoff. [Cancellation contract](CORE.md#cancellation-and-release)

## Verify

```powershell
$env:SPEECH_MILI_MODELS = (Resolve-Path models/cache/mili-tts).Path
cargo test --locked --release -p speech-tts --features mili --test mili -- --include-ignored --nocapture
cargo build --locked --release -p speech-runtime --features mili --target wasm32-unknown-unknown --target aarch64-linux-android --target aarch64-apple-ios --target aarch64-apple-ios-sim
```

[Public SDK tests](../crates/speech-tts/tests/mili.rs) check the lock, voice identity, cancellation and reuse, backpressure, sample ranges, text spans and release of caller-owned inputs. [Windows evidence](VALIDATION.md#mili-tts)

## Source and licensing

The adapter pins [Mili frontend bda66e1](https://github.com/kevinzhow/mili-tts/tree/bda66e16983d871b4c7719f634ad3a4f7cfffc18/zh_frontend), the [Chibi runtime 025bf30](https://github.com/kevinzhow/chibi_tts_flutter/tree/025bf301ebbef8c6393328d8d6e7eb2060763461/rust) used by the upstream [Rust demo](https://github.com/kevinzhow/mili-tts/blob/bda66e16983d871b4c7719f634ad3a4f7cfffc18/web/wasm/Cargo.toml), and [public weights 30c8a1c](https://huggingface.co/kevinzhow/mili-tts/tree/30c8a1c4edf73c162a73a7a78aefc734019a85f3). The upstream projects and model card declare Apache-2.0. Review the [Mili notice](https://github.com/kevinzhow/mili-tts/blob/bda66e16983d871b4c7719f634ad3a4f7cfffc18/NOTICE) and [Chibi notice](https://github.com/kevinzhow/chibi_tts_flutter/blob/025bf301ebbef8c6393328d8d6e7eb2060763461/NOTICE), including dictionary and voice sources, for the exact distribution.
