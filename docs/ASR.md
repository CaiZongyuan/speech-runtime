# Local streaming ASR

The synchronous `speech-asr` crate accepts borrowed 16 kHz mono float PCM on a host worker. The default build supports injected Rust decoders. The native `tinyasr` feature enables verified local inference. Model-free tests run without desktop audio, a native engine library or model downloads. [SDK contract](CORE.md) · [External Rust consumer](../crates/speech-asr/tests/streaming.rs)

```sh
cargo test --locked -p speech-asr --no-default-features
cargo test --locked -p speech-asr --all-features
cargo clippy --locked -p speech-asr --all-targets --all-features -- -D warnings
cargo check --locked -p speech-asr --all-features --target wasm32-unknown-unknown --target aarch64-linux-android --target aarch64-apple-ios --target aarch64-apple-ios-sim
```

## Build the pinned native engine

TinyASR revision `8bdecc4d2bdd3eb53f3c7961372f8b102ea86dd0` implements ABI 10. The crates.io 0.1.0 release predates its context graph. A direct Cargo Git checkout also fetches the upstream model collection. The adapter uses private C bindings and pinned `libloading` 0.9.1. The C interface rounds word times to hundredths of a second and EOU probabilities to three decimals. [Header](https://github.com/dkaraush/tinyasr/blob/8bdecc4d2bdd3eb53f3c7961372f8b102ea86dd0/include/tinyasr.h) · [Encoder](https://github.com/dkaraush/tinyasr/blob/8bdecc4d2bdd3eb53f3c7961372f8b102ea86dd0/src/ffi.rs)

Follow the [source-only sparse checkout and local Cargo setup](PLAN.md#local-development) in the main checkout. Use the same Rust 1.98.0 toolchain for both builds. From the workspace root, run the following in PowerShell.

```powershell
& ./crates/speech-asr/build-tinyasr.ps1
$env:SPEECH_TINYASR_MODELS = Join-Path $PWD 'models/cache/tinyasr'
```

The [build helper](../crates/speech-asr/build-tinyasr.ps1) checks the reference index against the pinned revision and exports just the manifest and Rust sources to ignored `local-data/`. It builds an offline release `cdylib` with `c-api`, then sets `SPEECH_TINYASR_LIBRARY` in the current shell. Supply the absolute path to this trusted executable library when starting the host from a different shell. Model directories contain data only. The ABI check detects version mismatches after loading and cannot authenticate native code.

For static linkage on the tested Windows MSVC host, run the same helper with `-Static` before building the SDK. It sets `SPEECH_TINYASR_STATIC_DIR` for Cargo and links native objects from the same compiler's release `rlib` with LTO disabled. The upstream `staticlib` bundles its own Rust runtime and produced duplicate symbols on MSVC. Run the helper again without `-Static` to return to runtime loading.

## Install the public assets explicitly

From the repository root run `cargo run --locked -p speech-cli --features fetch -- models fetch --manifest models/tinyasr.toml`. Fetch accepts the compiled-in TinyASR and [Mili-TTS](MILI.md) public locks. Each TinyASR gzip response is decompressed under a size limit, verified in a temporary file and published without overwriting existing files. Retrying verifies assets already present. Use `speech models verify --manifest models/tinyasr.toml` for a completely offline check.

The [lock file](../models/tinyasr.toml) records gzip source URLs and the unpacked sizes and SHA-256 digests. Install `zh.tzf` for either Chinese script or `en-ru-uk.tzf` for English, plus `silero_vad.onnx` and `tinypar.tpar`. This profile enables paragraph replacements. The adapter verifies the exact in-memory bytes of all three files against the embedded lock before passing them to TinyASR. Downloads require an explicit host action. TinyASR describes GPL-3.0-or-later with an app-store exception and identifies Silero VAD as MIT. Distribution review remains open. [Upstream terms](https://github.com/dkaraush/tinyasr/blob/8bdecc4d2bdd3eb53f3c7961372f8b102ea86dd0/README.md#license)

The following optional setup installs both language packs under the ignored cache. It uses Python 3.11+ once for downloading. The runtime only reads local files.

```powershell
@'
from pathlib import Path
import gzip, hashlib, tempfile, tomllib, urllib.request
root = Path('models')
lock = tomllib.loads((root / 'tinyasr.toml').read_text(encoding='utf-8'))
assets = {a['path']: a for m in lock['models'] for a in m['assets']}
for path, asset in assets.items():
    dest = root / path
    dest.parent.mkdir(exist_ok=True, parents=True)
    with urllib.request.urlopen(asset['source_uri']) as response, gzip.GzipFile(fileobj=response) as source:
        data = source.read(asset['size_bytes'] + 1)
    if len(data) != asset['size_bytes'] or hashlib.sha256(data).hexdigest() != asset['sha256']:
        raise ValueError(path)
    with tempfile.NamedTemporaryFile(dir=dest.parent, delete=False) as f:
        f.write(data)
    Path(f.name).replace(dest)
'@ | python3.13 -
cargo test --locked -p speech-asr --features tinyasr --test tinyasr real_tinyasr -- --ignored --nocapture
```

## Drive a session

```rust
use speech_asr::{AsrEngine, AsrError, Language, SessionConfig, TinyAsr};

fn recognize(dir: &std::path::Path, pcm: &[f32]) -> Result<String, AsrError> {
    let engine = TinyAsr::load(dir, Language::ZhHans, 1)?;
    let inputs = SessionConfig {
        hotwords: vec!["PyTorch".into()],
        context: vec!["Zipformer".into()],
        context_until_frame: Some(16_000),
        ..SessionConfig::default()
    };
    let selection = inputs.select_context(&[])?;
    let mut session = engine.create_session(selection.session_config())?;
    for chunk in pcm.chunks(640) {
        for event in session.push(chunk)? {
            // Consume the typed event here. Serialize to JSONL only on request.
            let _ = event;
        }
    }
    let _events = session.finish()?;
    Ok(session.transcript().stable().into())
}
```

- The host selects `zh-Hans` (default, also `zh`), `zh-Hant` or `en`. Start a new session for a language change. Threads and full-context beam width each accept 1–32. The default beam is 4. The first pass is greedy.
- A model registry admits four sessions per loaded handle. Each decoder holds a call lease through native destruction and can outlive the engine handle. The declared 512 MiB reservation is a planning budget. Peak memory measurement is pending. Session IDs are registry-local. Android keeps the engine code mapped until process exit so that thread-local destructors remain callable after model release.
- An uncommitted recognition window is capped at 120 seconds, or 7.68 MB of mono float input before allocator overhead. This bounds the silence retained by the pinned engine. When the next push would cross the cap, finish the current session and retry the unaccepted input with a new session. Use shorter pushes for long files.
- Use `push` for contiguous samples or `push_audio` with a timestamped `speech_core::AudioFrame`. Accept finite samples within [-1, 1]. Small or irregular blocks pass through immediately. The wrapper slices large input into at most 5,120 samples per decoder call. Validation failures preserve the cursor for retry. Start a fresh session after lost audio. Sessions allow one hour of samples, a 1 MiB transcript and 16 MiB of batched event headers and text snapshots per push. Decoder and transcript errors close the stream. Use short pushes to bound latency and memory.
- Each serializable event carries a per-session sequence, segment, revision, sample-derived source boundary, session-relative observation time in ns, raw and stable text. A synchronous batch shares an observation timestamp. Word offsets are seconds and `join` suppresses a preceding space. `partial` replaces the provisional suffix with `open` followed by `tail`. `commit` appends words once and clears the prior suffix. `replace` revises the complete raw recognition at finish. Keep submitted host text in a detached `Transcript::draft().submit()` snapshot. An `eou` reports a pause probability without a revision or a dialogue decision.
- `pause` stops input until `resume`. `finish` drains the residual samples and emits one `final`. `cancel` discards provisional text, drops the decoder without flushing and emits one `cancelled`. Cancellation takes effect between synchronous calls. The caller owns any events already returned.

## Select hotwords and approved context

Call `inputs.select_context(&dictionary.asr_hints(project))` or pass `&[]` to omit dictionary hints. The CLI uses this selection for `asr`, `cascade` and `talk`. Hosts that already select their own inputs can pass `SessionConfig` directly to `create_session`. [Public API tests](../crates/speech-asr/tests/context.rs) · [Dictionary scopes](DICTATION.md)

- The selector fills 32 slots in order from explicit `--hotword` values, scoped dictionary ASR hints, then host-approved `--context` values. Each list retains its input order. The first exact, case-sensitive match after trimming wins. It skips a hint that cannot fit and continues with the next one.
- Explicit hotwords and approved text each accept up to 32 inputs and 4,096 UTF-8 bytes before trimming. The dictionary input accepts up to 4,096 hints and 256 KiB. Selected dictionary hints share the hotword byte budget. Empty, whitespace-only and NUL-containing inputs fail validation, even if they would be omitted.
- `--context-score` sets one finite graph score in `(0, 8]`, default `1.3`. `--context-until-frame` is an exclusive offset in 16 kHz session frames, from 0 through 57,600,000 (one hour). Zero expires approved text immediately. Omitting the flag keeps it for the session. The decoder splits a crossing PCM block at the boundary and rebuilds the graph with just the session hotwords, including dictionary hints.
- `selection.entries_at(frame)` exposes each active input's text, source and zero-based index within that source. The dictionary index refers to the scoped `asr_hints` result. Serializing the selection omits text. `--context-report` writes that JSON to stderr before model loading, leaving stdout for recognition events. `duplicates` counts repeats of selected inputs, `limited` counts skipped inputs over budget and `expired` counts approved inputs already expired at frame zero.

TinyASR receives both fields together through `tinyasr_session_set_context`, with title weight 2 for hotwords and description weight 1 for approved text. The report describes the SDK inputs. The engine independently extracts up to 32 phrases, can split text and filters short or single-token paths. Bias applies during full-context beam search above width 1. [Upstream context extraction](https://github.com/dkaraush/tinyasr/blob/8bdecc4d2bdd3eb53f3c7961372f8b102ea86dd0/src/context.rs)

Run the first two checks without models. For the file probe, use the local library and assets above with an English WAV.

```sh
cargo test --locked -p speech-asr --no-default-features --test context
cargo test --locked -p speech-cli --features tinyasr recognition::tests
cargo build --locked -p speech-cli --features tinyasr
target/debug/speech asr --file context.wav --language en --verbatim --beam 4 --hotword PyTorch --hotword computer --context Zipformer --context PyTorch --context-score 2.5 --context-until-frame 64000 --context-report
```

The selection report for that command is reproducible before inference.

```json
{"beam":4,"context_score":2.5,"context_until_frame":64000,"entries":[{"source":"hotword","source_index":0},{"source":"hotword","source_index":1},{"source":"approved","source_index":0}],"duplicates":1,"limited":0,"expired":0}
```

On Windows 11 x64 with an Intel Core i7-12700H, Microsoft Zira Desktop synthesized “We tested PyTorch on a new computer.” into 47,200 mono 16 kHz frames using `System.Speech` and `SetOutputToWaveFile` with the format below. The WAV SHA-256 was `36821a78a1b345cccb2fd47131ae4de51f3a81cea19e9f328c1ce87bcf2afa85`.

With the pinned native engine and one CPU thread, all four runs (beam 1 and 4, each with the flags above and again omitting all hotword and context flags) returned the same correct final text. The two runs with context had zero insertions of the absent term “Zipformer”. A separate 500 ms silence probe with expiry at frame 700 ended with empty text. Held-out recall and false insertion rates remain open.

## Read ordered events asynchronously

Enable `async-events` on `speech-runtime` or `speech-asr`. Call `session.into_event_stream()?` on the inference worker. Keep the returned `AsrDriver` there and hand `AsrEvents` to the consumer. The driver uses the same synchronous decoder and clock. The host supplies the executor. [Public API tests](../crates/speech-asr/tests/events.rs)

- The reader can mix `try_next_event()` and `next_event().await`. A poll returns `Pending` while waiting for input. Each event is delivered once. After `Final` or `Cancelled` the next read returns `Ok(None)`.
- One batch can wait while the reader consumes its current batch. `DeliveryError::Backpressure` rejects the whole push before decoding. Retry the same block after the reader takes the queued batch. A separate slot lets `finish` or `cancel` complete with unread events.
- Invalid input is reported to the driver for correction. A terminal decoder error reaches both sides, following earlier events on the reader. Dropping the driver early yields `Abandoned`. Dropping the reader causes the next delivery attempt to cancel the decoder and report `Closed`.

## Reproduce the synthetic speech check

On Windows with the indicated offline desktop voices installed, use the same PowerShell session after building the library and installing the assets. This generates synthetic PCM under ignored `local-data/`. The test checks nonempty partial and commit events, then a stable final transcript.

```powershell
$ErrorActionPreference='Stop'
Add-Type -AssemblyName System.Speech
$fmt = [System.Speech.AudioFormat.SpeechAudioFormatInfo]::new(16000, [System.Speech.AudioFormat.AudioBitsPerSample]::Sixteen, [System.Speech.AudioFormat.AudioChannel]::Mono)
$voice = [System.Speech.Synthesis.SpeechSynthesizer]::new()
$cases = @(
 @('en', 'Microsoft Zira Desktop', 'The quick brown fox jumps over the lazy dog.'),
 @('zh', 'Microsoft Huihui Desktop', '这是一次语音识别测试。')
)
foreach ($case in $cases) {
 $voice.SelectVoice($case[1])
 $pcm = [System.IO.MemoryStream]::new()
 $voice.SetOutputToAudioStream($pcm,$fmt)
 $voice.Speak($case[2])
 $voice.SetOutputToNull()
 [System.IO.File]::WriteAllBytes((Join-Path $PWD ("local-data/"+$case[0]+".pcm")), $pcm.ToArray())
 $pcm.Dispose()
}
$voice.Dispose()
foreach ($language in 'en','zh-Hans','zh-Hant') {
    $env:SPEECH_TEST_LANGUAGE = $language
    $env:SPEECH_TEST_PCM = Join-Path $PWD ('local-data/' + $language.Split('-')[0] + '.pcm')
    cargo test --locked -p speech-asr --features tinyasr --test tinyasr real_synthetic_speech -- --ignored --nocapture
}
```

Windows 11 x64, Intel Core i7-12700H, rustc 1.98.0 and huacnlee/cargo 0.103.0-6, release engine and debug test host. Dynamic loading and static linkage both returned an empty final transcript for 16,037 silent samples in all three languages, ending at 1,002,312,500 ns. The table records one dynamic run with 997-sample pushes. Counts can vary with the engine's execution-time-dependent refresh schedule.

| Synthetic input | Session | Samples | Events | Stable UTF-8 bytes |
| --- | --- | ---: | ---: | ---: |
| Zira | en | 53,280 | 16 | 44 |
| Huihui | zh-Hans | 48,800 | 10 | 33 |
| Huihui | zh-Hant | 48,800 | 10 | 33 |

These are execution checks. Held-out CER/WER, context recall, false insertions, streaming latency, mixed-language behavior, real microphone capture and on-device performance remain unmeasured here. The portable checks cover compilation only. WASM builds expose the generic session and decoder contracts.
