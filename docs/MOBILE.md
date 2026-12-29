# Mobile host PCM (M0)

The portable Rust API checks PCM layout and continuity. Android and iOS hosts own permissions, audio sessions, devices, clock mapping and callback scheduling. The [experimental C header](../crates/speech-ffi/include/speech_pcm.h) exposes the same stream validator through nine versioned symbols. The [C consumer](../crates/speech-ffi/tests/smoke.c) exercises borrowed buffers and interruption recovery. Phone audio and platform lifecycle checks are pending.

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

From Windows x64 with Rust 1.98.0, build an ARM64 static library for each target. The commands below use PowerShell and the Android NDK installed on the reference machine. Select the installed NDK path on other machines.

```powershell
rustup target add aarch64-linux-android aarch64-apple-ios aarch64-apple-ios-sim
cargo build --release --locked -p speech-ffi --target aarch64-linux-android --target aarch64-apple-ios --target aarch64-apple-ios-sim
$ndkBin = Join-Path $env:LOCALAPPDATA 'Android/Sdk/ndk/27.1.12297006/toolchains/llvm/prebuilt/windows-x86_64/bin'
& "$ndkBin/clang.exe" --target=aarch64-linux-android26 -std=c11 -Wall -Wextra -Werror -Icrates/speech-ffi/include crates/speech-ffi/tests/smoke.c target/aarch64-linux-android/release/libspeech_ffi.a '-Wl,-z,max-page-size=16384' -ldl -llog -lm -o target/aarch64-linux-android/release/speech_pcm_smoke
```

| Target | Locally verified | Still to verify |
| --- | --- | --- |
| Windows x64 | MSVC C11 caller, 33 checks passed | Real device interruption and route changes |
| Android ARM64 | Release archive, nine C symbols, NDK r27b API 26 test executable linked with 16 KiB load-segment alignment | JNI application integration and execution on a phone |
| iOS ARM64 and ARM64 simulator | Release archives, nine C symbols per archive and freestanding C header syntax | Link with the Apple SDK, integrate with Swift and run on an Apple device |

Use the library in `target/<triple>/release/` matching the consuming platform. Device and simulator libraries use distinct targets even when both CPUs are ARM64. The [CI workflow](../.github/workflows/ci.yml) includes Android and Apple SDK link jobs. The v1 C probe covers stream validation only. [Windows C commands](../crates/speech-ffi/README.md#windows-c-smoke-test)

## Pending real-device checks

- **Android** — Declare and request `RECORD_AUDIO` at runtime. Exercise denial, revocation, audio focus loss during playback, an incoming call, backgrounding and headset or Bluetooth rerouting. Recheck permission, focus and the active device format before resuming.
- **iOS** — Supply `NSMicrophoneUsageDescription` and request recording permission in the app. Exercise denial, `AVAudioSession` interruption and route-change notifications, backgrounding and media services reset. Reactivate the session and query the negotiated format before resuming.
- **Both** — Verify capture stops in the background, stale callbacks fail, and playback resumes only when authorized. Record device, OS, route, rate, channels, clock transitions, observed gaps and hardware buffering. Keep raw audio out of diagnostics.
