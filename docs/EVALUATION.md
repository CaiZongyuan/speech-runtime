# Independent speech evaluation v1

The evaluator scores precomputed observations against separately pinned reference labels. Its Rust crate depends only on Serde, serde_json and SHA-256. The included examples use synthetic inputs and scripted times to check arithmetic and validation. Real device measurements, listening tests, independent corpus review and the B0 freeze remain pending. [Plan and acceptance criteria](PLAN.md#35-m0m3-reproducible-benchmarks-trace-schema-and-deterministic-replay)

## Reproduce the scoring checks

Use the [workspace toolchain](PLAN.md#local-development) at the repository root. Pick a fresh output directory for each run. With the locked dependencies cached, the checks run offline.

```sh
cargo test --offline --locked -p speech-bench
cargo run --offline --locked -p speech-cli -- bench asr --manifest benchmarks/evaluation/asr.json --out runs/asr
cargo run --offline --locked -p speech-cli -- bench asr --manifest benchmarks/evaluation/asr-candidate.json --out runs/asr-other
cargo run --offline --locked -p speech-cli -- bench tts --manifest benchmarks/evaluation/tts.json --out runs/tts
cargo run --offline --locked -p speech-cli -- bench duplex --manifest benchmarks/evaluation/duplex.json --out runs/duplex
cargo run --offline --locked -p speech-cli -- compare --baseline runs/asr --candidate runs/asr-other
```

The equivalent Rust entry points are `speech_bench::run(kind, manifest, out)` and `speech_bench::compare(baseline, candidate)`. The kind is a string slice and paths are `&Path`. Each returns a serializable report or an error. The CLI prints JSON on success and exits nonzero on invalid inputs, failed writes or incompatible comparisons. [Public API tests](../crates/speech-bench/tests/evaluation.rs)

The synthetic ASR example has three clips. The evaluator should count three character edits over 19 reference characters and two word edits over seven reference tokens. The second ASR example moves a missing first partial to a different clip. The first-partial delta must be null even though both runs have two observations. The TTS example includes a real value of zero in the synthetic clock and an unknown audible time. The nine duplex examples cover holds, early and missed endpoints, true interruptions and false pauses.

## Input contract

Start with the [run input](../benchmarks/evaluation/asr.json), [dataset manifest](../benchmarks/evaluation/dataset.json) and [membership index](../benchmarks/evaluation/index.jsonl). Each file pin is a relative path under the run input's directory and the lowercase SHA-256 of its exact bytes. Use UTF-8 and LF. Each file is limited to 64 MiB and each JSONL record to 64 KiB. The evaluator rejects unknown versions, unexpected fields, missing required fields and duplicate row IDs.

1. A trusted dataset owner prepares a `speech.dataset.v1` manifest. Record source, revision, license or consent terms, basis (`synthetic`, `licensed` or `consented`), retention terms and explicit permission to retain the observations. Only use `retain_observations: true` when local trace retention is authorized. Keep private inputs and outputs outside Git.
2. Pin one complete `speech.split.v1` index and a separate label file per evaluation partition. Index every known train, dev and holdout case under a unique opaque ID. Use consistent pseudonyms for speaker, session and original recording source. The evaluator rejects a shared speaker, session, source or input digest across splits, including training. Only dev and holdout can be scored. The index contains membership metadata and the SHA-256 of each canonical input. Here the synthetic input bytes are the UTF-8 string `speech.fixture.v1:<id>` without a newline.
3. A `speech.label.v1` row contains `schema`, `id` and a `value` object with language, category and the annotated target. The evaluator opens only the requested partition's labels. The public synthetic holdout row exercises isolation. Keep real holdout labels accessible only to the independent reviewer. [ASR labels](../benchmarks/evaluation/asr.labels.jsonl) · [TTS labels](../benchmarks/evaluation/tts.labels.jsonl) · [Duplex labels](../benchmarks/evaluation/duplex.labels.jsonl)
4. A separate producer records `speech.observation.v1` rows. Each `value` holds `input_sha256` and a task-specific `result`. The result contains observations only. IDs must match the selected index and labels exactly, in any order. Each input digest must match the index. A missing case fails the run. Optional measurements may be absent or null.
5. The `speech.bench.v1` input selects kind, split and evaluator `speech.metrics.v1`, pins the reviewed dataset and observations and records the observation producer. For real inputs supply the producer's full lowercase Git commit and `conditions`. Include Cargo.lock, model manifest and configuration SHA-256 values, engine revision, full `cargo -Vv` and `rustc -Vv` outputs, CPU, OS, SIMD, backend, sample rate, threads, seed, warm state and mode (`offline`, `realtime` or `replay`). Pin model, voice and auxiliary assets in that model manifest. The synthetic fixtures have no engine producer. [Exact field names](../crates/speech-bench/src/input.rs)

The evaluator can verify declared hashes and causal ordering. Provenance, consent, training history, hardware timing and the completeness of a producer's observations require independent review. Keep the dataset pins, metric version and reference run under reviewer control. Checksums detect changes relative to those trusted inputs. A party able to replace every file and digest could fabricate a bundle.

## Metric definitions

Times are unsigned integer milliseconds on a single monotonic axis per case. Each decision or revision records the latest contributing source time, when it became available and when the action occurred. Require `source_ms <= available_ms <= at_ms`. Distinguish compute wall time from waiting and device buffering.

### Recognition

An ordered history starts at sequence one and ends with one final snapshot. Each revision gives the entire stable and provisional strings, concatenated exactly. Partial updates preserve stable text. Commits append stable text. Only an explicit replacement may rewrite the prefix before submission. A submission freezes the stable text and permits only an identical final snapshot. First partial latency runs from annotated onset to the first nonempty provisional text. Final latency runs from annotated end to the final snapshot. Report the snapshot count and the sum of character edit distances between successive snapshots. [ASR example](../benchmarks/evaluation/asr.observations.jsonl)

For CER remove whitespace and lowercase ASCII. Retain punctuation and count Unicode scalar values. WER uses whitespace boundaries and one token per Han scalar in the ranges defined by the tokenizer. Latin technical identifiers preserve punctuation. Text is limited to 4,096 normalized scalars. Divide total Levenshtein edits by total reference units. An empty reference contributes insertions, with a null error rate when the entire group has zero reference units. [Tokenizer and distance](../crates/speech-bench/src/text.rs)

Each distinct normalized hotword is a single presence test per clip. Match complete token sequences, including multiword phrases. Report precision, recall, specificity and false insertion rate. The last two use absent reference terms as the denominator. Duplicate normalized terms fail validation.

### Synthesis and real-time factor

Report request to first generated PCM and request to first audible audio independently. Leave audible timing unknown unless supported by evidence. For ASR and TTS, RTF divides total compute milliseconds by total audio milliseconds over complete pairs. Use ASR input duration or generated TTS duration. Reject zero duration. [TTS example](../benchmarks/evaluation/tts.observations.jsonl)

Optional render evidence covers one generation and records accepted speech ranges in submission order. Count contiguous ranges from frame zero. Reject stale generations, invalid ranges, submissions during a recorded pause or at or after cutoff or stop, and delivered history unequal to the receipt cursor. Generated frames bound the cursor. A missing render record leaves delivery unverified.

### Turn taking

- False cutoff is the fraction of hold cases with a commit. On EOT cases report premature commits and missed commits separately. Measure EOT to decision and first audible reply only for commits at or after the annotated endpoint.
- An interruption prediction is a confirmed cancellation. Precision uses all cancellations and recall uses all labeled interruptions. False interruption and false pause rates use non-interruptions. For true interruptions measure onset to the first silenced render block, cancellation decision and final stop separately. For false pause decisions report the interval from first silenced block to resumed speech when both were observed. [Duplex example](../benchmarks/evaluation/duplex.observations.jsonl)

## Reports and comparison

The evaluator writes a byte-for-byte copy of the observations to `trace.jsonl`. This local file can contain transcripts. Its schema is distinct from the [scheduler replay format](../benchmarks/README.md). Each `cases.jsonl` row gives the case's grouping keys, raw numerators, denominators and individual samples. `metrics.json` contains overall, language and category summaries. `summary.md` presents the overall values. `run.json` records the manifest, pins and output hashes and is written last.

Rates with zero denominators are null. For each applicable metric report observed and missing counts. A measured zero participates in all calculations. The nearest-rank p50, p95 and p99 use sorted available samples and one-based rank `ceil(n × p / 100)`. Empty distributions have null percentiles. Inapplicable metrics are omitted.

Compare accepts run directories or their `metrics.json` paths. It verifies bundle hashes, recomputes summaries from per-case counts, and requires equal task, dataset, split, labels, grouping, evaluator and producer conditions. Producer commits may differ. The comparison returns both reports and overall candidate-minus-baseline differences. A delta is null for undefined values or different sample coverage. Inspect the individual rates and missing counts before interpreting changes. Re-score original pinned inputs to audit per-case outcomes. The examples establish scoring behavior only.

## B0 review

Run `speech baseline --runs <root>` after the independent reviewer has produced six bundles under `<root>/{asr,tts,duplex}/{dev,holdout}`. The check recomputes each report, verifies distinct case IDs and label pins, checks paired conditions and requires the same runtime commit and Cargo lock. Synthetic test bundles are ineligible. The resulting `speech.baseline-review.v1` JSON contains ordered task/split digests and counts. Review external provenance, hardware evidence, listening reports and the rollback revision before freezing B0. Candidate experiments start after that freeze.
