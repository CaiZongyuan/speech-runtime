# Desktop audio adapter

The `speech-audio` crate exposes blocking, single-operation device calls for M0. Enable its `native` feature on Windows, macOS or Linux. The default feature set is empty. Android, iOS and WASM builds exclude the desktop API and its dependencies even with `native` enabled. Mobile hosts provide PCM through the host-managed path. [Core SDK contract](CORE.md#two-ways-to-supply-audio)

## Setup and verification

Use Rust 1.98 and the repository's local Cargo setup. The adapter pins CPAL 0.18.2. On Debian or Ubuntu install `pkg-config` and `libasound2-dev` for ALSA. Windows uses WASAPI and macOS uses CoreAudio. [Local development](PLAN.md#local-development)

```sh
cargo fmt -p speech-audio --check
cargo test -p speech-audio --features native
cargo clippy -p speech-audio --features native --all-targets -- -D warnings
```

The tests use synthetic buffers and temporary WAV files. The following observations come from a Windows x64 test run with injected timestamps. Real microphone and speaker checks, physical latency measurements and live route changes remain pending.

| Synthetic case | Observed result |
| --- | --- |
| 100 ms stereo capture and playback | 4,800 input frames at 48 kHz → 1,600 mono PCM16 frames at 16 kHz → 4,410 stereo frames at 44.1 kHz. Ten output callbacks, zero underruns. |
| Four-frame capture queue | Three frames followed by four more produced an overrun at frame 4 with three lost frames. |
| 8 kHz playback with a short queue | One underrun at frame 60 inserted 20 silent frames. The last 40 audio frames ended at an estimated 35 ms. The 34 ms callback still observed the drain in progress. |
| Capture clock reset | Source times of 100, 110 and 20 ms for 10 ms steps produced one discontinuity and −100 ms drift. |
| Device disconnected during capture | The caller received the first device failure and the temporary recording was removed. |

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
- **Pressure and failures** use a preallocated 250 ms SPSC queue of native interleaved samples. Capture stops at the first overflow with an `Overrun` error carrying the first missing device frame and lost count. Playback waits for queue space on the worker. An empty callback queue inserts format-correct silence and counts the underrun. End padding is excluded. A CPAL stream error, including route changes, ends the operation. Each wait for queue progress or drain times out after five seconds. Retry by selecting a device and starting a fresh operation.
- **Timing** uses frame offsets across channels. The report includes the first and last data callback, sampled peak queue depth, maximum callback duration and clock discontinuities. A backward timestamp or a device-time step more than 20 ms from the nominal step counts as a discontinuity. Drift compares elapsed device time with elapsed frame time. Estimate a block's first-frame time relative to stream setup as `host_ns + device_ns - callback_ns` using signed arithmetic. Each stream has its own clock origin.
- **Output evidence** counts file frames submitted to the device at its rate in `stats.audio_frames`. CPAL predicts playback time. The adapter waits until a later callback reaches the predicted end before dropping the stream. Physical audibility, generation-specific cancellation and duplex echo reference require separate validation.
