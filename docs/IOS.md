# Streaming ASR from Swift

Build the [local Swift package](MOBILE.md#ios-swift-package) with Swift 5.9 or later and iOS 15 or later. Both XCFramework slices need `speech-ffi --features tinyasr` and all three C headers. The package also exposes [HostPCMStream](../bindings/ios/Sources/SpeechRuntime/HostPCMStream.swift) for timestamped capture and render validation. The host supplies contiguous, resampled 16 kHz mono floats to the separate recognizer.

## Run a session

Use one dedicated worker for the entire synchronous [ASRStream.withSession](../bindings/ios/Sources/SpeechRuntime/ASRStream.swift) scope. Serialize creation, every operation and release on that thread. An actor or serial dispatch queue can move between native threads. Opening on the main thread throws `ASRError.mainThread`. Keep the audio callback limited to bounded, preallocated transfers. Route control requests to the worker between blocks.

Provide an absolute, app-readable directory of verified model assets, one language (`.en`, `.zhHans` or `.zhHant`) and 1–32 decoder threads. The host supplies a trusted matching engine separately via static linkage or `SPEECH_TINYASR_LIBRARY`. [Engine and asset requirements](ASR-FFI.md#mobile-build-checks)

The host's `next` takes a block or control message from a bounded queue. `receive` runs on the worker and can forward owned receipts to the UI.

```swift
import Foundation
import SpeechRuntime

enum Input: Sendable {
    case samples([Float])
    case finish
    case cancel
}

func recognize(directory: String, next: @escaping @Sendable () -> Input,
               receive: @escaping @Sendable (Result<ASRReceipt, Error>) -> Void) {
    Thread.detachNewThread {
        do {
            try ASRStream.withSession(modelDirectory: directory, language: .en) { stream in
                while true {
                    let receipt: ASRReceipt
                    switch next() {
                    case .samples(let block):
                        receipt = try block.withUnsafeBufferPointer { try stream.push($0) }
                    case .finish:
                        receipt = try stream.finish()
                    case .cancel:
                        receipt = try stream.cancel()
                    }
                    receive(.success(receipt))
                    if receipt.state == .done { return }
                }
            }
        } catch {
            receive(.failure(error))
        }
    }
}
```

- Lend a short, nonempty block of finite samples in [-1, 1] until `push` returns. A successful push accepts the entire block. After lost audio or a language change, start a fresh session. [Mobile lifecycle](MOBILE.md#host-contract)
- Read `acceptedSamples` and process `events` in order. The wrapper drains each operation through `.needsInput` or `.done`. Several events can share an observation timestamp. Sequence orders events within one session, and source time advances 62,500 ns per accepted sample.
- `rawText` includes the provisional suffix. A commit advances `stableText`. A replacement revises the recognition snapshot explicitly. Preserve submitted text separately. An EOU reports a pause probability. [Event types](../bindings/ios/Sources/SpeechRuntime/ASREvent.swift) · [Revision rules](ASR.md#drive-a-session)
- `finish` flushes through one final event. `cancel` drops provisional text and returns a cancelled event. Returning or throwing from the scope releases the handle and abandons unfinished work. Any retained stream is then closed.
- `ASRError.status` carries a [native status code](../crates/speech-ffi/include/speech_asr.h). Wrong-thread calls return 25. Invalid arguments, invalid frames and backpressure consume zero samples. After a fault, panic or unreadable event, exit the scope. The decoder may already have advanced.

## Verify on a Mac

The [hosted run at `483a97c`](https://github.com/CaiZongyuan/speech-runtime/actions/runs/52552060327/job/162596695826) compiled the ARM64 test bundle and ran model-free tests on an Intel iPhone 16 simulator with iOS 18.5. The decoder test needs locally installed assets and was skipped in CI.

After generating the XCFramework, set `SIMULATOR_UDID` to an available ARM64 destination from `xcodebuild -showdestinations -scheme SpeechRuntime` in `bindings/ios`. Run from that directory.

```sh
xcodebuild -scheme SpeechRuntime -destination "platform=iOS Simulator,id=$SIMULATOR_UDID" ARCHS=arm64 test
```

The default suite covers [PCM lifecycle](../bindings/ios/Tests/SpeechRuntimeTests/HostPCMStreamTests.swift), [synthetic event decoding](../bindings/ios/Tests/SpeechRuntimeTests/ASREventTests.swift), main-thread rejection, invalid options and a missing model. The [opt-in decoder test](../bindings/ios/Tests/SpeechRuntimeTests/ASRStreamTests.swift) requires `SPEECH_TINYASR_MODELS` in the test process and a matching engine. It checks cancellation after 639 silent samples, finalization after 16,037 samples in a second session and cleanup on return and throw. Cross-compilation and C module checks cover build contracts only. Simulator execution and physical iPhone audio tests require separate evidence.
