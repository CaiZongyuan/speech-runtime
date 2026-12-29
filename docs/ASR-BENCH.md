# Offline ASR development benchmark

The [producer](../benchmarks/asr/run.py) runs one local `speech asr --file` session per development clip. It feeds the pinned observations and original references to the independent `speech bench asr` evaluator. Python 3.11+ with the standard library, Git and the selected Rust toolchain are required on the benchmark host. The producer reads local files only. [Scoring contract](EVALUATION.md) · [Benchmark issue #5](https://github.com/CaiZongyuan/speech-runtime/issues/5)

## Run from the repository root

Use the [local Cargo setup](PLAN.md#local-development). Build the dynamic TinyASR library and install the selected language model, Silero VAD and tinypar using the [ASR instructions](ASR.md). Set `SPEECH_TINYASR_LIBRARY` to the absolute path of the trusted library. The model-free tests use temporary synthetic inputs. The optional CLI test uses the English pack, a silent WAV and a synthetic holdout membership with an absent label file.

```sh
python3.13 -m unittest discover -s benchmarks/asr -v
cargo build --locked --offline -p speech-cli --features tinyasr
```

```powershell
$env:SPEECH_TEST_CLI = (Resolve-Path target/debug/speech.exe).Path
$env:SPEECH_TINYASR_MODELS = (Resolve-Path models/cache/tinyasr).Path
python3.13 -m unittest discover -s benchmarks/asr -v
```

### Reproduce the public development sample

LibriSpeech © 2014 Vassil Panayotov, CC BY 4.0. The [optional importer](../benchmarks/asr/librispeech.py) uses FFmpeg to losslessly decode FLAC to 16 kHz mono PCM16. It takes the lexicographically first archive path per reader in `dev-clean`, ordered by path components. The upstream utterance ID identifies each sample. The reader identifies the speaker and the chapter identifies both the original recording and the session proxy. The importer removes the ID and its single delimiter from the matching transcript line and copies the reference verbatim. Keep the archive, WAVs, labels, logs and reports in ignored `local-data/`. [OpenSLR 12](https://www.openslr.org/12/) · [License](https://creativecommons.org/licenses/by/4.0/) · [Archive SHA-256](https://github.com/pytorch/audio/blob/v2.8.0/src/torchaudio/datasets/librispeech.py)

Download the public development archive once or supply a local copy. The importer checks SHA-256 `76f87d090650617fca0cac8f88b9416e0ebf80350acb97b343a85fa903728ab3` before processing. The second pin below covers the exact UTF-8 corpus index, including all PCM hashes, group assignments and references. Use a new destination for preparation and every run.

```powershell
curl.exe -fL --create-dirs -o local-data/asr/dev-clean.tar.gz https://openslr.trmal.net/resources/12/dev-clean.tar.gz
python3.13 benchmarks/asr/librispeech.py local-data/asr/dev-clean.tar.gz local-data/asr/dev40
$env:TINYASR_X86 = 'avx2'
python3.13 benchmarks/asr/run.py `
  --corpus local-data/asr/dev40/corpus.json `
  --sha256 dcc84d68bb977e9fe97004183fa5076c9dde64aed0b23e19ff5fe8764f076e67 `
  --speech $env:SPEECH_TEST_CLI --models $env:SPEECH_TINYASR_MODELS `
  --profile debug --cpu (Get-CimInstance Win32_Processor).Name.Trim() `
  --simd 'x86_64 runtime dispatch, AVX2 cap' --out local-data/asr/run-01
& $env:SPEECH_TEST_CLI bench asr --manifest local-data/asr/run-01/asr.json --out local-data/asr/rescore-01
& $env:SPEECH_TEST_CLI compare --baseline local-data/asr/run-01/report --candidate local-data/asr/rescore-01
```

Use the actual executable path, build profile, CPU and SIMD settings on other hosts. For example, on Linux or macOS pass `--speech target/debug/speech` and set the library path to the corresponding shared object. Pass `--runtime-root` when the CLI was built from a different checkout. Its Git HEAD, Rust workspace status, lockfiles and active `cargo -Vv` and `rustc -Vv` describe the source and environment at invocation. Retain the executable and library hashes to identify prebuilt binaries. A dirty tree or a stale executable limits attribution to a source commit.

### Exercise technical vocabulary with synthetic speech

On Windows with Microsoft Huihui Desktop and Microsoft Zira Desktop installed, [prepare the technical sample](../benchmarks/asr/technical.py) once. It reads the 14 pinned [listening prompts](../benchmarks/tts/listening-v1.tsv), keeps their original text, and synthesizes 16 kHz mono WAVs locally. Use the reviewed corpus digest printed by the script. Keep one corpus for all four configurations. Different OS voice builds can change the PCM and digest.

The corpus fixes ten scored terms for every clip, including two distractors, Kubernetes and Docker. The producer supplies the decoder arguments independently. The same hints are used for all clips in each enabled run. Only the pinned evaluator reads the scoring labels. Set `SPEECH_TINYASR_LIBRARY` and `SPEECH_TINYASR_MODELS` as above and run with official Rust and Cargo 1.98.0 on the AVX2 reference host.

```powershell
python3.13 benchmarks/asr/technical.py local-data/technical-v1
$corpus = 'local-data/technical-v1/corpus.json'
$digest = (Get-FileHash $corpus -Algorithm SHA256).Hash.ToLowerInvariant()
$env:TINYASR_X86 = 'avx2'
cargo build --locked --release -p speech-cli --features tinyasr
$common = @('--corpus', $corpus, '--sha256', $digest, '--speech', 'target/release/speech.exe',
            '--models', $env:SPEECH_TINYASR_MODELS, '--profile', 'release',
            '--cpu', (Get-CimInstance Win32_Processor).Name.Trim(), '--simd', 'x86_64 runtime dispatch, AVX2 cap')
$hints = @('--hotword', 'PyTorch', '--hotword', 'AlphaFold', '--hotword', 'getUserID',
           '--hotword', 'Kubernetes', '--hotword', 'Ada Lovelace', '--context', 'hello transformer API GPU Docker')
foreach ($beam in 1,4) {
    python3.13 benchmarks/asr/run.py @common --beam $beam --out "local-data/technical-v1/beam-$beam-off"
    if ($LASTEXITCODE) { throw 'Unbiased run failed' }
    python3.13 benchmarks/asr/run.py @common @hints --beam $beam --out "local-data/technical-v1/beam-$beam-on"
    if ($LASTEXITCODE) { throw 'Biased run failed' }
}
```

Each configuration has a distinct `config.json` digest. Report the individual summaries side by side. `speech compare` requires identical conditions. These synthetic cases measure the combined effects of desktop pronunciation, script, segmentation and recognition. They provide a development check for absent terms, spelling and punctuation.

#### Technical sample results, 2026-12-29

Windows 11 x64 build 26300, Core i7-12700H, official Rust/Cargo 1.98.0, release CLI at `fefe73f3bc81211fbdf617f159ec7b6f21d5ab4a`, one TinyASR thread and AVX2 cap. The 14 clips totaled 42.735 s. The corpus SHA-256 was `6b12401d04e9754986bae463307a2437b7dc1cfb20ad7a4afd7cc9743b104ddf`. Each run used dataset SHA-256 `c3e6e85160916fc1b9eaad61cdbfe18f2f009aab93963dd23ca7665b274059fa`. Re-scoring all four observation files reproduced all 20 report artifacts byte for byte.

| Beam | Hints | CER | WER | Term recall | False insertions | Session RTF | First partial p50 / p95 / p99 (ms of input) |
| ---: | --- | ---: | ---: | ---: | ---: | ---: | ---: |
| 1 | Off | 22/240 | 18/105 | 7/11 | 0/129 | 0.1570 | 320 / 360 / 360 |
| 1 | On | 22/240 | 18/105 | 7/11 | 0/129 | 0.1581 | 320 / 360 / 360 |
| 4 | Off | 25/240 | 19/105 | 7/11 | 0/129 | 0.2293 | 320 / 640 / 640 |
| 4 | On | 14/240 | 13/105 | 10/11 | 0/129 | 0.2358 | 320 / 640 / 640 |

All four runs recovered 3/3 scored terms across the four English prompts. On the ten Mandarin prompts, beam 4 with hints recovered 7/8, including `PyTorch`, `getUserID` and `Ada Lovelace`. It missed `hello`. Each other run recovered 4/8. Both beam 4 runs exceeded the 0.2 RTF target. This is a single measurement per condition with two synthetic voices. Keep the licensed English read-speech result and future held-out measurements separate.

## Index another authorized local corpus

Have the dataset owner pin the exact bytes of a UTF-8 `corpus.json` with SHA-256 before inference and supply the reviewed lowercase digest with `--sha256`. Use consistent opaque IDs across releases. The runner sorts by ID and rejects duplicates and cross-split reuse of any speaker, session, original recording source or PCM hash before inference. Split assignments belong to the corpus owner. Include all known memberships within the indexed corpus.

| Scope | Required fields |
| --- | --- |
| Corpus | `schema` = `speech.asr.corpus.v1`, `source`, exact `revision`, `license` or consent terms in that field, `basis` (`licensed`, `consented` or `synthetic`), `retention`, authorized `retain_observations: true` and a `clips` array |
| Every clip | String `id`, `split` (`train`, `dev` or `holdout`), `speaker`, `session`, `source` and `input_sha256` |
| Dev clips only | `wav` relative to the index directory, integer `frames`, `language` (`en`, `zh-Hans` or `zh-Hant`), `category` and unchanged `reference` string |
| Optional corpus field | `dev_hotwords`, a list of scoring terms shared by every dev label. The default is an empty list. |
| Corpus with holdout membership | Reviewer-supplied `holdout_labels_sha256`. Keep holdout labels with the reviewer. Train and holdout entries contain membership only. |

The canonical input is mono signed 16-bit little-endian PCM at 16,000 Hz. Compute `input_sha256` over sample bytes alone, excluding WAV headers. With Python's `wave` reader on little-endian machines this is `hashlib.sha256(wav.readframes(wav.getnframes())).hexdigest()` on a newly opened file. The producer checks format, frame count and content, then stages those exact samples in one temporary WAV. Use short clips within the [evaluator limits](EVALUATION.md#input-contract), including 64 KiB per observation row with all snapshots. A failure exits nonzero. A completed bundle has `report/run.json`.

## Interpret a run

- `dataset.json` pins the complete membership index and dev labels. `asr.json` pins that dataset and `observations.jsonl`. The independent evaluator alone applies `speech.metrics.v1` normalization. It retains punctuation. The CLI uses `--verbatim` with one thread. The default is beam 4 with no hints. Set `--beam` and repeat `--hotword` and `--context` for fixed inputs across a run. These values appear in the local configuration. A corpus without scored terms has zero hotword denominators.
- `config.json` records the decoder settings and library digest. `provenance.json` maps each sample ID to a hashed raw CLI log under `events/` and records the executable, producer script and corpus hashes. Logs and evaluation traces contain text. The numeric seed field is zero because the CLI exposes no sampling seed. A new process loads the model for each clip. OS caches can be warm.
- The producer preserves raw stable text and the exact provisional suffix, including leading spaces. EOU events remain in raw logs. The evaluator history renumbers transcript snapshots consecutively and includes explicit replacements and the final event. The runner rejects incomplete streams. `report/` contains the evaluator's trace, cases, metrics, summary and run manifest.
- The virtual offline clock advances with consumed samples. Source, availability and action share the synchronous push boundary in whole milliseconds, rounded down. The reference interval spans the clip. `first_partial_ms` measures audio consumed from file start. `final_ms` is structurally zero at EOF. Live onset and finalization latency require separate annotated, paced measurements.
- `compute_ms` uses the final SDK `observed_time_ns` rounded down to milliseconds. This elapsed session clock includes WAV reading, inference and earlier event serialization. It starts after model and decoder initialization. RTF divides the summed session times by summed clip durations. Scheduling can change partial refreshes and timing across fresh runs. Re-scoring pinned observations reproduces the evaluator output.

## Local development evidence, 2026-12-29

The sample above contains 40 English read-speech clips from 40 readers, totaling 351.980 s. All three runs scored every clip with `speech.metrics.v1`. The resulting dataset SHA-256 was `e59572f324cd77e1f712cb43acd4d2b07648f9c8dfdfbdceaf1f2e50208bb09c`. Each separate re-score reproduced all five report files byte for byte. Training overlap with TinyASR is unknown. This development sample provides no held-out estimate.

Windows 11 x64 build 26300, Intel Core i7-12700H, one thread, `TINYASR_X86=avx2`, debug CLI, release dynamic TinyASR at `8bdecc4d2bdd3eb53f3c7961372f8b102ea86dd0`, [locked English assets](../models/tinyasr.toml), rustc 1.98.0, huacnlee/cargo 0.103.0-6, Python 3.13.14 and FFmpeg 9.1. The supplied executable's checkout had local edits at `cccfe59`. The second run used a fresh build of the unmodified Rust workspace at `f17ac90`. Build inputs differed, so these are separate execution checks.

| CLI build | CER | WER | Session work | RTF | Snapshots p50 / p95 |
| --- | ---: | ---: | ---: | ---: | ---: |
| Supplied executable | 304/4,140 (7.34%) | 185/928 (19.94%) | 139.881 s | 0.3974 | 22 / 45 |
| Fresh build | 304/4,140 (7.34%) | 185/928 (19.94%) | 160.577 s | 0.4562 | 23 / 46 |
| Official Cargo, release | 304/4,140 (7.34%) | 185/928 (19.94%) | 145.458 s | 0.4133 | 23 / 44 |

The third run used a separate clean checkout at `ad0c2ec4e119a5dee8ef80b8c444321e96a29dea`, official Rust and Cargo 1.98.0, `--release --features tinyasr` and `--profile release`. Re-scoring reproduced all five artifacts byte for byte. The observations SHA-256 was `2f5b393b6304752dcb60cf07baea4dbe7477dfc714d9a957fcb9f228d6af3929` and the metrics SHA-256 was `1df2b1491f8e102f567d3110d87fdda5832874f9de70499ad38e3307af05e776`. This run also exceeded the 0.2 target.

Both debug RTFs exceeded the [proposed 0.2 target](PLAN.md#4-performance-targets-and-definitions). The first nonempty partial appeared at a median of 1,040 ms of input audio and p95 of 1,280 ms in both runs. The fresh build's observation SHA-256 was `03da3a68eb5b22da02ee98d44f3efc5e01b5c13bf48f708c77a09020f69de214`. Its `metrics.json` SHA-256 was `1f80eb593f8ccbea6840c019d384bff7e40690687280297d600a2339da98af91`. The supplied executable's SHA-256 was `2790bf2d59e099ba1b73b408726cdb695ab0b8474d9eb19fbc68dac970431140`.
