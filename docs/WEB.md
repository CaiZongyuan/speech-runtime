# Web and Node host SDK

The experimental [browser](../bindings/web/browser.mjs) and [Node](../bindings/web/node.mjs) ES modules load the same [Rust WASM library](../crates/speech-wasm). Each `openRuntime()` creates an isolated `HostAudioStream`, `Transcript` and `Scheduler`. The SDK checks PCM continuity, applies caller-supplied text revisions and tracks output receipts and cancellation. The optional `openTinyAsr()` adapter runs a separately staged recognition engine locally in a Worker. [Core contract](CORE.md) · [Portability #2](https://github.com/CaiZongyuan/speech-runtime/issues/2)

## Build and verify

Run from the repository root with Rust 1.98.0 and Node 24.18.0. Use the [local Cargo setup](PLAN.md#local-development). Cargo resolves the workspace's pinned Serde dependencies. Node runs the TypeScript example directly. The optional static type check uses TypeScript 5.9.3.

```sh
rustup target add wasm32-unknown-unknown
cargo build --release -p speech-wasm --target wasm32-unknown-unknown
cargo test --locked -p speech-wasm
cargo run --locked -p speech-cli -- replay --trace benchmarks/fixtures/cancellation-v1.jsonl
node --test bindings/web/runtime.test.mjs bindings/web/browser.test.mjs
node bindings/web/example.mts
npm exec --yes --package=typescript@5.9.3 -- tsc --noEmit --strict --module nodenext --target es2022 bindings/web/example.mts bindings/web/browser.d.mts
```

On Windows 11 x64, Node executed the release WASM with synthetic mono and stereo PCM. The Rust and Node checks match the [16-step CLI trace](../benchmarks/fixtures/cancellation-v1.jsonl), including both stale rejections, duplicate render receipt, cutoff and separate engine release. The browser tests run the Worklet and Worker handlers in Node with simulated browser APIs, transferable buffers and the same WASM. They cover ordered acceptance, buffer exhaustion, denied and delayed permission, stale callbacks, route changes and background stop. Browser compatibility, hardware timing, real microphone permissions and device changes still need testing in Chromium, Firefox and Safari.

## Embed the SDK

The [Node example](../bindings/web/example.mts) imports `openRuntime` from `./node.mjs`. Browser code can import it from `./browser.mjs`. Node reads the release artifact under `target/wasm32-unknown-unknown/release/`. The browser fetches `./build/speech_wasm.wasm` relative to the module. Pass `{ wasm }` to override the local file path or same-origin URL. The [TypeScript declarations](../bindings/web/runtime.d.mts) list the accepted commands and return values.

```js
import { openRuntime } from "./browser.mjs";

const host = await openRuntime({ session: 7, clock: 1n });
const frame = {
  samples: new Float32Array(480), sampleRate: 48000, channels: 1,
  clock: 1n, firstFrame: 0n, timestampNs: 0n,
};
host.accept(frame); // 480 synthetic frames
host.suspend("route_changed");
host.resume(2n);
host.accept({ ...frame, clock: 2n, timestampNs: 10_000_000n, discontinuity: true });
host.close();
```

- `accept` copies up to 32,768 interleaved `Float32Array` or `Int16Array` samples into private WASM memory for one synchronous call. The caller can reuse the buffer on return. The return value counts frames across all channels. A rejected block throws and leaves the cursor available via `stream()` for retry. Send larger inputs as ordered blocks.
- Supply exact unsigned 64-bit audio clocks, offsets and nanoseconds as `bigint` or safe integers. Advance the timestamp on every accepted block, including across a restart. Mark gaps. Use `suspend` followed by `resume` with a newer clock for route or format changes. After `fault`, call `reset` before resuming. Mark the first resumed block discontinuous.
- `apply(session, revision, update)` accepts contiguous revisions starting at one. `partial` replaces the provisional suffix, `commit` appends stable text and replaces the suffix, and `replace` revises the whole recognition text. `submitTranscript()` returns a detached, frozen submission. The default text limit is 16,384 UTF-8 bytes. Each serialized control command fits in 65,536 bytes. Supply session IDs, revision numbers and scheduler fields as safe integers.
- `schedule(input)` takes a `speech.scheduler.v1` command. Read `result.Ok` for ordered events or `result.Err` for a rejection such as `busy`, `backpressure` or `stale`. Defaults match the fixture with one running call, one waiting request and two pending blocks per request. `pcm` reserves an output range. The host owns the samples and submits `render` only after actual delivery. Honor `invalidated` immediately, discard pending output before a successful `cutoff`, and send `release` when the engine returns. `end` checks for idle. Settle outstanding work before `close()` drops the instance reference.

## Browser setup

The browser creates a Blob worker from the verified script bytes and needs `worker-src blob:` in a restricted Content Security Policy. The Node wrapper passes the verified bytes directly to a worker thread. Recognition has a one-hour session limit and a 120-second uncommitted window. On `SessionLimit`, finish and reopen before submitting the unaccepted block.

Copy the artifact into the ignored browser build directory. Use these commands in PowerShell.

```powershell
New-Item -ItemType Directory -Force bindings/web/build
Copy-Item target/wasm32-unknown-unknown/release/speech_wasm.wasm bindings/web/build/
```

In a POSIX shell, use the following commands.

```sh
mkdir -p bindings/web/build
cp target/wasm32-unknown-unknown/release/speech_wasm.wasm bindings/web/build/
```

Serve `bindings/web/` on loopback or HTTPS with JavaScript MIME types for `.mjs` files. For example, Python 3 can serve this directory locally.

```sh
python -m http.server 8000 --bind 127.0.0.1 --directory bindings/web
```

## Opt-in TinyASR recognition

Use Node 24 or a secure browser context with Worker, Web Crypto and WebAssembly SIMD support. The [setup script](../bindings/web/setup-tinyasr.mjs) reads the exact Git objects for [TinyASR web at `8bdecc4d`](https://github.com/dkaraush/tinyasr/tree/8bdecc4d2bdd3eb53f3c7961372f8b102ea86dd0/web). A partial clone can fetch those objects on demand. Supply a local directory containing uncompressed `silero_vad.onnx` and `zh.tzf` or `en-ru-uk.tzf` from the [pinned models](https://github.com/dkaraush/tinyasr/tree/8bdecc4d2bdd3eb53f3c7961372f8b102ea86dd0/models). Model acquisition is a separate user action.

After building `speech-wasm`, run the following from the main checkout. In a linked worktree, replace the two directory arguments with paths into the main checkout. The first command prepares both Chinese scripts. Repeat setup with `en` to add English.

```sh
node bindings/web/setup-tinyasr.mjs .references/tinyasr models/cache/tinyasr zh-Hans
node bindings/web/tinyasr-smoke.mjs zh-Hans
node bindings/web/tinyasr-smoke.mjs zh-Hant
node bindings/web/setup-tinyasr.mjs .references/tinyasr models/cache/tinyasr en
node bindings/web/tinyasr-smoke.mjs en
```

Setup verifies byte lengths and SHA-256 digests, extracts the upstream page's `threads-src` and `worker-src` scripts, and stages the classic Worker, single-thread `tinyasr.wasm`, Silero VAD and selected model under ignored `bindings/web/build/tinyasr/`. Both entry points check the [asset pins](../bindings/web/tinyasr-assets.mjs) on open. The browser reads these files from the same origin. Keep this directory local. TinyASR identifies its engine and models as GPL-3.0-or-later with an app-store permission and the Silero dependency as MIT. Redistribution requires separate review. [Upstream terms](https://github.com/dkaraush/tinyasr/blob/8bdecc4d2bdd3eb53f3c7961372f8b102ea86dd0/README.md#license) · [App-store permission](https://github.com/dkaraush/tinyasr/blob/8bdecc4d2bdd3eb53f3c7961372f8b102ea86dd0/LICENSE-EXCEPTION.md)

For the [browser file sample](../bindings/web/tinyasr.html), complete [browser setup](#browser-setup), then open `http://127.0.0.1:8000/tinyasr.html`, select a short local clip and a staged language, and press **Transcribe**. Web Audio decodes the entire clip at 16 kHz. The sample sends the first channel in 320 ms blocks and displays the provisional suffix in italics. In Node use the same interface with mono 16 kHz `Float32Array` input.

```js
import { openTinyAsr } from "./node.mjs";

const asr = await openTinyAsr({ language: "zh-Hans" });
try {
  const pcm = new Float32Array(16000); // One second of synthetic silence
  for (let i = 0; i < pcm.length; i += 5120) {
    const { accepted, events } = await asr.push(pcm.subarray(i, i + 5120));
    console.log(accepted, events.map(event => event.type));
  }
  const final = await asr.finish();
  console.log(final.revision, final.stable.length);
} finally {
  asr.close();
}
```

- Each session uses one fixed language (`zh-Hans` by default), a dedicated Worker and greedy decoding. Start a new session on a language or audio route change. `push` takes 1–32,768 contiguous samples. The adapter derives timestamps from the accepted sample count and validates each block with `HostAudioStream`. Await each call. Overlapping calls reject with `Busy`.
- Each batch includes raw timed events and the latest Rust transcript. `partial` replaces the provisional suffix with open and tail words, `commit` advances stable text, `replace` replaces the document, and `eou` carries diagnostics. The adapter preserves word joins. Paragraph formatting with tinypar is disabled. `finish()` drains final events before release. `close()` cancels outstanding work and terminates the Worker.
- On Windows 11 x64, Node 24.18.0 ran the staged Worker and engine on silence in all three language modes. The [smoke tests](../bindings/web/tinyasr-smoke.mjs) also exercise the browser entry point with simulated same-origin fetch and Worker APIs in Node. A separate in-memory test used Windows System.Speech at 16 kHz with Microsoft Zira Desktop (English) and Microsoft Huihui Desktop (Mandarin). Both produced nonempty stable text. The Mandarin run delivered a commit during finish. Real browser execution, microphone recognition, accuracy and latency measurements remain pending.

## Opt-in microphone sample

Open `http://127.0.0.1:8000/microphone.html`. The [sample](../bindings/web/microphone.html) requests access only on **Start microphone**. **Stop** works during startup too. A late grant immediately releases its tracks. Device changes, track interruption, backgrounding and audio context suspension end the run. Start explicitly to reopen with a new Worker, a newer clock and a marked first block. The sample handles PCM in memory and displays local counters.

The AudioWorklet copies mono input at the AudioContext rate into eight transferable buffers of 2,048 samples each. It leaves output silent. The main thread forwards buffers in order to the Worker and recycles them after WASM acceptance. If the pool is empty, the next accepted block reports dropped frames and a discontinuity. A quantum larger than the buffer ends capture with an error. Each timestamp estimates the first frame's time from the audio graph's `currentFrame` and a single alignment to `performance.now()`. Hardware capture latency and clock drift remain unmeasured. The sample uses browser-default audio processing and requires neither shared memory nor cross-origin isolation.
