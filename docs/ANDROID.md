# Streaming recognition on Android

[AsrSession](../bindings/android/src/main/java/org/speechruntime/AsrSession.java) wraps the optional [v1 C recognizer](ASR-FFI.md) in Java 8. Compile its [JNI source](../bindings/android/src/main/c/speech_asr_jni.c) alongside the PCM bridge to expose both APIs from `speech_pcm_jni`. For a PCM-only build, use the [existing PCM commands](MOBILE.md#android-java-and-jni).

## Drive a session

Run the whole session on one dedicated worker thread. Model loading, inference, draining and release are synchronous. The [host](MOBILE.md#host-contract) handles device callbacks, resampling and discontinuities. Start a new session after lost input or a language change.

```java
import java.nio.ByteBuffer;
import java.util.function.Consumer;
import org.speechruntime.AsrSession;

class Recognizer {
    static void recognize(String modelDir, Iterable<ByteBuffer> blocks, Consumer<String> onEvent) {
        try (AsrSession session = AsrSession.open(modelDir, "zh-Hans", 1)) {
            for (ByteBuffer block : blocks) {
                session.push(block);
                session.drain(onEvent);
            }
            session.finish();
            if (session.drain(onEvent) != AsrSession.Drain.DONE) {
                throw new IllegalStateException("Expected a terminal ASR event");
            }
        }
    }
}
```

- Pass an absolute directory of [verified model data](ASR.md#install-the-public-assets-explicitly), `en`, `zh-Hans` or `zh-Hant`, and 1–32 decoder threads. Select the trusted ABI 10 engine separately at process startup with `SPEECH_TINYASR_LIBRARY` or use the [static build](ASR-FFI.md#mobile-build-checks).
- Supply short blocks of contiguous 16 kHz mono floats in [−1, 1]. Use `ByteBuffer.allocateDirect(...).order(ByteOrder.nativeOrder())`. Set position and limit to a nonempty, four-byte-aligned range. Keep the bytes immutable during `push`. You can reuse the range as soon as `push` returns. It preserves the position and limit.
- Drain after each push. The consumer receives an independent string per UTF-8 JSONL snapshot, including LF. On Android, read fields with `new org.json.JSONObject(line)`, e.g. `getLong("sequence")`, `getString("type")`, `getString("raw_text")` and `getString("stable_text")`. Apply [revisions](ASR.md#drive-a-session) to the current draft and keep submitted text separate. A consumer exception propagates after consuming its line.
- `Drain.EMPTY` means the active session needs input. `finish()` flushes through `final`. To abandon decoding between calls, use `cancel()`, which queues `cancelled` after unread events. Drain through `Drain.DONE` in either case. Closing early discards outstanding work.
- `AsrSession.AsrException.status` carries the [C status](../crates/speech-ffi/include/speech_asr.h). On `BACKPRESSURE` drain and retry the unaccepted push or finish. `WRONG_THREAD` preserves the owner's handle. `FAULTED` and `PANIC` close it. Java rejects heap or wrong-endian input with `IllegalArgumentException`.

## Build the JNI library and headless checks

Run from the repository root with [local Cargo](PLAN.md#local-development), Rust 1.98.0 and JDK 17. Generate the Java 8 classes and C headers once for both platforms.

```powershell
javac --release 8 -Xlint:all -Werror -h target/jni -d target/classes bindings/android/src/main/java/org/speechruntime/HostPcmStream.java bindings/android/src/main/java/org/speechruntime/AsrSession.java bindings/android/tests/PcmSmoke.java bindings/android/tests/AsrSmoke.java
```

These PowerShell commands use Android NDK r27b, API 26 and the runtime-loaded engine. Set `$arch` to `x86_64` for an x86-64 build.

```powershell
$arch = 'aarch64'
cargo build --locked --release -p speech-ffi --features tinyasr --target "$arch-linux-android"
$sdk = Join-Path $env:LOCALAPPDATA 'Android/Sdk'
$ndkBin = Join-Path $sdk 'ndk/27.1.12297006/toolchains/llvm/prebuilt/windows-x86_64/bin'
& "$ndkBin/clang.exe" "--target=$arch-linux-android26" -std=c11 -Wall -Wextra -Werror -Icrates/speech-ffi/include -Itarget/jni -fPIC -shared '-Wl,--no-undefined,--exclude-libs,ALL' bindings/android/src/main/c/speech_pcm_jni.c bindings/android/src/main/c/speech_asr_jni.c "target/$arch-linux-android/release/libspeech_ffi.a" '-Wl,-z,max-page-size=16384' -ldl -llog -lm -o "target/$arch-linux-android/release/libspeech_pcm_jni.so"
jar cf target/smokes.jar -C target/classes .
& "$sdk/build-tools/36.0.0/d8.bat" --min-api 26 --lib "$sdk/platforms/android-36/android.jar" --output target/smokes.zip target/smokes.jar
```

For an app, include `bindings/android/src/main/java` and put the ARM64 JNI library under `src/main/jniLibs/arm64-v8a/`. Keep native method names and their classes during shrinking. Add `-keep class org.speechruntime.AsrSession { native <methods>; }` alongside the PCM rule.

For a headless ART run, use a local directory containing `smokes.zip`, both matching shared libraries, a `models/` data directory and [synthetic signed 16-bit little-endian mono 16 kHz speech](ASR.md#reproduce-the-synthetic-speech-check). Run both tests in an Android shell from that directory.

```sh
export SPEECH_TINYASR_LIBRARY="$PWD/libtinyasr.so"
dalvikvm -Xcheck:jni -Djava.library.path="$PWD" -cp smokes.zip PcmSmoke
dalvikvm -Xcheck:jni -Djava.library.path="$PWD" -cp smokes.zip AsrSmoke "$PWD/models" en "$PWD/en.pcm"
```

## Desktop JVM verification

Use x64 Developer PowerShell with `JAVA_HOME` set. Follow the [C setup](ASR-FFI.md#windows-verification) for the trusted DLL, model directory and synthetic files. Reuse the classes and headers above.

```powershell
cargo build --locked -p speech-ffi --features tinyasr
cl.exe /nologo /std:c11 /W4 /WX /MD /LD /Icrates/speech-ffi/include /Itarget/jni "/I$env:JAVA_HOME/include" "/I$env:JAVA_HOME/include/win32" bindings/android/src/main/c/speech_pcm_jni.c bindings/android/src/main/c/speech_asr_jni.c /Fotarget/jni/ /Fetarget/jni/speech_pcm_jni.dll /link target/debug/speech_ffi.lib kernel32.lib ntdll.lib userenv.lib ws2_32.lib dbghelp.lib
java -Xcheck:jni '-Djava.library.path=target/jni' -cp target/classes PcmSmoke
java -Xcheck:jni '-Djava.library.path=target/jni' -cp target/classes AsrSmoke --model-free
foreach ($language in 'en','zh-Hans','zh-Hant') {
    $pcm = Join-Path $PWD ('local-data/' + $language.Split('-')[0] + '.pcm')
    java -Xcheck:jni '-Djava.library.path=target/jni' -cp target/classes AsrSmoke $env:SPEECH_TINYASR_MODELS $language $pcm
    if ($LASTEXITCODE) { throw "Java recognition failed for $language" }
}
```

[AsrSmoke](../bindings/android/tests/AsrSmoke.java) exercises wrong-thread release, backpressure, cancellation with unread events and a fresh session with 997-sample pushes. It checks source time, event order, partial and stable text and a single final. Stdout contains only the completed session's UTF-8 JSONL. The summary goes to stderr.

On Windows 11 x64 (Core i7-12700H, JDK 17, debug SDK, one decoder thread), the [synthetic Android fixtures](VALIDATION.md#android) produced 18 events for 79,360 English samples. The same 101,920 Mandarin samples produced 19 events for `zh-Hans` and 17 for `zh-Hant`. Event counts depend on decoder refresh timing. Final raw text, stable text and source time matched the C consumer and the CLI's `asr --file ... --verbatim` path in all three runs. Both Android builds cross-linked with 13 JNI exports and 16 KiB ELF load alignment. See the [verification record](VALIDATION.md#android) for device coverage.
