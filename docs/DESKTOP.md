# Desktop development host

[Desktop plan](PLAN.md#desktop-reference-app) · [SDK contract](CORE.md) · [Native Shell decision](adr/0002-native-shell-desktop-host.md)

The optional [Windows desktop app](../apps/desktop/) opens on Realtime. Use the sidebar for Dictation, Model settings, Live events and Settings. The NSH executable embeds the Rust SDK and the local React bundle. The [root SDK checks](../README.md#run-the-m0-checks) run independently.

## Reproduce

Start at the repository root with Rust 1.98.0 and the [local Cargo setup](PLAN.md#local-development). First run the headless SDK checks and CLI replay. For the app, use Node 24 and npm 12. The first install needs access to the locked dependencies or populated caches.

```powershell
$env:CARGO_BUILD_JOBS = '3'
cargo test --locked --workspace
cargo run --locked -p speech-cli -- conformance
cargo run --locked -p speech-cli -- replay --trace benchmarks/fixtures/cancellation-v1.jsonl
cargo run --locked -p speech-cli -- models verify
cargo test --locked -p speech-cli -p speech-tts -p speech-asr --features speech-cli/tinyasr,speech-cli/neutts
cargo run --locked -p speech-cli --features tinyasr,neutts -- clean --text "嗯，不要把 rust 的 timeout 改成 50 ms"

cd apps/desktop
npm ci
npm test
npm run build
cd native
cargo test --locked --lib
cargo test --locked --features speech --lib
```

For Windows x64, install MSVC C++ build tools, the Windows SDK and the WebView2 Runtime. Build the UI before enabling `shell`. It enables the desktop `speech` feature with live audio, TinyASR, NeuTTS, Mili-TTS and the HTTP responder. Model assets are optional for the default headless checks. From `apps/desktop/native` run the following commands. The last command opens the desktop window.

```powershell
cargo fmt --all --check
cargo clippy --locked --features shell --all-targets -- -D warnings
cargo test --locked --features shell
cargo build --locked --features shell
cargo run --locked --features shell
```

For browser development run `npm run dev` from `apps/desktop` and open Vite’s loopback URL. With dependencies installed, the file viewer works offline. The package pins React 19, TypeScript, TanStack Router, Tailwind CSS, Vite, shadcn 4.24.1 and ui-sdk. The button and textarea were adapted from `shadcn init --template vite --base ui-sdk --preset nova --pointer button textarea`. Inter is bundled locally.

## Native speech setup

The Windows bundle includes [component and font notices](../apps/desktop/THIRD_PARTY_NOTICES.md) and Vite's dependency license report at `app-assets://app/licenses.txt`. Review the exact native dependencies and engine assets separately for any release.

Configure the environment of the executable before launch. Use absolute paths and trusted local builds. The host reads installed assets on demand. Starting the window, reviewing a trace and requesting cleanup require no model installation.

- **Speech to text** uses the [TinyASR setup](ASR.md#build-the-pinned-native-engine). Set `SPEECH_TINYASR_MODELS` to the directory containing the selected language pack, Silero VAD and TinyPar. For dynamic loading set `SPEECH_TINYASR_LIBRARY` to the trusted ABI 10 library. The SDK verifies model bytes using the embedded lock. The host uses one inference thread and the default beam of four.
- **NeuTTS Mini 1** is the default. Configure `TTS_LIBRARY`, `TTS_BACKBONE`, `TTS_DECODER`, `TTS_DATA`, `TTS_VOICE`, `TTS_TRANSCRIPT` and `TTS_VOICE_LANGUAGE` privately. Supply a trusted NeuTTS 2.0.1 build with synchronous, same-thread callbacks and an authorized voice with matching metadata. The adapter disables telemetry. The host uses four synthesis threads and seed 42. [Variable table](TTS.md#native-installation-and-private-smoke-test)
- **Mili-TTS** uses the [public Mandarin assets](MILI.md#install-and-run) in `models/cache/mili-tts`. When launching from a different directory, set `SPEECH_MILI_MODELS` to the absolute cache directory. Select **Mili-TTS** under **Speech engine** in Realtime or Dictation and choose Su Qing, Lin Xi or Lu Chuan. The two pages share the selection for this session. Switching back restores the previous NeuTTS language. The monitor shows the engine and voice used for the reply.

## Realtime

Configure TinyASR and the selected synthesis engine. The desktop host and `speech talk` share the [live Rust worker](LIVE.md). Opening the page leaves audio idle. The Web preview shows the layout with microphone controls disabled.

1. Choose the recognition and speech languages. Choose **Refresh audio devices** to enumerate explicit routes, or use the system defaults. Select a response mode.
2. Select **Start conversation**. Both models open before capture. Speak a sentence, pause, then try interrupting a reply. The meters show microphone and output levels. **Transcript** shows the current hypothesis, completed turns, generated replies and interruptions. The orb follows the more active audio channel.
3. **First audio** measures turn decision to first accepted synthesis block. Device submission, acoustic latency and human perception require separate measurements. Transcript text represents generation and may include unplayed speech after an interruption. [Render receipts](LIVE.md#match-generated-words-to-playback)
4. **End conversation** remains available across pages. Ending stops capture, cancels the active reply and waits for workers to finish. An in-flight model call or HTTP read may delay shutdown. One session lasts up to an hour. The recognizer also bounds the window without a commit to 120 seconds. Restart after a device or recognition error.

| Mode | Behavior |
| --- | --- |
| Local echo (default) | Repeat the current turn through local synthesis, with scoped pronunciation hints. |
| Fixed reply | Speak the supplied text after each committed turn. A longer sentence helps test interruption. |
| Configured provider | Choose a provider and model from [Model settings](#model-settings). Each committed turn goes to the selected endpoint using its configured API. |
| Streaming model | Send the committed text to the specified OpenAI-compatible streaming Chat Completions endpoint. HTTPS or loopback HTTP is required. |

For a manually entered server requiring authentication, set `SPEECH_HTTP_ENDPOINT` and `SPEECH_HTTP_API_KEY` in the native process environment before launch. The key is available only to the exact configured URL. The UI accepts an endpoint and model ID. Keep credentials out of both fields. The local modes perform inference on the device.

Both network modes send requests from Rust directly to the configured HTTP destination. A local gateway can forward them upstream. Claude Code, Codex and Pi supply configuration only. Each request is text-only and has no tools. Two controls apply to the next session.

- **Voice-first replies** starts enabled. It requests concise spoken answers. For `glm-5.3-flash`, `glm-5.3` and `glm-5.4` it requests `low` reasoning effort with the field for the selected protocol. Switch it off to use the adapter's original request. The provider chooses the effective setting. [Controls and evidence](PROVIDER-REASONING.md)
- **Include recent turns** starts disabled. When enabled, the next request can include the last three fully played exchanges of this session. A turn enters history only after a nonempty player drains and its receipts settle. Interrupted, failed, silent and oversized turns are omitted. Each side is limited to 4 KiB. The assistant side uses the original text of spoken segments before pronunciation substitution. The monitor shows the exact exchanges attached to each request.

The worker retains up to 24 recent messages with 8,192 UTF-8 bytes per message for display and 96 peaks per channel at 40 ms intervals. Clear the transcript after stopping or start a new session. The dictation draft stays independent. Reload clears the conversation. [Worker tests](../apps/desktop/native/src/live/realtime/tests.rs)

### Inspect a slow or failed reply

Open **Realtime → Monitor** before, during or after a session. The arrows select a recent turn. **Latest** follows new turns. The chart shows the longest measured stage, the current wait and the estimated interval between the end of detected speech and the first device submission. A plus sign marks an ongoing wait. A dash means no observation. The model and speaker start concurrently, so the bars can overlap. [Timing boundaries](LIVE.md#timing-a-reply)

**Request context** shows the committed utterance, protocol, model and origin, any system instruction added by the client, attached history, generated reply and synthesis input after dictionary expansion. Recognition hotwords stay local. The origin excludes paths, query strings and credentials. The monitor distinguishes requested effort from observed reasoning and reports token counts when supplied. Reasoning text never enters the transcript or synthesis. For a failed synthesis, check the segment number, text and numerical engine status when available. A symbols-only reply produces a silent turn and capture continues.

The monitor retains ten turns in memory. Input, reply and speech previews are each capped at 4 KiB per turn. Clearing the transcript or starting a fresh session removes this view. The monitor uses no network requests of its own.

## Model settings

Open **Model settings** in the Windows sidebar. Select a provider under Claude Code, Codex or Pi. Search by model name or ID. If a provider has no model list, enter the ID directly. Check the destination and API protocol, then choose **Use in Realtime**. Press **Start conversation** to begin. Realtime also offers **Configured provider** in the response mode menu.

Discovery runs on a native worker when the catalog first opens. Use **Refresh providers** after editing CLI configuration. The app reads user files and constructs clients locally. Starting a conversation permits the selected provider to receive each turn's text. Local gateways may forward requests upstream. The desktop host owns configuration parsing. The SDK handles streaming Chat Completions, Responses and Anthropic Messages. [HTTP adapter](../crates/speech-runtime/src/responder/http.rs)

| Source | Default location and directory override | Supported configuration |
| --- | --- | --- |
| Claude Code | `~/.claude/settings.json`, `CLAUDE_CONFIG_DIR` | Anthropic URL and key or bearer token, active model, family aliases, `availableModels` and `modelPicker.options`. The context suffix `[1m]` is removed from request IDs. |
| Codex | `~/.codex/config.toml`, `CODEX_HOME` | `model_providers`, profiles, `wire_api`, `env_key`, provider headers, bearer token, built-in OpenAI API key, `model_catalog_json` or `models_cache.json`. Relative catalogs resolve inside the Codex directory. |
| Pi | `~/.pi/agent/`, `PI_CODING_AGENT_DIR` | `models.json`, defaults from `settings.json`, API key entries in `auth.json`, model-specific API and same-origin route overrides. |

The UI receives provider and model metadata, protocol, origin and configuration status. Keys and custom headers stay in Rust. A configured request uses the selected source and ID to look up its destination. HTTP is limited to loopback, and redirects are disabled. API key references can use `$NAME` or `${NAME}`. CLI credential commands and interactive sign-in sessions require separate API credentials. An unavailable provider stays visible with a diagnostic. A malformed file yields a per-source warning.

Each file is limited to 8 MiB. Discovery retains up to 64 providers with 1,024 models each. The app remembers the last applied provider and model IDs. A fresh launch defaults to offline echo. To verify the local catalog without sending requests, run this opt-in check in `apps/desktop/native`. It prints counts and configuration readiness.

```sh
cargo test --locked --features speech --lib installed_provider_inventory -- --ignored --nocapture
```

## Try native speech

1. **Refresh audio devices** lists the local microphones and speakers. Each refresh resets both choices to **System default**. Choose the devices and language before starting. The interface language, recognition language (initially Simplified Chinese) and synthesis language (initially Chinese) are independent.
2. **Start dictation** requests a new session. Confirm replacement of protected edits or a submission. Model setup runs before opening the microphone. When capture starts, the same 16 kHz mono stream drives TinyASR and the meter. Open **Live events** for the ordered SDK snapshots. **Stop dictation** ends capture and flushes accepted audio, including any paragraph replacement and the final snapshot. A setup error leaves the previous draft available.
3. **Clean** follows the SDK’s local cleanup in the draft. **Verbatim** follows the original wording. Both preserve the raw display. A cleanup failure falls back to raw text with an indicator. **Preview cleanup** applies local rules to a typed or imported draft. **Apply cleanup** accepts the result as an undoable edit.
4. **Read draft aloud** takes a snapshot of the current text. The worker segments that input and sends 24 kHz mono PCM to the bounded SDK player. **Stop playback** interrupts generation and queued output. The frame counter estimates source frames from device submissions. Already buffered hardware audio can remain audible after cancellation. The stop control stays available across routes.

### Scoped terms

In **Settings**, paste a [dictionary](../crates/speech-dictation/src/dictionary.rs) in **Dictionary JSON** and optionally enter an **Active project**. Empty dictionary text uses the built-in cleanup rules alone. A project includes global entries and exact project matches. For example, set the project to `sdk` and paste this document.

```json
{"entries":[{"preferred":"Rust","aliases":["rust"],"asr_hints":["Rust"],"project":"sdk"},{"preferred":"PyTorch","aliases":["pytorch"],"pronunciation":"pie torch"}]}
```

Preview `嗯，不要把 rust 的 timeout 改成 50 ms` to see `不要把 Rust 的 timeout 改成 50 ms`. The recognition session takes up to 32 unique explicit hints. The synthesis worker applies pronunciation hints to its own copy. Dictionary input is limited to 256 KiB and cleanup and speech input to 64 KiB each, including expansions. Language preferences, replay pace and the last applied provider and model IDs persist. Text, terms, devices and events are session-local.

## Optional Windows push-to-talk

Build the UI as above, then run the following headless checks in `apps/desktop/native`. The `push-to-talk` feature includes `shell`. The ordinary `shell` build omits the adapter and its Settings controls.

```powershell
cargo clippy --locked --features push-to-talk --all-targets -- -D warnings
cargo test --locked --features push-to-talk
cargo build --locked --features push-to-talk
```

For an authorized manual run, use `cargo run --locked --features push-to-talk` with the TinyASR setup above. The [Windows adapter](../apps/desktop/native/src/live/shortcut.rs) starts disabled on each launch and page reload. Registration, the chosen shortcut and any pending draft live only for the session.

1. Select the microphone and recognition language in **Dictation**. Configure terms in **Settings**. Under **Windows push-to-talk**, choose Shift with F6, F7, F8 or F9 and select **Enable global shortcut**. The armed job reserves the host's single speech slot. Registration alone leaves the microphone closed. Use **Disable shortcut** in the header to cancel and release the slot.
2. Place a collapsed caret in a test edit field. Hold the selected combination and wait for **Listening** on the non-activating overlay before speaking. One 16 kHz stream supplies the live waveform, provisional preview and recognition. Releasing either key ends capture and flushes the session. The shortcut always uses local Clean mode. Esc cancels the current attempt, including during finalization before dispatch.
3. Only a successful final snapshot can be inserted. When verification fails or delivery is uncertain, registration ends and **Shortcut draft** appears in Settings and the sidebar. Check the destination before using the text. Select it manually or choose **Append to draft** for an undoable edit, then review and submit locally. A frozen submission blocks appending. Append or discard this pending text before enabling another shortcut.

### Destination and lifecycle

The worker registers one non-repeating `WM_HOTKEY`. During a hold it registers Esc and Shift+Esc temporarily, checks the held keys and Esc, and monitors the input desktop. A registration conflict fails closed. Esc, loss of the input desktop, the two-minute attempt limit, disarming, a disconnected page or shutdown invalidate the attempt. Model setup and synchronous inference can delay worker release. The bridge accepts a preset, device selection, language and terms. Windows owns key events and Rust owns the destination, recognition snapshots and single insertion attempt.

The [destination checks](../apps/desktop/native/src/live/shortcut/target.rs) require the same foreground window, GUI thread, process, focused child HWND and UI Automation element at press and delivery. Only visible, enabled, unmasked, writable Unicode Win32 `Edit` controls in another process qualify. A UI Automation password indication blocks the attempt. Focus checks and accessibility change notifications scoped to the original GUI thread invalidate the destination even if focus returns. Unsupported providers, browser fields, rich editors, selections, changed offsets or styles, insufficient capacity, control characters and cleanup fallback keep the text for review.

The adapter uses field metadata, length and selection offsets. It sends at most one undoable `EM_REPLACESEL` to the original HWND and checks the resulting length. It never reads field contents, moves focus, synthesizes keystrokes, writes the clipboard or retries a timeout. Windows exposes separate verification and dispatch operations. The target may change between them, and a timeout may still mean the field received text. The draft prompt therefore asks the user to check the destination first.

### Verification scope

Windows x64 compilation, linking and headless tests passed with the toolchain below. [Synthetic hold tests](../apps/desktop/native/src/live/shortcut/tests.rs) use the shared [recognition trace](../apps/desktop/src/test/recognition-v1.jsonl), a fake surface and an in-memory sink. The release case observes partial, commit, replacement and final rows and accepts one cleaned final. The Escape and shutdown cases accept zero sends even with a late final. [React bridge tests](../apps/desktop/src/test/native.test.tsx) use jsdom and a simulated NSH transport.

Physical shortcut registration, release order, lock and resume, overlay focus and DPI, microphone and inference timing, UI Automation provider behavior, field delivery, clipboard preservation and shutdown during a real hold remain pending. Use disposable fields and synthetic text for those checks. Include a focus round trip, a protected field, an existing selection and cancellation during the final flush.

## Try a trace

On desktop, open **Live events** for the trace loader, replay pace and cancellation sample. Importing recognition events opens Dictation. The Web preview also exposes the loader beside the draft.

- **Open JSONL** accepts a local UTF-8 `.jsonl` or `.ndjson` file. The viewer limits each file to 2 MiB, 4,096 records and 64 KiB per line. A rejected load preserves the current session. Use **Settings** for English, Simplified Chinese or Traditional Chinese and adjust the presentation interval. The interval controls inspection speed. Original observation times remain in the trace.
- **Dictation** shows the stable prefix and an underlined provisional suffix. Imported drafts follow raw snapshots until edited. An edit detaches the entire draft. Later changes appear in the raw view for review. **Use latest transcript** explicitly resumes following. Undo and redo keep up to 50 edit steps. **Submit locally** freezes the text and source revision in memory. **New session** or a replacement file asks before discarding edits or a submission. Reloading clears the session. Copying requires the copy action and host clipboard access.
- **Live events** shows observed rows newest first. Expand a row for its payload. Pause, step, resume or replay the presentation. Open the shared [cancellation fixture](../benchmarks/fixtures/cancellation-v1.jsonl) to inspect two late rejections, one cancellation and the duplicate receipt. Only `rendered` events count toward the 480 frames. In a browser these are recorded outcomes. In NSH, Rust recomputes [scheduler v1](../benchmarks/README.md) actions and checks every result, queue depth and final idle state before presenting the file.
- **Run cancellation sample** in NSH uses the same fixture. For each accepted synthetic render receipt, the host passes a 240-frame, 24 kHz mono test pulse through `HostAudioStream` and meters it locally. The waveform shows peak levels from rows 4 and 13. The test pulse stays in memory. Imported scheduler metadata carries no audio levels.

### ASR input

Use one session per file. Every row has contiguous nonnegative integer `sequence`, nondecreasing integer `revision`, `type` (`partial`, `commit`, `replace`, `eou` or `final`), and complete string snapshots `raw_text` and `stable_text`. The stable text must prefix the raw text. A final row ends the stream. Optional `text` is event detail. Optional `session_id` must be consistent. If present, `available_ns` progresses monotonically and must cover `source_ns`. Integer fields must fit JavaScript safe integers.

The viewer also accepts the [CLI ASR schema](ASR.md#drive-a-session), including word timing, join flags, language, segment, sample-derived `source_time_ns` and session-relative `observed_time_ns`. Each of those clocks is monotonic independently. Try the [synthetic recognition fixture](../apps/desktop/src/test/recognition-v1.jsonl) for a partial, commit, full replacement and final row.

For a waveform include a normalized `level` or a chronological `levels` array of up to 256 peaks in [0, 1]. The transport uses the latest 96 observed peaks and shows an empty meter for traces without levels. Importing an ASR trace processes its contents in the UI. Native cleanup and synthesis use draft text only on explicit request.

## Native boundary and checks

[NSH 152dd309](https://github.com/longbridge/nsh/tree/152dd3098499afd415371adbff4e603ac2efea47) registers `app-assets://app/` on the first WebView. The [resource handler](../apps/desktop/native/src/shell.rs) serves the embedded entry point for `/realtime`, `/`, `/models`, `/developer/events` and `/settings` plus one JavaScript bundle, CSS and font. Rebuild the binary after UI changes. The [bridge](../apps/desktop/native/src/lib.rs) accepts version 1 JSON messages with a numeric request ID. Each `sample` or `verify` request owns its scheduler. The UI paces replay locally, ignores unrelated IDs and expires a request after eight seconds.

The [native command handler](../apps/desktop/native/src/live.rs) admits one provider discovery, device enumeration, dictation, playback, shortcut or duplex job at a time. A `native` command carries a typed `action`. The starting request ID scopes subsequent `poll`, `stop` and `cancel` actions. The UI requests one batch at a time with a 60 ms interval. Device IDs, library and model paths, voice metadata and PCM stay in Rust. The WebView receives device names and direction flags, JSONL or conversation snapshots, peaks, frame counts and fixed error codes. A separate `clean` action returns preview text.

The worker meters four 10 ms blocks per peak and retains the most recent 96. Dictation limits pending JSONL to 256 KiB and each session to the viewer’s file limits and one hour of audio. Trace pressure, capture loss or a device fault ends the session and reports the failure. Start a new session to retry. Live peaks are transient. Replay uses recorded trace levels only.

Page unload, WebView reload or failure, and a polling gap beyond ten seconds invalidate the job. Ordinary close and quit requests signal cancellation, join the worker off the NSH thread and then call `quit()`. Model load and synchronous inference can delay release. Forced system shutdown is subject to the [NSH quit deadline](https://github.com/longbridge/nsh/blob/152dd3098499afd415371adbff4e603ac2efea47/website/docs/windows.md#L154-L161).

Windows x64 verification used Rust 1.98.0, huacnlee/cargo 0.103.0-6, Node 24.18.0 and npm 12.0.2. The release executable with `push-to-talk` opened the bundled Realtime page in WebView2. Headless Chromium exercised the layout with an injected bridge. React and Rust tests exercised start, stop, disconnection, stale updates, endpoint restrictions, transcript bounds and render feedback. Device changes, physical echo and interruption latency need hardware runs. [Verification record](VALIDATION.md)
