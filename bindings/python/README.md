# Python host SDK

Experimental [#2](https://github.com/CaiZongyuan/speech-runtime/issues/2) binding for Python 3.11+. Each file or evaluation command starts a local `speech` process. The independent `ctypes` entry point accepts host PCM through the [v1 C ABI](../../crates/speech-ffi/include/speech_pcm.h). The wheel contains Python source and type information. Runtime dependencies are limited to the standard library. Supply trusted absolute paths for executable code and provide all assets locally.

## Run from the checkout

Activate the [local Cargo toolchain](../../docs/PLAN.md#local-development) at the repository root. With the locked crates cached, run these PowerShell commands. The default CLI suffices for conformance and evaluation. The features below add file recognition and synthesis.

```powershell
cargo build --frozen -p speech-cli --features tinyasr,neutts,mili
$env:PYTHONPATH = (Resolve-Path bindings/python/src).Path
$env:SPEECH_TEST_CLI = (Resolve-Path target/debug/speech.exe).Path
python -m unittest discover -s bindings/python/tests -v
```

On Unix, set `PYTHONPATH` to the source directory and `SPEECH_TEST_CLI` to the absolute path of `target/debug/speech`. To build the wheel using uv 0.11.28's bundled backend, run `uv build --offline --no-python-downloads --wheel --out-dir bindings/python/build bindings/python`. Importing from source requires only Python.

## Conformance and offline evaluation

```python
import os
from pathlib import Path
from tempfile import TemporaryDirectory
from speech_runtime import SpeechRuntime

sdk = SpeechRuntime(os.environ["SPEECH_TEST_CLI"])
with TemporaryDirectory() as temporary:
    run = Path(temporary)
    trace = run / "cancellation.jsonl"
    result = sdk.conformance(trace)
    assert result == sdk.replay(trace)
    assert result["rendered_frames"] == 480 and result["cancellations"] == 1

    data = Path("benchmarks/evaluation")
    baseline = sdk.bench("asr", data / "asr.json", run / "baseline")
    sdk.bench("asr", data / "asr-candidate.json", run / "candidate")
    comparison = sdk.compare(run / "baseline", run / "candidate")
    print(baseline["overall"]["cases"], comparison["overall_delta"])
```

`sdk.conformance()` also runs without saving a trace. The [synthetic fixture](../../benchmarks/README.md) exercises 16 steps, two stale rejections and one duplicate receipt. `bench` runs the Rust evaluator on recorded `asr`, `tts` or `duplex` observations. Supply a new directory for each run. `compare` accepts run directories or their `metrics.json` files and verifies compatibility.

## Stream local files

For [Mili-TTS](../../docs/MILI.md), fetch the public models once and use `suqing`, `linxi` or `luchuan` as the voice ID. The adapter accepts an optional local directory via `models=` or `SPEECH_MILI_MODELS`. It uses one synthesis worker. The `threads` and `normalise` options apply to NeuTTS.

```python
with sdk.synthesize("今天去銀行。", "linxi.wav", engine="mili", voice="linxi",
                    language="zh-Hant", models="models/cache/mili-tts") as events:
    for event in events:
        if event["type"] == "final":
            print(event["frames"], event["first_pcm_ms"])
```

Use `sdk` above with authorized local assets. For dynamic [TinyASR](../../docs/ASR.md), set `SPEECH_TINYASR_LIBRARY` to the trusted library. For [NeuTTS](../../docs/TTS.md#native-installation-and-private-smoke-test), configure `TTS_LIBRARY`, `TTS_BACKBONE`, `TTS_DECODER`, `TTS_DATA`, `TTS_VOICE`, `TTS_TRANSCRIPT` and `TTS_VOICE_LANGUAGE` as for the CLI. The optional `voice=` argument overrides the voice path for one call. Match its transcript and language to that voice.

```python
with sdk.recognize(
    "input.wav", models="models/cache/tinyasr", language="en", hotwords=["Zipformer"]
) as events:
    for event in events:
        print(event["sequence"], event["type"], event["revision"])
        if event["type"] == "final":
            final_recognition = event["raw_text"]

with sdk.synthesize("Local speech test.", "new.wav", language="en") as events:
    for event in events:
        if event["type"] == "pcm":
            print(event["first_frame"], event["frames"])
```

- Each [typed event](src/speech_runtime/events.py) preserves the CLI object. A partial revises the provisional suffix, a commit advances stable words and a replace revises the complete recognition. An EOU carries a pause probability. Keep submitted text in a separate snapshot. `raw_text` and `stable_text` remain available alongside the display field `text`. Use `verbatim=True` to display raw text.
- Synthesis streams generated word timings and PCM ranges. Samples become available as a new mono 24 kHz PCM16 WAV at `final` after a successful exit and frame checks. The parent directory must exist and support hard links for atomic, exclusive publication. These events describe generation only.
- Entering `with` waits for the first event. Consume on one worker thread. Call `events.cancel()` between events or leave the block early to kill and reap the CLI and discard staged synthesis files. A blocked read is synchronous. Cancellation ends the process and produces no synthetic final event or playback acknowledgement.
- Argument and path errors raise built-in exceptions. `CliError` includes the return code and the last 8 KiB of stderr. `ProtocolError` covers unexpected, incomplete or oversized JSONL (64 MiB per line). Catch errors around the whole block, including entry and iteration. CLI arguments such as text and hotwords can appear in process listings and are subject to OS command-line limits.

## Optional host PCM validation

Build the existing C exports for the Python process architecture. Cargo's crate-type override is local to this build.

```powershell
cargo rustc --frozen -p speech-ffi --lib --crate-type cdylib
$env:SPEECH_TEST_PCM_LIBRARY = (Resolve-Path target/debug/speech_ffi.dll).Path
```

On Linux or macOS use `libspeech_ffi.so` or `libspeech_ffi.dylib`, respectively.

```python
import os
from array import array
from speech_runtime import HostAudioStream, SuspendReason

with HostAudioStream(os.environ["SPEECH_TEST_PCM_LIBRARY"], clock=7) as audio:
    frames = audio.accept(
        array("h", [0]) * 160,
        clock=7,
        first_frame=0,
        timestamp_ns=0,
        sample_rate=16000,
        channels=1,
    )
    assert frames == 160
    audio.suspend(SuspendReason.ROUTE_CHANGED)
    audio.resume(clock=8)
    audio.accept(
        array("f", [0.0]) * 960,
        clock=8,
        first_frame=0,
        timestamp_ns=10_000_000,
        sample_rate=48000,
        channels=2,
        discontinuity=True,
    )
```

The binding checks ABI v1, serializes calls, copies interleaved native samples and releases the handle on context exit. Use it on a worker for format, continuity and lifecycle validation. Inspect `PcmError.status` on rejection. A failed frame consumes zero frames. A fault requires `reset()` before resume with a newer clock. Timestamps increase across clock changes.

## Headless verification

The tests select native integrations only through the explicit `SPEECH_TEST_*` paths. In an x64 MSVC Developer PowerShell, build the repository's [synthetic NeuTTS ABI peer](../../crates/speech-tts/tests/mock.c) to exercise successful CLI synthesis without engine assets.

```powershell
New-Item -ItemType Directory -Force bindings/python/build | Out-Null
cl.exe /nologo /LD /std:c11 /W4 /WX /Fobindings/python/build/mock.obj /Febindings/python/build/mock.dll crates/speech-tts/tests/mock.c
$env:SPEECH_TEST_MOCK_TTS = (Resolve-Path bindings/python/build/mock.dll).Path
python -X dev -W error -m unittest discover -s bindings/python/tests -v
```

Windows x64 checks covered Python 3.12 and 3.13, the real CLI and Rust PCM library, scripted ASR revisions, missing ASR assets, and a three-frame synthetic WAV through the C peer. Python 3.11, other operating systems, real model inference and device behavior remain unverified.
