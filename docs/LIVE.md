# Live microphone conversation

The [Realtime page](DESKTOP.md#realtime) and `speech talk` both call `speech_runtime::live::run`. Enable the `live` feature for managed desktop audio on Windows, macOS or Linux. The shared worker drives `DuplexSession` with 10 ms post-echo observations. Hosts supply model factories, a responder, a stop predicate and an event consumer. The event consumer runs on control workers and must return promptly. Keep text and diagnostics in the host. The SDK keeps inference and UI work off the device callbacks. [Public API](../crates/speech-runtime/src/live.rs) · [Core lifecycle](CORE.md#request-lifecycle)

Windows x64 headless tests use synthetic inputs, fake playback and injected synthesis. Physical echo suppression, interruption latency and a 60-minute soak still need separate runs. [Issue #4](https://github.com/CaiZongyuan/speech-runtime/issues/4)

## Verify without devices or models

Run from the repository root with the [local Rust toolchain](PLAN.md#local-development). The CLI tests exercise argument parsing, ASR revisions and withdrawal, a saturated capture queue, streaming mock synthesis, worker failure, pause, resume, cancellation and independent output and engine acknowledgements.

```sh
cargo test --locked -p speech-runtime --features live live::
cargo test --locked -p speech-cli --features engines live::
cargo test --locked -p speech-cli --all-features
cargo clippy --locked -p speech-cli --all-targets --all-features -- -D warnings
cargo run --locked -p speech-cli --features engines -- talk --help
```

The [synthetic controller test](../crates/speech-runtime/src/live/tests.rs) drives the following sequence. Times are input sample offsets. The fake sink counts 24 kHz source frames.

| Input time | Observation | Expected action or event |
| --- | --- | --- |
| 160 ms | First utterance with EOU and 160 ms of silence | Respond and start A |
| 190 ms | 30 ms of overlap, brief acknowledgement | Pause at cursor 72 |
| 340 ms | 150 ms of silence | Backchannel and resume at 72 |
| 370–380 ms | New overlap and substantive words | Pause, interrupt, invalidate A and reject late tokens and PCM |
| 390 ms | Callback confirms cutoff at cursor 300 | One cancellation while A still owns the engine |
| 540 ms | Second utterance reaches its endpoint | Queue B, start B when A releases |

## Match generated words to playback

Use `speech_runtime::words::WordPlayback::new(ticket.clone())` once per generation. Feed each `GeneratedWord` to `generated` on the control worker. Pass accepted scheduler events from `report_render` and cancellation to `observe`. Collect the updates from both calls because a word timing can arrive after the corresponding PCM. Call `finish` after the last receipt. [Public Rust tests](../crates/speech-runtime/tests/words.rs)

The tracker holds at most 256 pending timings and retains no text. Word indices start at zero in each increasing segment. The first accepted receipt of a segment establishes its origin on the generation's 24 kHz source clock. A word needs coverage through its exclusive end frame. A later segment cannot complete a previous word. Engine release can precede the final render. After invalidation, submit any last device prefix before the cutoff acknowledgement. On saturation, process available receipts and retry the same timing or stop the affected output.

`speech duplex` includes synthetic `word_delivery` in its JSONL. The interrupted reply has two unconfirmed words and the second reply reaches frames 120 and 240. In the separate live-controller test above, the device cursor reaches 72 and 300 before cutoff. A third word ending at 480 stays unconfirmed.

`speech talk --mic` reports `generated_word` followed by `rendered_word` or `unconfirmed_word`. Join records by request, segment and index. `estimated_end_frame_24k` is a source-frame estimate derived from device submissions. Hardware buffering and acoustic propagation require separate measurements. Add `--show-text` to print recognition revisions and generated word text to stdout for this session. Treat redirected text as private. The policy trace always omits text.

## Timing a reply

The [SDK](../crates/speech-runtime/src/live.rs) emits ordered `Stage`, `Segment`, `FirstPcm` and `NoSpeech` observations. The CLI prints stage offsets and segment metadata for each request. Add `--show-text` to include recognition, generated words and the exact synthesis segment text. The policy replay trace stays text-free. The [desktop monitor](DESKTOP.md#inspect-a-slow-or-failed-reply) keeps previews only for the active session.

| Measure | Boundary |
| --- | --- |
| Recognition and synthesis load | Elapsed time inside each model factory, on separate threads |
| Speech span and first transcript | First post-AEC voiced block to the end of the last voiced block or the first nonempty utterance hypothesis, on the 10 ms input clock |
| End-of-turn wait | End of the last voiced block to the decision block end, including the 160 ms EOU threshold or 650 ms silence fallback |
| Queue and output | Commit to worker pickup, then pickup to output attachment |
| First model text | Responder call to first non-whitespace response text, including transport and any model-side delay |
| HTTP progress | Request to successful headers, first parsed SSE data event, and first structured reasoning signal. The monitor also subtracts the reasoning signal offset from the first answer text offset when both exist. |
| Segmentation | Later of first text and output preparation to first synthesis request after dictionary expansion |
| First TTS audio | First segment ready to first accepted PCM |
| Output buffer | First PCM to first observed nonempty render receipt, sampled by the control worker |
| Stream, synthesis window and playback | Request to responder return, first segment to synthesis completion including waits, and commit to player drain |

Reply offsets use a monotonic clock from commit. The worker starts the responder concurrently with opening the speaker. The speech-end estimate adds the input-clock end-of-turn wait to the commit-to-render interval. Measurement uncertainty includes capture scheduling, render cursor sampling and resampling. Acoustic latency requires a separate measurement.

While a live reply stream is open, `Segmenter::live` can emit its first phrase after 180 ms once eight alphanumeric characters have accumulated and the text ends at a Han character or whitespace outside code. The default 500 ms limit still applies to later or incomplete phrases. Punctuation and end-of-stream flush earlier. [Segmentation tests](../crates/speech-tts/tests/segment.rs)

## Record and replay turn observations

Use a fresh file for each trace. Add `--trace target/turns.jsonl` to `speech duplex` for the deterministic scenario or `--turn-trace target/live-turns.jsonl` to `speech talk --mic` for an explicitly requested local session. Replay either file with `speech replay --trace <file> --policy fixed-vad-eou-v1`. These files contain 10 ms observations, the evidence category, the reply state visible at each decision and the expected actions. They omit utterance content and PCM. The replay checks time continuity, action equality and a final step count. The scheduler receipt trace uses the separate [v1 scheduler format](../benchmarks/README.md).

## Opt in to a hardware run

Install the [desktop audio prerequisites](AUDIO.md#setup-and-verification), the pinned [TinyASR library and models](ASR.md) and either [NeuTTS](TTS.md#native-installation-and-private-smoke-test) or [Mili-TTS](MILI.md#install-and-run). Select Mandarin synthesis with `--tts-engine mili --voice linxi --lang zh`. The default NeuTTS engine requires a trusted absolute `TTS_LIBRARY` and its voice assets. Both workers open their engines before microphone acquisition. Supply `--device` and `--output-device` for specific device IDs. The defaults select the system microphone and speaker.

```sh
cargo run --release --locked -p speech-cli --features engines -- talk --mic --seconds 30 --language en --lang en --reply "I heard you. Please continue."
```

`--mic` is required. Capture defaults to 30 seconds, accepts 0.01 through 3600 seconds and pads a final short DSP block with zeros. At the limit or a fault the host stops input, cancels outstanding replies and joins the workers. Shutdown waits for synchronous native calls and any in-flight transport operation. The command writes JSONL actions, scheduler transitions, playback and capture reports to stdout. Reports include device IDs. It saves no raw PCM or text history.

The default responder produces fixed offline text. Building with `--features engines,http-responder` also enables `--http-endpoint URL --http-model MODEL`. Specifying this pair opts into sending each policy-committed turn's current text snapshot, including any provisional suffix, to an OpenAI-compatible streaming endpoint. Supply the full chat completions URL over HTTPS or loopback HTTP and optionally set `SPEECH_HTTP_API_KEY` in the process environment. CLI turns are independent. The desktop offers [optional completed-turn history](DESKTOP.md#realtime).

Requests have a 30-second timeout. During a blocked socket read, the [transport](../crates/speech-runtime/src/responder/http/transport.rs) checks cancellation every 20 ms and preserves the request deadline. DNS, TCP connection establishment and writes still depend on the transport timeout. Output cutoff and reader teardown have independent acknowledgements. [LiveKit comparison](LIVEKIT.md)

## Interpretation and limits

- The DSP worker pairs each microphone block with the next available 16 kHz block from the final CPAL render tap, including mute, padding and underrun silence. It supplies silence while idle or awaiting a complete reference block. Delay uses predicted playback minus the mapped capture timestamp, floored at zero. `--mic-delay-ms` explicitly overrides capture age. `late_reference_blocks` counts negative estimates. Hardware clock alignment, drift and acoustic latency need measurement. A reported reference gap, capture clock break, device error or overrun ends the run. Restart after a route change. [Audio timing](AUDIO.md#echo-cancellation-on-a-dsp-worker)
- The energy detector uses `--minimum-rms` (default 0.015). TinyASR runs independently. The host applies commits and provisional revisions within the current utterance by word end time. A positive EOU above 0.5 and 160 ms silence or the 650 ms silence fallback can trigger a reply with words. Late evidence after a wordless endpoint may miss that turn. The small Chinese and English backchannel list and energy threshold are heuristics.
- Playback pauses after 30 ms of voiced overlap. A short acknowledgement or 150 ms of quiet can resume the same generation. Substantive words or 400 ms of persistent speech can invalidate it. The controller reconciles partial receipts from the submitted source cursor. Resampling makes that cursor an estimate. Device buffers can still contain previously submitted speech after cutoff. Measure the hardware tail and actual first muted callback separately from the policy action.
- The ASR queues hold 100 capture blocks and 64 events. A generation uses a 16-delta channel, the bounded segmenter, serialized synthesis calls and up to 64 pending playback receipts. The player can backpressure synthesis. Capture never waits on model calls, network reads or output drain. Saturated ASR, reference, receipt or diagnostic queues surface errors. Check headset and speaker echo-only, double-talk, cough, disconnect and sustained-load cases on identified hardware before reporting live performance.
