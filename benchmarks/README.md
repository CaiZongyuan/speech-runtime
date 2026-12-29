# M0 scheduler conformance

The [v1 fixture](fixtures/cancellation-v1.jsonl) contains synthetic control observations and expected actions for the [SDK cancellation case](../docs/CORE.md#first-conformance-case). Its virtual times exercise ordering. Measure device latency independently on a real output path.

## Reproduce

Run at the workspace root with the locked Rust 1.98.0 dependencies. The first command creates a new trace and fails if the target already exists. Use a fresh path for each run.

```sh
cargo run --locked -p speech-cli -- conformance --trace target/cancellation-check.jsonl
cargo run --locked -p speech-cli -- replay --trace target/cancellation-check.jsonl
cargo test --locked -p speech-runtime --test lifecycle
cargo test --locked -p speech-cli --test cli
```

Both CLI invocations must produce the same summary.

```json
{"steps":16,"rendered_frames":480,"duplicate_receipts":1,"stale_rejections":2,"cancellations":1,"peak_waiting":1}
```

## Interpretation

- `speech.scheduler.v1` uses a single engine slot, one waiting slot and space for two outstanding render blocks per request. Each block in the fixture represents 240 mono frames at 24 kHz. The CLI exchanges metadata. The [Rust consumer test](../crates/speech-runtime/tests/lifecycle.rs) also exercises a synthetic PCM sink.
- Each JSONL row holds a contiguous sequence number, source and observation times in nanoseconds, input, expected SDK result and waiting count. Apply the command only at `available_ns`. At 14 ms the engine delivers two stale inputs originating at 9 and 10 ms. Both must be rejected.
- The output owner confirms A’s cutoff at 12 ms. Generation B waits until the engine releases A at 15 ms. Each generation advances by exactly 240 frames. Repeating a receipt adds zero frames.
- Replay recomputes each transition, compares the result and queue depth, and requires a final `end` with no outstanding work. An unknown schema, gap, future observation, regression in observation time, mismatched result, truncated file or row over 64 KiB fails the check.

The fixture contains no model, speech recording or measured inference result. Full benchmark run manifests, independent datasets and the B0 freeze belong to later milestones.

## Local reproduction record

On 2026-12-29 a clean worktree at `ebc0f7c495468911415f90be9c42187c927b3051` reproduced the summary above using official Rust and Cargo 1.98.0 on Windows 11 x64 (Core i7-12700H, 32 GiB). The CLI ran offline on one control thread. The generated trace matched the committed fixture byte for byte, with SHA-256 `2abaef428c063ab04406a13f9680107b844053ba3af1b23643e8dad6d71a874c`. The workspace passed 35 default-feature tests and 46 tests with all features enabled.
