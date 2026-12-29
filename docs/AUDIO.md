# Desktop audio adapter

The `speech-audio` crate provides WAV and microphone input, generated PCM playback and an optional echo canceller. Enable `native` on Windows, macOS or Linux. The `apm` feature includes `native` and adds WebRTC Audio Processing through the Sonora Rust port. Default features are empty. Android, iOS and WASM exclude these desktop APIs and dependencies even with all features enabled. Mobile hosts supply PCM through the host-managed path. [Core SDK contract](CORE.md#two-ways-to-supply-audio)

## Setup and verification

Use Rust 1.98 and the repository's local Cargo setup. The adapter pins CPAL 0.18.2. On Debian or Ubuntu install `pkg-config` and `libasound2-dev` for ALSA. Windows uses WASAPI and macOS uses CoreAudio. [Local development](PLAN.md#local-development)

```sh
cargo fmt -p speech-audio --check
cargo test -p speech-audio --features native
cargo test -p speech-audio --all-features -- --nocapture
cargo clippy -p speech-audio --all-features --all-targets -- -D warnings
```

The tests use synthetic buffers and temporary WAV files. The following observations come from a Windows x64 test run with injected timestamps. Real microphone and speaker checks, physical latency measurements and live route changes remain pending.

| Synthetic case | Observed result |
| --- | --- |
| 100 ms stereo capture and playback | 4,800 input frames at 48 kHz → 1,600 mono PCM16 frames at 16 kHz → 4,410 stereo frames at 44.1 kHz. Ten output callbacks, zero underruns. |
| Four-frame capture queue | Three frames followed by four more produced an overrun at frame 4 with three lost frames. |
| 8 kHz playback with a short queue | One underrun at frame 60 inserted 20 silent frames. The last 40 audio frames ended at an estimated 35 ms. The 34 ms callback still observed the drain in progress. |
| Capture clock reset | With 10 ms blocks at 100, 110 and 20 ms, capture stops at device frame 320 before publishing the third block. |
| Device disconnected during capture | The caller received the first device failure and the temporary recording was removed. |
| 24-bit stereo WAV, 4,411 frames at 44.1 kHz | The visitor received ten 160-frame blocks and one final sample at 16 kHz. A failing visitor stopped at the first block. |
| Generated 24 kHz PCM in irregular chunks | The first 240 source frames triggered startup at 8, 24, 44.1, 48 and 192 kHz. A 2,161-frame input matched continuous WAV conversion through the last sample. |
| Pause and resume under pressure | At 24 kHz the sink submitted 72 frames, sent 360 frames of intentional silence and resumed at source index 72. All 480 content frames matched the input exactly, with zero underruns and zero clock discontinuities. |
| Cancellation during a pause | With 360 frames queued, the sink had submitted 120 content frames and 120 paused frames. Cancellation released the blocked producer and retired the queue at device offset 240. A late resume kept the sink silent. |
| Paused echo reference | Two 10 ms stereo callbacks produced silent 16 kHz references at offsets 0 and 160. On resume the first content reference began at offset 320. Paused callbacks kept the worker alive. A simulated device stall still timed out. |
| Native output reference | A 16 kHz stereo callback submitted 80 data frames and 80 underrun frames. The tap matched the quantized samples and silence, including the next 160 frames muted on cancellation. |
| Software echo cancellation | Four seconds of deterministic noise, 40 ms synthetic delay and 0.5 echo gain produced a final-second residual/input energy ratio of 0.00002192 on Windows x64. The test requires a ratio below 0.1 and verifies filter reset. [Loopback fixture](../crates/speech-audio/tests/streaming.rs) |

## Rust entry points

```rust
use speech_audio::{AudioError, AudioReport, play, record};
use std::{path::Path, time::Duration};

fn capture_and_play(path: &Path, mic: Option<&str>, speaker: Option<&str>)
    -> Result<(AudioReport, AudioReport), AudioError>
{
    let capture = record(path, Duration::from_secs(3), mic)?;
    let playback = play(path, speaker)?;
    Ok((capture, playback))
}
```

Call `speech_audio::devices()?` to list opaque IDs, names, directions and default flags on the system host. Pass the selected ID as `Some(id)` or use `None` for the current default. Device information and operation reports support Serde serialization. Call `record` and `play` on a worker thread in response to an explicit host action.

### Streaming recognition input

`visit_wav_16k(path, visit)` returns the output frame count. `visit_mic_16k(duration, device_id, visit)` streams directly from CPAL and returns an `AudioReport`. Both run the same kind of visitor synchronously on the calling worker. The callback receives a borrowed slice of 160 mono floats, with a possible shorter last slice. Preserve a running sample offset for offline time. Return `AudioError::Visitor(message)` to propagate a downstream failure. A slow microphone consumer can exhaust the 250 ms capture queue and receive `AudioError::Overrun`.

```rust
use speech_audio::{AudioError, visit_wav_16k};
use std::path::Path;

fn read_input(path: &Path, mut accept: impl FnMut(&[f32]) -> Result<(), String>)
    -> Result<u64, AudioError>
{
    visit_wav_16k(path, |samples| accept(samples).map_err(AudioError::Visitor))
}
```

### Streaming synthesis output

Open one `PcmPlayer` per generation on the producer worker. Hand `player.cancellation()` to the controller before starting synthesis. Its cloneable handle can request cancellation while the worker waits for queue space or drain. On a running stream, `handle.confirmed_frames()` becomes `Some(device_frames)` when the callback enforces the cutoff, even while the engine is still running.

```rust
use speech_audio::{AudioError, AudioReport, PcmPlayer, PlaybackCancellation};

fn play_chunks<'a>(chunks: impl Iterator<Item = &'a [f32]>,
    publish: impl FnOnce(PlaybackCancellation)) -> Result<AudioReport, AudioError>
{
    let mut player = PcmPlayer::open(None)?;
    publish(player.cancellation());
    for pcm in chunks {
        match player.push(pcm) {
            Err(AudioError::Cancelled) => break,
            result => result?,
        }
    }
    player.finish()
}
```

- `push` consumes arbitrary borrowed 24 kHz mono float slices. Non-finite input rejects the entire slice. Finite samples clamp to the PCM range. The worker maintains a continuous sinc filter for rate changes, stages about 5 ms plus 64 source frames of lookahead and starts playback on the first converted block. The device queue holds 100 ms. A full queue stalls only the producer.
- `finish` flushes a partial block and drains to the predicted playback end. `player.cancel()` requests cancellation and finishes in one call. After an independent cancellation, call `finish` even when `push` returns `Cancelled`. The callback checks the flag before each submission, silences the next buffer and guards all later submissions. Cancellation before startup settles locally. Device or timeout errors terminate the operation. Open a new player to retry.
- `wav_frames` counts accepted 24 kHz source frames, including staging and any prefix accepted during an interrupted push. `stats.audio_frames` counts device-rate data frames submitted to CPAL. `stats.cancelled` records output-owner confirmation, `stats.discarded_frames` counts the queued device frames at cutoff and `stats.cutoff` timestamps the first muted callback when playback had started. Audio previously handed to hardware can persist. Engine release is tracked separately. [Cancellation protocol](CORE.md#cancellation-and-release)

#### Provisional interruption

Call `handle.pause()` on suspected speech. Each output callback that observes the pause submits format-correct silence, advances the device clock and sends that silence to the echo reference. The content queue and its read cursor stay in place. The producer can fill the remaining queue space and then waits. The controller must be able to call `handle.resume()` or `handle.cancel()` independently of the producer. Active pause callbacks reset the five-second progress timeout. A device that stops calling back still times out.

For a false alarm, `resume()` continues from the first unsubmitted sample. For confirmed speech, `cancel()` retires the generation even during a pause. Repeated controls are idempotent and cancellation is terminal. A pause arriving after all content has been submitted allows final drain to complete.

- `handle.is_paused()` reports the requested state. A pause followed by a resume between callbacks can produce zero silent frames. `handle.paused_frames()` and `stats.paused_frames` count actual intentional silence in device frames. `stats.first_pause` timestamps the first such callback. Pause silence is excluded from underruns.
- `handle.submitted_device_frames()` counts content copied into CPAL buffers. `handle.submitted_source_frames()` gives the corresponding 24 kHz cursor. At other device rates this is an estimate computed as `floor(submitted_device_frames × 24000 / device_rate)`, capped at the final input length. Both cursors freeze during intentional silence, starvation and cutoff. Physical audibility depends on downstream buffering.

### Echo cancellation on a DSP worker

`APM_AVAILABLE` reports compiled software support. With only `native`, `EchoCanceller::new()` returns `AudioError::ApmUnavailable`. With `apm`, the adapter enables AEC3 in Sonora 0.3.0 (BSD-3-Clause), a Rust port of WebRTC Audio Processing. Cargo builds this dependency directly. The system WebRTC C++ library and bindgen are outside this build path. Use one echo canceller per session and bypass this step when the host supplies verified system AEC. [Pinned processor implementation](https://github.com/dignifiedquire/sonora/blob/1632d47c1e77d0857f9145bd175134b348541e11/crates/sonora/src/audio_processing.rs)

1. For generated playback, use `PcmPlayer::open_with_reference(device_id)` to obtain a player and an independent `RenderReference`. The callback copies final device buffers into a bounded queue after output conversion, underrun filling and muting. The DSP worker calls `try_next_16k()`. `Poll::Pending` means more samples are needed, `Poll::Ready(Some(block))` supplies 160 normalized samples and `Poll::Ready(None)` marks completion. The last partial reference is zero-padded. The tap holds up to 250 ms of PCM and 256 callback timestamps. Overflow or a detected clock break returns `ReferenceLost(device_frame)` and playback continues independently.
2. Pair 10 ms mono render and capture steps on a common 16 kHz timeline. `RenderBlock.first_frame` is relative to this playback stream. `predicted_playback` estimates the block's first sample on the host monotonic clock. `visit_mic_16k_timed` maps the resampled block's first frame to its source callback and uses CPAL's capture offset to estimate capture time. A lost clock anchor or capture clock break terminates the stream before publishing the affected samples.
3. Call `EchoCanceller::process(first_frame, delay_ms, render, capture)` on the instance. Both slices must contain exactly 160 finite floats in `[-1, 1]`. The result is a 160-sample cleaned capture block. Delay is the sum of time from render analysis to predicted playback and from capture to processing, in the range 0–500 ms. A frame offset gap resets adaptation. On a route change, call `reset()` and re-establish the alignment. A lost tap requires reopening playback with a fresh reference.

The Windows checks exercised software AEC with synthetic signals. Live microphone and speaker synchronization, double-talk, hardware echo paths and platform AEC remain unverified. Linux and macOS need their own native runs.

## CLI and hardware checks

On Windows 11 x64, the native CLI enumerated two inputs and three outputs through WASAPI. The remaining commands require an intentional local recording and playback. Choose a fresh output file each time. Append `--device <id>` to either operation to select a device from the JSON list.

```sh
cargo run --locked -p speech-cli --features native -- devices
cargo run --locked -p speech-cli --features native -- record target/check.wav 3
cargo run --locked -p speech-cli --features native -- play target/check.wav
```

For a three-second run, verify 48,000 mono frames at 16 kHz in the capture report. Inspect both reports for queue loss, timestamp jumps and estimated playback timing. Keep device IDs and recordings local.

- **Capture** requires a new file path in an existing directory. Duration rounds up to a 16 kHz frame and must fit a classic RIFF file. The worker averages channels, resamples mono floats and writes PCM16. It publishes the temporary file after successful finalization with overwrite protection.
- **Playback** accepts PCM8/16/24/32 or float32 WAV. The worker averages the channels, resamples at the output rate and duplicates mono to all device channels. Both directions support 1–32 channels and 8–192 kHz. Negotiation prefers the device default, then a supported PCM range.
- **Pressure and failures** for capture and WAV playback use a preallocated 250 ms SPSC queue of native interleaved samples. Capture stops at the first overflow with an `Overrun` error carrying the first missing device frame and lost count. Playback waits for queue space on the worker. An empty callback queue inserts format-correct silence and counts the underrun. End padding is excluded. A CPAL stream error, including route changes, ends the operation. Each wait for queue progress or drain times out after five seconds. Retry by selecting a device and starting a fresh operation.
- **Timing** uses frame offsets across channels. The report includes the first and last data callback, sampled peak queue depth, maximum callback duration and clock discontinuities. A backward timestamp or a device-time step more than 20 ms from the nominal step counts as a discontinuity. Drift compares elapsed device time with elapsed frame time. Estimate a block's first-frame time relative to stream setup as `host_ns + device_ns - callback_ns` using signed arithmetic. Each stream has its own clock origin.
- **Output evidence** counts file frames submitted to the device at its rate in `stats.audio_frames`. CPAL predicts playback time. The adapter waits until a later callback reaches the predicted end before dropping the stream. Physical audibility and the hardware tail after a cutoff require separate measurement.
