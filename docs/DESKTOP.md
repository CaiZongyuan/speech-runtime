# Desktop development host

[Desktop plan](PLAN.md#desktop-reference-app) · [SDK contract](CORE.md) · [Native Shell decision](adr/0002-native-shell-desktop-host.md)

The optional [desktop app](../apps/desktop/) reviews local ASR snapshots and inspects scheduler traces. Its [Windows executable](../apps/desktop/native/) embeds the Rust SDK. The UI package and Cargo workspace live under the app so the [root SDK checks](../README.md#run-the-m0-checks) run independently.

## Reproduce

Start at the repository root with Rust 1.98.0 and the [local Cargo setup](PLAN.md#local-development). First run the headless SDK checks and CLI replay. For the app, use Node 24 and npm 12. The first install needs access to the locked dependencies or populated caches.

```powershell
$env:CARGO_BUILD_JOBS = '3'
cargo test --locked --workspace
cargo run --locked -p speech-cli -- conformance
cargo run --locked -p speech-cli -- replay --trace benchmarks/fixtures/cancellation-v1.jsonl
cargo run --locked -p speech-cli -- models verify

cd apps/desktop
npm ci
npm test
npm run build
cd native
cargo test --locked --lib
```

For Windows x64, install MSVC C++ build tools, the Windows SDK and the WebView2 Runtime. Build the UI before enabling `shell`. From `apps/desktop/native` run the following checks. The last command opens the desktop window.

```powershell
cargo fmt --all --check
cargo clippy --locked --features shell --all-targets -- -D warnings
cargo test --locked --features shell
cargo build --locked --features shell
cargo run --locked --features shell
```

For browser development run `npm run dev` from `apps/desktop` and open Vite’s loopback URL. With dependencies installed, the file viewer works offline. The package pins React 19, TypeScript, TanStack Router, Tailwind CSS, Vite, shadcn 4.24.1 and ui-sdk. The button and textarea were adapted from `shadcn init --template vite --base ui-sdk --preset nova --pointer button textarea`. Inter is bundled locally.

## Try a session

- **Open JSONL** accepts a local UTF-8 `.jsonl` or `.ndjson` file. The viewer limits each file to 2 MiB, 4,096 records and 64 KiB per line. A rejected load preserves the current session. Use **Settings** for English, Simplified Chinese or Traditional Chinese and adjust the presentation interval. The interval controls inspection speed. Original observation times remain in the trace.
- **Dictation** shows the stable prefix and an underlined provisional suffix. Drafts follow raw snapshots until edited. An edit detaches the entire draft. Later changes appear in the raw view for review. **Use latest transcript** explicitly resumes following. Undo and redo keep up to 50 edit steps. **Submit locally** freezes the text and source revision in memory. **New session** or a replacement file asks before discarding edits or a submission. Only language and pace persist. Reloading clears the session. Copying requires the copy action and host clipboard access.
- **Live events** shows observed rows newest first. Expand a row for its payload. Pause, step, resume or replay the presentation. Open the shared [cancellation fixture](../benchmarks/fixtures/cancellation-v1.jsonl) to inspect two late rejections, one cancellation and the duplicate receipt. Only `rendered` events count toward the 480 frames. In a browser these are recorded outcomes. In NSH, Rust recomputes [scheduler v1](../benchmarks/README.md) actions and checks every result, queue depth and final idle state before presenting the file.
- **Run cancellation sample** in NSH uses the same fixture. For each accepted synthetic render receipt, the host passes a 240-frame, 24 kHz mono test pulse through `HostAudioStream` and meters it locally. The waveform shows peak levels from rows 4 and 13. The test pulse stays in memory. Imported scheduler metadata carries no audio levels.

### ASR input

Use one session per file. Every row has contiguous nonnegative integer `sequence`, nondecreasing integer `revision`, `type` (`partial`, `commit`, `replace`, `eou` or `final`), and complete string snapshots `raw_text` and `stable_text`. The stable text must prefix the raw text. A final row ends the stream. Optional `text` is event detail. Optional `session_id` must be consistent. If present, `available_ns` progresses monotonically and must cover `source_ns`. Integer fields must fit JavaScript safe integers.

For a waveform include a normalized `level` or a chronological `levels` array of up to 256 peaks in [0, 1]. The transport uses the latest 96 observed peaks and shows an empty meter for traces without levels. ASR files stay in the UI. The viewer performs no recognition, cleanup, automatic range merging or audio capture.

## Native boundary and checks

[NSH 152dd309](https://github.com/longbridge/nsh/tree/152dd3098499afd415371adbff4e603ac2efea47) registers `app-assets://app/` on the first WebView. The [resource handler](../apps/desktop/native/src/shell.rs) serves the embedded entry point for `/`, `/developer/events` and `/settings` plus the specific build assets. Rebuild the binary after UI changes. The [bridge](../apps/desktop/native/src/lib.rs) accepts version 1 JSON messages with a numeric request ID and a `sample` or `verify` command. Each request owns its scheduler and completes before returning events and peak metadata or an error. The UI paces rows locally, ignores unrelated IDs and expires a request after eight seconds. The host accepts trace contents instead of paths. PCM stays in Rust.

Windows x64 verification used Rust 1.98.0, huacnlee/cargo 0.103.0-6, Node 24.18.0 and npm 12.0.2. The SDK and CLI checks, frontend tests and production build, Rust bridge tests, bundled route checks and Windows link passed. Headless Chromium exercised a local ASR file, protected edits, submission, the scheduler fixture and nested route reload with the built assets served by request interception. The browser test used synthetic inputs. The native WebView2 window, offline native startup and reload, OS clipboard, real devices and live shutdown remain unverified. To smoke-test the window, disconnect networking, launch the built executable, run the sample, open Live events, refresh and load the fixture again. The host opens no device, model or long-lived engine session. Packaging and redistribution review remain separate.
