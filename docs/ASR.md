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

From the repository root run `cargo run --locked -p speech-cli --features fetch -- models fetch --manifest models/tinyasr.toml`. Only this compiled-in public lock is accepted. Each gzip response is decompressed under a size limit, verified in a temporary file and published without overwriting existing files. Retrying verifies assets already present. Use `speech models verify --manifest models/tinyasr.toml` for a completely offline check.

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
    let mut session = engine.create_session(SessionConfig {
        hotwords: vec!["PyTorch".into()],
        context: vec!["Zipformer".into()],
        ..SessionConfig::default()
    })?;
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
- The single C context call puts explicit hotwords in title text (weight 2) and approved text in the description (weight 1). Both sources accept up to 32 entries and 4,096 input bytes each. A session-relative `context_until_frame` drops approved text and rebuilds the graph with hotwords alone. The score defaults to 1.3. The upstream extractor selects at most 32 candidates, filters short and single-token terms, and can split phrases. Bias applies to full-context beam search above width 1. The public C ABI exposes text extraction. [Context extraction](https://github.com/dkaraush/tinyasr/blob/8bdecc4d2bdd3eb53f3c7961372f8b102ea86dd0/src/context.rs)
- Each serializable event carries a per-session sequence, segment, revision, sample-derived source boundary, session-relative observation time in ns, raw and stable text. A synchronous batch shares an observation timestamp. Word offsets are seconds and `join` suppresses a preceding space. `partial` replaces the provisional suffix with `open` followed by `tail`. `commit` appends words once and clears the prior suffix. `replace` revises the complete raw recognition at finish. Keep submitted host text in a detached `Transcript::draft().submit()` snapshot. An `eou` reports a pause probability without a revision or a dialogue decision.
- `pause` stops input until `resume`. `finish` drains the residual samples and emits one `final`. `cancel` discards provisional text, drops the decoder without flushing and emits one `cancelled`. Cancellation takes effect between synchronous calls. The caller owns any events already returned.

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
