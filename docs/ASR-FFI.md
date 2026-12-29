# Streaming ASR from C

The optional native `tinyasr` feature of `speech-ffi` exposes one synchronous
`speech_runtime::asr::TinyAsr` session per handle. Include [speech_asr.h](../crates/speech-ffi/include/speech_asr.h)
and link the matching static library. The [C11 consumer](../crates/speech-ffi/tests/asr.c)
exercises the real decoder with synthetic speech. The default build exposes the
[PCM and scheduler interfaces](../crates/speech-ffi/README.md).

## Drive one session

1. Use a dedicated native worker thread for creation, all calls and release.
   A serial queue that migrates across threads can receive `WRONG_THREAD`.
   Stop concurrent users before release. Keep model I/O, inference and JSON
   serialization off the audio callback.
2. Check `speech_asr_v1_version()`. Pass `SPEECH_ASR_V1_VERSION` to
   `speech_asr_v1_create` with an absolute UTF-8 model data directory,
   `en`, `zh-Hans` or `zh-Hant`, 1–32 threads and a null-initialized slot.
   The SDK verifies the language pack, VAD and paragraph model against the
   [embedded asset lock](../models/tinyasr.toml). Each handle loads its own
   model with the default beam of 4. Session IDs are local to each registry.
3. Push contiguous 16 kHz mono floats in short blocks with `speech_asr_v1_push_f32`.
   Reuse the input immediately upon return. Source time advances by 62,500 ns
   per accepted sample. Start a fresh session after a capture gap or language
   change. Apply device lifecycle controls in the [host](MOBILE.md#host-contract).
4. Drain `speech_asr_v1_next_jsonl` until `EMPTY` after each push. Unread events
   cause `BACKPRESSURE` on another push or the first finish. Drain and retry.
   On `OK`, copy or consume the line before the next call. Its length includes
   LF and excludes the trailing NUL. Follow the SDK [event and revision rules](ASR.md#drive-a-session)
   for partial, commit, replace and EOU events. Keep submitted text separate.
5. Call `speech_asr_v1_finish` to flush through `final`, or `speech_asr_v1_cancel`
   to release the decoder between calls and append `cancelled` after pending
   observations. Drain through `DONE`. Each terminal event appears at most once.
   After a decoder fault or panic, go directly to `speech_asr_v1_release`.
   Release clears the slot. A wrong-thread release preserves it for the owner.

## Windows verification

Run from the workspace root in x64 MSVC Developer PowerShell with
[local Cargo](PLAN.md#local-development). The Rust tests cover input errors,
thread affinity, panic containment and cancellation with unread observations
using a test decoder. For the C run, follow the [pinned library setup](ASR.md#build-the-pinned-native-engine)
and [synthetic speech recipe](ASR.md#reproduce-the-synthetic-speech-check).
Set `SPEECH_TINYASR_LIBRARY` to the absolute trusted ABI 10 DLL and
`SPEECH_TINYASR_MODELS` to the absolute directory of verified public assets.

```powershell
cargo test --locked -p speech-ffi --all-features
cargo clippy --locked -p speech-ffi --all-targets --all-features -- -D warnings
cargo build --locked -p speech-ffi --features tinyasr
cl.exe /nologo /std:c11 /W4 /WX /MD /Icrates/speech-ffi/include crates/speech-ffi/tests/asr.c /Fotarget/debug/asr.obj /Fetarget/debug/asr.exe /link target/debug/speech_ffi.lib kernel32.lib ntdll.lib userenv.lib ws2_32.lib dbghelp.lib
foreach ($language in 'en','zh-Hans','zh-Hant') {
    $pcm = Join-Path $PWD ('local-data/' + $language.Split('-')[0] + '.pcm')
    ./target/debug/asr.exe $env:SPEECH_TINYASR_MODELS $language $pcm
    if ($LASTEXITCODE) { throw "C recognition failed for $language" }
}
```

The program checks cancellation after 639 silent frames, then streams signed
little-endian 16-bit synthetic speech in 997-sample blocks. It checks sequence,
source time, nonempty partial text, commit and a single nonempty final. Stdout
contains the speech session's JSONL. One run on Windows 11 x64, Core i7-12700H,
Rust 1.98.0, huacnlee/cargo 0.103.0-6, debug host and release DLL with one
decoder thread produced the following trace summary.

| Voice | Language | Samples | Partial | EOU | Commit | Final | Final source ns | Stable UTF-8 bytes |
| --- | --- | ---: | ---: | ---: | ---: | ---: | ---: | ---: |
| Zira | en | 53,280 | 11 | 3 | 1 | 1 | 3,330,000,000 | 44 |
| Huihui | zh-Hans | 48,800 | 8 | 0 | 1 | 1 | 3,050,000,000 | 33 |
| Huihui | zh-Hant | 48,800 | 8 | 0 | 1 | 1 | 3,050,000,000 | 33 |

Final raw and stable text matched the CLI's `asr --file ... --verbatim` result
on WAV versions of these inputs. Event counts vary with decoder refresh timing.

## Mobile build checks

The following builds select the dynamic adapter. Leave `SPEECH_TINYASR_STATIC_DIR`
unset. At runtime the host selects a trusted target-specific engine using
`SPEECH_TINYASR_LIBRARY`. For static linkage, build separately per target with
`SPEECH_TINYASR_STATIC_DIR` pointing to the matching native archive. Keep engine
code selection independent of the model directory. See [native setup and terms](ASR.md#build-the-pinned-native-engine).

```powershell
cargo build --locked --release -p speech-ffi --features tinyasr --target aarch64-linux-android --target x86_64-linux-android --target aarch64-apple-ios --target aarch64-apple-ios-sim
$ndkBin = Join-Path $env:LOCALAPPDATA 'Android/Sdk/ndk/27.1.12297006/toolchains/llvm/prebuilt/windows-x86_64/bin'
foreach ($arch in 'aarch64','x86_64') {
    $dir = "target/$arch-linux-android/release"
    & "$ndkBin/clang.exe" "--target=$arch-linux-android26" -std=c11 -Wall -Wextra -Werror -Icrates/speech-ffi/include crates/speech-ffi/tests/asr.c "$dir/libspeech_ffi.a" '-Wl,-z,max-page-size=16384' -ldl -llog -lm -o "$dir/speech_asr"
    if ($LASTEXITCODE) { throw "C link failed for $arch" }
}
```

Windows cross-checks produced Android API 26 executables with 16 KiB ELF load
alignment and ARM64 iOS device and simulator archives with all seven ASR symbols.
Clang accepted the freestanding C header for both Apple targets. To expose ASR
in an optional [XCFramework build](MOBILE.md#ios-swift-package), copy `speech_asr.h`
into its generated Headers directory and add `header "speech_asr.h"` inside
that copy of `module CSpeechRuntime`. The [Android ARM64 device check](VALIDATION.md#android) used this C consumer on synthetic PCM. Microphone capture, interruption recovery and sustained performance require separate host tests.
