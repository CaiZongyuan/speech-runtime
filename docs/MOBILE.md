# Mobile audio, scheduling and streaming recognition

Android and iOS hosts own permissions, audio sessions, devices, clock mapping and callback scheduling. The [PCM API](../crates/speech-ffi/include/speech_pcm.h) validates borrowed blocks. The [scheduler API](../crates/speech-ffi/include/speech_scheduler.h) tracks requests, receipts, cancellation and engine release on a control worker. [C lifecycle and fixture tests](../crates/speech-ffi/README.md)

For recognition, run [Android `AsrSession`](ANDROID.md) or [Swift `ASRStream.withSession`](IOS.md) on a dedicated worker. Both call the [v1 C recognizer](ASR-FFI.md) with contiguous 16 kHz mono float PCM. Use the host's validated clock and resampler to prepare blocks. After a gap, discard stale input and start a new recognition session.

## Host contract

1. Open one `HostAudioStream::new(clock)` per direction after obtaining device access. Bind each callback to its original `ClockId`. Serialize control and PCM for each stream. Keep device work and queue management outside the core.
2. Pass borrowed, interleaved `Pcm::I16` or `Pcm::F32` to `AudioFrame::new(pcm, sample_rate, channels, position)`. In `FramePosition` count offsets in multichannel frames and map each block start to strictly increasing host monotonic nanoseconds across device restarts. Construction checks layout and range bounds. `accept` checks ordering and returns the accepted frame count. Both operate in constant time without allocation. The host may reuse the buffer immediately. A rejection preserves the cursor for retry.
3. Keep callback buffers preallocated and bounded. Report drops with the missing range from `next_frame()` to the next block's `first_frame` and mark that block discontinuous. For playback supply actual post-gain output including silence. The final queue owner separately enforces cancellation and reports delivery by request, segment and rendered range. [Core SDK](CORE.md#two-ways-to-supply-audio)
4. Call `suspend` on affected streams for `RouteChanged`, `Interruption` or `Background`. Stop device I/O and discard stale queued blocks. The first cause stays visible. Track overlapping restrictions in the host. Call `fault` on permission loss or device failure, then `reset` after resolving it. Reset leaves the stream stopped.
5. Once all restrictions clear and the device is ready, explicitly `resume` with a strictly larger clock ID. Flag the first block with `discontinuity: true`. Its format and offset may change. Reset downstream resampling and echo alignment on a break.

## Reproduce the synthetic checks

Activate [local Cargo](PLAN.md#local-development) and install the listed Rust targets with `rustup target add`. Run from the workspace root.

```sh
cargo fmt -p speech-core --check
cargo test --locked -p speech-core
cargo clippy --locked -p speech-core --all-targets -- -D warnings
cargo build --locked -p speech-core --lib --target aarch64-linux-android --target aarch64-apple-ios --target aarch64-apple-ios-sim --target wasm32-unknown-unknown
```

The [public consumer](../crates/speech-core/tests/host_pcm.rs) checks this synthetic route change with independent input and output clocks.

| Host observation | Expected result |
| --- | --- |
| At 0 ms, 160 mono capture frames on clock 1 and 480 stereo playback frames starting at offset 480 on clock 2 | Next offsets 160 and 960 |
| Suspend output, submit late playback and continue capture at 10 ms | Playback rejected, capture reaches 320 |
| Resume output on clock 3 and retry clock 2 | `WrongClock` |
| At 20 ms, 240 mono silence frames at offset 0 on clock 3 | `MissingDiscontinuity` until marked, then next offset 240 |

## Mobile library checks

Run from the workspace root. The Windows checks use Rust 1.98.0, x64 MSVC, JDK 17 and Android NDK r27b (27.1.12297006). The two Apple archives target distinct platforms even though both use ARM64.

```powershell
rustup target add aarch64-linux-android aarch64-apple-ios aarch64-apple-ios-sim
cargo build --release --locked -p speech-ffi --target aarch64-linux-android --target aarch64-apple-ios --target aarch64-apple-ios-sim
$ndkBin = Join-Path $env:LOCALAPPDATA 'Android/Sdk/ndk/27.1.12297006/toolchains/llvm/prebuilt/windows-x86_64/bin'
& "$ndkBin/clang.exe" --target=aarch64-linux-android26 -std=c11 -Wall -Wextra -Werror -Icrates/speech-ffi/include crates/speech-ffi/tests/smoke.c target/aarch64-linux-android/release/libspeech_ffi.a '-Wl,-z,max-page-size=16384' -ldl -llog -lm -o target/aarch64-linux-android/release/speech_smoke
& "$ndkBin/clang.exe" --target=aarch64-linux-android26 -std=c11 -Wall -Wextra -Werror -Icrates/speech-ffi/include crates/speech-ffi/tests/conformance.c target/aarch64-linux-android/release/libspeech_ffi.a '-Wl,-z,max-page-size=16384' -ldl -llog -lm -o target/aarch64-linux-android/release/speech_conformance
```

| Target | Verified scope | Still to verify |
| --- | --- | --- |
| Windows x64 | MSVC C11 PCM caller (33 checks), scheduler caller matching all 16 fixture records, desktop JVM synthetic JNI lifecycle | Physical audio interruption and route changes |
| Android ARM64 | NDK r27b link with 16 KiB alignment. PCM, scheduler, Java PCM lifecycle and C recognition on OnePlus PHK110 | Java recognition on ARM64, app integration, audio routes, calls and thermal soak |
| Android x86-64 emulator | Android 16 ART with JNI checks, streaming Java ASR in all three language modes | Physical audio and device performance |
| iOS device and simulator | ARM64 release archives and Apple SDK C link, XCFramework, model-free Swift checks on an x86-64 iPhone 16 simulator running iOS 18.5 | Swift recognition with local assets and audio validation on a physical iPhone |

The [CI workflow](../.github/workflows/ci.yml) includes Android and Apple SDK C link jobs. The [Windows C instructions](../crates/speech-ffi/README.md#windows-c-smoke-test) run the synthetic consumers. The 25 C symbols comprise nine PCM, thirteen scheduler and three ticket functions. Enabling `tinyasr` adds [seven recognizer functions](ASR-FFI.md). See the [device evidence](VALIDATION.md#android) for test inputs and scope.

### Android Java and JNI

[HostPcmStream](../bindings/android/src/main/java/org/speechruntime/HostPcmStream.java) owns one native handle. Use try-with-resources on a serialized worker. Its [JNI bridge](../bindings/android/src/main/c/speech_pcm_jni.c) borrows the remaining bytes of a direct, native-order `ByteBuffer`. Set position and limit to the exact interleaved range, aligned to the sample width. Keep the buffer immutable until return. Pass nonnegative clock IDs, frame offsets and timestamps. A `PcmException` exposes the numeric C status, and a panic closes the handle. The synchronized wrapper belongs off the device callback.

For PCM alone, build the Java classes and generated JNI header first. Reuse the Android archive and `$ndkBin` above. The Android library targets `arm64-v8a` with API 26 as its minimum. For the combined library with 13 JNI exports, follow the [recognition build](ANDROID.md).

```powershell
javac --release 8 -Xlint:all -Werror -h target/jni -d target/jni bindings/android/src/main/java/org/speechruntime/HostPcmStream.java bindings/android/tests/PcmSmoke.java
& "$ndkBin/clang.exe" --target=aarch64-linux-android26 -std=c11 -Wall -Wextra -Werror -Icrates/speech-ffi/include -Itarget/jni -fPIC -shared '-Wl,--no-undefined,--exclude-libs,ALL' bindings/android/src/main/c/speech_pcm_jni.c target/aarch64-linux-android/release/libspeech_ffi.a '-Wl,-z,max-page-size=16384' -ldl -llog -lm -o target/aarch64-linux-android/release/libspeech_pcm_jni.so
& "$ndkBin/llvm-readelf.exe" -l target/aarch64-linux-android/release/libspeech_pcm_jni.so
& "$ndkBin/llvm-nm.exe" -D -g --defined-only target/aarch64-linux-android/release/libspeech_pcm_jni.so
```

Add `bindings/android/src/main/java` to the app's Java source directories and put `libspeech_pcm_jni.so` under `src/main/jniLibs/arm64-v8a/`. Keep the class and native method names when shrinking, for example with `-keep class org.speechruntime.HostPcmStream { native <methods>; }`. Use a separate stream per direction and call `close()` after the producers stop.

The [headless lifecycle test](../bindings/android/tests/PcmSmoke.java) also runs on Windows against a desktop build of the same JNI source. In x64 Developer PowerShell with `JAVA_HOME` pointing to the JDK, run the Java compilation above, then run these commands.

```powershell
cargo build --locked -p speech-ffi
cl.exe /nologo /std:c11 /W4 /WX /MD /LD /Icrates/speech-ffi/include /Itarget/jni "/I$env:JAVA_HOME/include" "/I$env:JAVA_HOME/include/win32" bindings/android/src/main/c/speech_pcm_jni.c /Fotarget/jni/speech_pcm_jni.obj /Fetarget/jni/speech_pcm_jni.dll /link target/debug/speech_ffi.lib kernel32.lib ntdll.lib userenv.lib ws2_32.lib dbghelp.lib
java -Xcheck:jni "-Djava.library.path=target/jni" -cp target/jni PcmSmoke
```

### iOS Swift package

On a Mac with Xcode and Swift 5.9 or newer, build the local XCFramework **before** opening the [Swift package](../bindings/ios/Package.swift). Start with a fresh output path for `CSpeechRuntime.xcframework`. Use the two platform slices and the same headers and module map for both. The commands target iOS 15 or later.

```sh
rustup target add aarch64-apple-ios aarch64-apple-ios-sim
cargo build --release --locked -p speech-ffi --features tinyasr --target aarch64-apple-ios --target aarch64-apple-ios-sim
mkdir -p bindings/ios/build/Headers
cp bindings/ios/include/module.modulemap crates/speech-ffi/include/*.h bindings/ios/build/Headers/
xcodebuild -create-xcframework \
  -library "$PWD/target/aarch64-apple-ios/release/libspeech_ffi.a" -headers "$PWD/bindings/ios/build/Headers" \
  -library "$PWD/target/aarch64-apple-ios-sim/release/libspeech_ffi.a" -headers "$PWD/bindings/ios/build/Headers" \
  -output "$PWD/bindings/ios/build/CSpeechRuntime.xcframework"
cd bindings/ios
xcodebuild -scheme SpeechRuntime -destination 'generic/platform=iOS Simulator' ARCHS=arm64 build-for-testing
```

Add `bindings/ios` as a local package in Xcode and link its `SpeechRuntime` product. Run [HostPCMStreamTests](../bindings/ios/Tests/SpeechRuntimeTests/HostPCMStreamTests.swift) with an ARM64 simulator destination. [HostPCMStream](../bindings/ios/Sources/SpeechRuntime/HostPCMStream.swift) serializes calls with a lock. On a worker, pass a borrowed `UnsafeBufferPointer<Int16>` or `UnsafeBufferPointer<Float>` and a `PCMFrame`. Use `withUnsafeBufferPointer` for arrays. Wrap only initialized interleaved samples. Handle `PCMError.status` using the C header codes. A panic closes the stream. Call `close()` after stopping producers.

The [Swift recognition guide](IOS.md) includes a worker example and simulator test commands. The [CI workflow](../.github/workflows/ci.yml) adds an x86-64 simulator slice for Intel runners, compiles for ARM64 and selects an available iPhone simulator for the model-free suite.

## Pending real-device checks

- **Android** — Declare and request `RECORD_AUDIO` at runtime. Exercise denial, revocation, audio focus loss during playback, an incoming call, backgrounding and headset or Bluetooth rerouting. Recheck permission, focus and the active device format before resuming.
- **iOS** — Supply `NSMicrophoneUsageDescription` and request recording permission in the app. Exercise denial, `AVAudioSession` interruption and route-change notifications, backgrounding and media services reset. Reactivate the session and query the negotiated format before resuming.
- **Both** — Verify capture stops in the background, stale callbacks fail, and playback resumes only when authorized. Record device, OS, route, rate, channels, clock transitions, observed gaps and hardware buffering. Keep raw audio out of diagnostics.
