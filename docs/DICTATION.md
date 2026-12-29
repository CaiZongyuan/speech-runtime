# Portable dictation SDK

[Issue #3](https://github.com/CaiZongyuan/speech-runtime/issues/3) · [Recognition and submission](adr/0001-separate-recognition-from-submission.md) · [M1 acceptance](PLAN.md#32-m1-streaming-asr-and-intelligent-dictation-baseline)

`speech-dictation` consumes the [raw transcript contract](../crates/speech-core/src/transcript.rs) on a host worker. It owns the editable draft and its in-memory history. The host supplies a unique session ID, routes ordered recognizer updates, presents previews and handles external insertion. The crate depends on `speech-core`, `serde` and `serde_json`. It has no engine, GUI, executor, network client or storage backend.

## Drive a document

```rust
use speech_core::{SessionId, TranscriptUpdate::{Partial, Replace}};
use speech_dictation::{Dictation, Dictionary, Error, Mode};

fn example() -> Result<(), Error> {
    let dictionary = Dictionary::default();
    let id = SessionId(17);
    let mut doc = Dictation::new(id, Mode::default(), &dictionary, None)?;
    doc.apply(id, 1, Partial("使用 React，打开旧文件。"))?;
    let start = doc.text().find("React").unwrap();
    doc.edit(doc.revision(), start..start + 5, "React 19")?;
    let update = doc.apply(id, 2, Replace("使用 Vue，保存新文件。"))?;
    assert_eq!(doc.text(), "使用 React 19，保存新文件。");
    assert_eq!(update.suggestions[0].replacement(), "Vue");
    doc.finish()?;
    let receipt = doc.submit(doc.revision())?;
    assert_eq!(receipt.source_revision(), 2);
    assert_eq!(receipt.text(), "使用 React 19，保存新文件。");
    Ok(())
}
```

Raw revisions start at 1. `Partial` replaces the full provisional suffix. `Commit { append, provisional }` atomically advances the stable prefix and replaces that suffix. `Replace` sets the full stable transcript, including previously stable words. `raw()` exposes both regions and the accepted raw revision. Wrong sessions, duplicates, gaps and oversize revisions leave both views available for retry.

`revision()` is the draft version. Pass the version the user saw to `edit`, `undo`, `redo`, `compose` and `submit`. Byte ranges are half-open and must lie on UTF-8 character boundaries. A new edit clears redo. Recognition rebases both history stacks, so undo can reveal the latest recognized wording while preserving unrelated new clauses. `protected_ranges()` includes zero-length deletion anchors.

- `pause()` refuses recognition updates until `resume()`. Deliver the engine's last replacement before `finish()`. The closed transcript remains editable and submittable. `cancel()` invalidates further work and clears history. Repeated controls are idempotent in their corresponding states.
- Each `Update` includes the current suggestions. Inspect `kind()`, `range()`, `before()`, `replacement()` and `changes()`. Change offsets are relative to the preview strings. `accept(&preview)` applies one reviewed edit. Refresh `suggestions()` afterward. New raw revisions, draft changes and submission invalidate earlier previews.
- `submit` returns an owned, immutable `speech_core::Submission` once per draft version. It includes the session, source revision and wording. The host can submit before finish. All later recognition changes are review-only for the whole document. Accepting a correction creates a new editable revision. A further explicit submission produces a separate receipt.
- For **Compose**, the host implements `ComposeProvider::compose(&mut self, draft: &str) -> Result<String, Self::Error>` and explicitly calls `doc.compose(doc.revision(), &mut provider)`. Show the returned preview and ask the user before accepting. Drop it to decline. Provider errors, blank responses and oversized responses preserve the draft. The host owns provider selection, consent, timeouts and provider resource limits.

### Synthetic revision trace

The [public Rust consumer](../crates/speech-dictation/tests/dictation.rs) exercises this sequence with two independent revision counters. The vertical bar marks the stable/provisional boundary.

| Input | Raw revision and text | Draft or proposal |
| --- | --- | --- |
| Partial | 1 · `∣使用 R` | `使用 R` |
| Commit | 2 · `使用 ∣React` | `使用 React` |
| Edit | 2 · `使用 ∣React` | `使用 React 19` |
| Commit | 3 · `使用 React，∣打开旧文件。` | `使用 React 19，打开旧文件。` |
| Replace | 4 · `使用 Vue，保存新文件。∣` | `使用 React 19，保存新文件。` with the proposal `React 19` → `Vue` |
| Undo, redo, accept, undo, submit | 4 · `使用 Vue，保存新文件。∣` | Frozen receipt `使用 React 19，保存新文件。` |
| Late replace | 5 · `改用 Svelte，删除文件。∣` | A whole-document suggestion, receipt still at 4 |

## Shared dictionary

Create a `Dictionary` with `new(Vec<Entry>)` or `from_json(&str)`. The host stores `to_json()?` locally. A minimal file contains `{"entries":[]}`. The [dictionary consumer](../crates/speech-dictation/tests/dictionary.rs) tests scope, invalid fields and round trips.

```json
{
  "entries": [
    {"preferred":"Rust", "aliases":["rust"], "asr_hints":["Rust"]},
    {"preferred":"PyTorch", "aliases":["pytorch"], "asr_hints":["PyTorch"],
     "pronunciation":"pie torch", "category":"library", "project":"training"}
  ]
}
```

`preferred` is required. Omit `project` for global entries. Pass `None` for global rules alone or `Some("training")` for global and matching project rules. Matching is exact and case sensitive. Longest matches win, then project matches. Duplicate spellings within a scope and unknown JSON fields are rejected. `category` is host metadata.

| API | Behavior |
| --- | --- |
| `dict.clean(raw, project)?` | Use approved aliases for display. `嗯，不要把 rust 的 timeout 改成 50 ms` becomes `不要把 Rust 的 timeout 改成 50 ms`. |
| `dict.asr_hints(project)` | Return explicit hints once each in host order for the recognizer's context selection. |
| `dict.spoken_input(display, project)?` | Substitute pronunciations for preferred spellings in a separate synthesis string. In `training`, `PyTorch` becomes `pie torch`. |

`Mode::Clean` is the default. It strips one marked initial filler such as `嗯，` or `Um, ` with following content and removes spaces before selected punctuation. Backtick code spans, identifier boundaries, common paths and qualified names constrain substitutions. These local rules cover a subset of technical prose. Use `Mode::Verbatim` for exact text. If expansion exceeds the limit, the streaming API uses raw wording as the merge input and sets `cleanup_fallback`. A standalone `clean` call returns `Error::TextLimit` so the caller can keep the original input.

## Limits and verification

- Each raw transcript, draft, Clean or synthesis string and accepted Compose response is limited to 64 KiB. History retains up to 32 edits across undo and redo. Each draft supports 256 protected spans. Resource errors preserve the previous revision. When combining new raw text and user edits would overflow, the host receives a full replacement proposal.
- The merge compares consecutive display sources using whole identifier tokens, following version numbers and individual Han characters. It aligns unchanged tokens with a bounded longest common subsequence. Above 262,144 score cells, the changed middle becomes a single replacement. A change crossing a protected span requires review as a unit. Repeated phrases and rewrites without shared anchors can yield wider proposals.
- Dictionary JSON is limited to 256 KiB, 256 entries, 16 aliases and 16 hints per entry, and 128 UTF-8 bytes per field. Fields must be nonempty, trimmed and free of control characters and backticks.

Use [the workspace toolchain](PLAN.md#local-development) and install the indicated Rust targets for cross-builds. Run from the repository root.

```sh
cargo test --locked -p speech-dictation
cargo clippy --locked -p speech-dictation --all-targets -- -D warnings
cargo build --release --locked -p speech-dictation --target wasm32-unknown-unknown --target aarch64-linux-android --target aarch64-apple-ios --target aarch64-apple-ios-sim
```

The consumer tests use synthetic text and a fake Compose provider on Windows x64. The four cross-builds verify Rust library compilation. Browser execution, device integration, recognition quality, hotword effectiveness and real provider latency require separate measurements.
