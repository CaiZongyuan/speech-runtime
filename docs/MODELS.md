# Model ownership and offline verification

M0 exercises the public Rust API with an external fake adapter and a 44-byte synthetic ASCII fixture. The fixture's sample rate and language are schema examples. The [TinyASR](ASR.md), [NeuTTS](TTS.md) and [Mili-TTS](MILI.md) profiles document engine-specific checks and installation. Review exact redistribution terms before packaging. [Core SDK contract](CORE.md#engines-models-and-sessions)

## Registry

The default `speech-models` build uses `speech-core` and the Rust standard library. Run registry operations and handle destruction on a host control or worker thread. The registry starts no threads and needs no executor. [External adapter and lifecycle tests](../crates/speech-models/tests/registry.rs)

1. Implement `ModelLoader` and construct `ModelRegistry::new(loader, limits)`. `Resources` caps resident models, declared memory bytes, model worker threads and concurrent sessions. Budget the adapter's peak usage, including its internal concurrency. `usage()` reports reservations. The host accounts for its own queues, buffers and workers separately.
2. Query `capabilities(&key)` before `open_session(&key, language)`. The adapter reports mono float PCM rates, languages, timing, cancellation, sharing and concurrent call support. A `ModelKey` identifies the model ID, engine revision, asset hashes by role and canonical load configuration. The adapter must verify the bytes it loads against the key. A failed load releases all reservations. A competing load of the same key returns `Busy`.
3. Each successful open assigns a registry-local `SessionId` and fixes the language. Keep stream history, revisions and cancellation in the SDK session. A `ModelSession` clone pins that session for queued work. Use `bind_voice` to keep the session alive through voice destruction.
4. Acquire one `try_call()` lease for each engine call. `Busy` means all slots are occupied. Borrow the model through `lease.model()` and retain the lease until the call and its callbacks have finished, including after an output cutoff.
5. Idle models stay cached. `try_unload(&key)` returns `InUse` while a session or dependency holds the model. `unload_when_idle(&key)` closes admission and lets admitted sessions finish. The last dependency releases the draining model once. The registry charges its resources through the model destructor. After removal, unloading again returns `NotLoaded` and a fresh open can reload it.

## Local manifest

The native `manifest` feature enables `speech_models::manifest::Manifest`. `Manifest::read(path)` validates schema version 1 and lets the caller list `models()` before installing files. `verify()` checks every listed file against its size and lowercase SHA-256 using a fixed-size read buffer. A missing asset, size mismatch or digest mismatch returns a distinct error. Source URIs are provenance metadata. Verification only reads local files. [Synthetic lock](../models/manifest.toml) · [Verification tests](../crates/speech-models/tests/manifest.rs)

Each model needs a unique ID, synthetic flag, pinned engine revision, languages, sample rate, quantization and at least one asset. Give each asset a unique role within that model, a slash-separated relative path beneath the manifest directory, source URI, pinned source revision, license, byte size and SHA-256. List every required frontend, decoder, VAD and voice file under its own role. `Model::key(load_config)` includes all listed roles and expected hashes. A verification result covers the files at the time of reading. Adapters remain responsible for the bytes used by their engines.

## Reproduce

Activate the [local Cargo toolchain](PLAN.md#local-development) and run these commands from the repository root. The target checks require the corresponding Rust standard libraries. They check compilation only.

```sh
cargo test -p speech-models --no-default-features
cargo test -p speech-models --features manifest
cargo clippy -p speech-models --all-targets --all-features -- -D warnings
cargo fmt -p speech-models --check
cargo check -p speech-models --no-default-features --target wasm32-unknown-unknown --target aarch64-linux-android --target aarch64-apple-ios --target aarch64-apple-ios-sim
```
