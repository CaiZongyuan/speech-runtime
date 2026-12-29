# Experimental C ABI

The static library exports independently versioned APIs. Use the matching
headers and pass their version constants at creation. Handles belong to the
caller. Stop all users before returning each handle through its owning slot.
Destroy clears that slot and accepts a null handle. After a caught Rust panic,
stop using the affected handle and destroy it. The guard returns `PANIC` and
leaks the panic payload to avoid a second panic in its destructor. Aborting
panics and allocator aborts terminate the process.

## Borrowed host PCM

Use one `speech_runtime::HostAudioStream` per capture or render reference
stream. Serialize submissions and lifecycle controls. Frame validation and
rejection run in constant time without allocating or retaining samples.
The [PCM header](include/speech_pcm.h) specifies sample lengths, clock domains,
interruption, permission loss and restart behavior. The [original C caller](tests/smoke.c)
exercises those operations with synthetic buffers.

## Optional streaming ASR

Build with `--features tinyasr` to use the [native recognition API](include/speech_asr.h).
One dedicated host worker creates a verified TinyASR session, pushes borrowed
16 kHz mono floats, drains ordered JSONL and releases the handle. See the
[Windows and mobile checks](../../docs/ASR-FFI.md) and [C11 caller](tests/asr.c).

## Scheduler and tickets

The [scheduler header](include/speech_scheduler.h) exposes the synchronous
`speech_runtime::Scheduler` and `Ticket` contracts. The host drives one scheduler
per model on a serialized worker. The host owns the engine calls and final PCM
queue. Keep control operations, event draining and waits off audio callbacks.

1. Create with bounds for running jobs, queued jobs and pending receipts per
   request. Submit with `QUEUE`, `REJECT` or same-session `REPLACE`. `BUSY`
   refuses admission atomically. Each successful submission returns a ticket.
2. Drain `next_event` after each command until `EMPTY`. An unread batch causes
   `BACKPRESSURE` on the next command. Drain and retry. Events are caller-owned
   values. Dispatch only on `STARTED`. Tag output with both session and generation.
3. Reserve room in the host queue, call `queue_pcm` and attach the `PCM_QUEUED`
   receipt to that block. Supply the segment and number of frames. Keep the PCM
   itself in host storage. A full receipt queue returns `BACKPRESSURE`. Report
   actual contiguous rendering, including partial ranges. Advance history only
   for `RENDERED`. A duplicate receipt advances zero frames.
4. After `cancel` or replacement, reject late tokens and PCM and observe the
   ticket's invalidation flag at the sink. On `CUTOFF_REQUIRED`, settle any
   in-flight render, discard unrendered blocks and confirm the cutoff. A failed
   confirmation emits `OUTPUT_FAULT`. The engine worker separately signals
   `release` after callbacks exit. Poll ticket flags or wait for release from
   another thread. Either confirmation can arrive first.
5. `finish` returns `IN_USE` while work or receipts remain. After success the
   event stream reports `DONE`. Destroy the driver and tickets individually.
   Early driver destruction wakes outstanding engine waiters with `SCHEDULER_CLOSED`.

## Windows C smoke test

Use an x64 MSVC Developer PowerShell at the workspace root with Rust 1.98 and
[huacnlee Cargo activated](../../docs/PLAN.md#local-development).

```powershell
cargo build --locked -p speech-ffi
cl.exe /nologo /std:c11 /W4 /WX /MD /Icrates/speech-ffi/include crates/speech-ffi/tests/smoke.c /Fotarget/debug/smoke.obj /Fetarget/debug/smoke.exe /link target/debug/speech_ffi.lib kernel32.lib ntdll.lib userenv.lib ws2_32.lib dbghelp.lib
./target/debug/smoke.exe
cl.exe /nologo /std:c11 /W4 /WX /MD /Icrates/speech-ffi/include crates/speech-ffi/tests/conformance.c /Fotarget/debug/conformance.obj /Fetarget/debug/conformance.exe /link target/debug/speech_ffi.lib kernel32.lib ntdll.lib userenv.lib ws2_32.lib dbghelp.lib
./target/debug/conformance.exe benchmarks/fixtures/cancellation-v1.jsonl
```

## Linux C checks

```sh
cargo build --locked -p speech-ffi
cc -std=c11 -Wall -Wextra -Werror -Icrates/speech-ffi/include crates/speech-ffi/tests/smoke.c target/debug/libspeech_ffi.a -ldl -lpthread -lm -o target/debug/smoke
target/debug/smoke
cc -std=c11 -Wall -Wextra -Werror -Icrates/speech-ffi/include crates/speech-ffi/tests/conformance.c target/debug/libspeech_ffi.a -ldl -lpthread -lm -o target/debug/conformance
target/debug/conformance benchmarks/fixtures/cancellation-v1.jsonl
```

The [C conformance caller](tests/conformance.c) generates the 16 synthetic
observations, compares each serialized row with the [frozen v1 trace](../../benchmarks/fixtures/cancellation-v1.jsonl)
and fails on divergence, truncation or extra input. It also checks incompatible
versions, invalid arguments, capacity, replacement, partial rendering, output
faults and abandonment. Compare its summary with the Rust and CLI checks.

```sh
cargo test --locked -p speech-runtime --test lifecycle
cargo run --locked -p speech-cli -- conformance
cargo run --locked -p speech-cli -- replay --trace benchmarks/fixtures/cancellation-v1.jsonl
```

```json
{"steps":16,"rendered_frames":480,"duplicate_receipts":1,"stale_rejections":2,"cancellations":1,"peak_waiting":1}
```

## Mobile compile checks

Use the [mobile build commands and verification matrix](../../docs/MOBILE.md#mobile-library-checks)
for ARM64 archives, Android JNI and the Swift package.
