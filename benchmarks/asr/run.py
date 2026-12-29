"""Produce dev observations from pinned local WAVs and run speech bench asr."""

import argparse
import hashlib
import json
import os
from pathlib import Path
import platform
import re
import subprocess
import tempfile
import tomllib
import wave


SAMPLE_RATE = 16_000
SAMPLE_NS = 1_000_000_000 // SAMPLE_RATE
THREADS = 1
PROVENANCE = {"source", "revision", "license", "basis", "retention", "retain_observations"}
GROUPS = ("speaker", "session", "source", "input_sha256")
DEV_FIELDS = {"wav", "frames", "language", "category", "reference"}
ENGINE_ENV = (
    "TINYASR_X86", "TINYASR_INT_X86", "TINYASR_KERNEL", "TINYASR_INT8",
    "INT8_DOT", "MAX_SYMBOLS", "TINYASR_NOTRIM", "TINYASR_LAG",
)


def sha256(path):
    with path.open("rb") as file:
        return hashlib.file_digest(file, "sha256").hexdigest()


def encode(value):
    return (json.dumps(value, sort_keys=True, ensure_ascii=False, separators=(",", ":")) + "\n").encode()


def write_pin(path, *rows):
    with path.open("xb") as file:
        for row in rows:
            file.write(encode(row))
    return {"path": path.name, "sha256": sha256(path)}


def row(kind, sample_id, value):
    return {"schema": f"speech.{kind}.v1", "id": sample_id, "value": value}


def valid_name(value):
    return isinstance(value, str) and value and value == value.strip()


def prepare(corpus_path, expected_sha256, out):
    data = corpus_path.read_bytes()
    if hashlib.sha256(data).hexdigest() != expected_sha256:
        raise ValueError("corpus SHA-256 mismatch")
    corpus = json.loads(data)
    if corpus["schema"] != "speech.asr.corpus.v1" or corpus["retain_observations"] is not True:
        raise ValueError("unsupported corpus or missing permission to retain observations")
    if corpus["basis"] not in ("licensed", "consented", "synthetic") or not all(
        valid_name(corpus[key]) for key in PROVENANCE - {"retain_observations"}
    ):
        raise ValueError("invalid corpus provenance")

    # The corpus owner fixes a common scoring vocabulary for all dev clips.
    # Decoder hints are provided separately and never inferred from labels.
    terms = corpus.get("dev_hotwords", [])
    if not isinstance(terms, list) or not all(valid_name(term) for term in terms):
        raise ValueError("expected a list of nonempty dev hotwords")
    index, labels, dev = [], [], []
    seen = set()
    groups = {}
    for clip in sorted(corpus["clips"], key=lambda c: c["id"]):
        sample_id, split = clip["id"], clip["split"]
        if not valid_name(sample_id) or sample_id in seen:
            raise ValueError("invalid or duplicate sample ID")
        seen.add(sample_id)
        fields = {"id", "split", *GROUPS}
        if split == "dev":
            fields.update(DEV_FIELDS)
        if split not in ("train", "dev", "holdout") or set(clip) != fields:
            raise ValueError(f"{sample_id}: invalid split or fields")
        if not re.fullmatch("[0-9a-f]{64}", clip["input_sha256"]):
            raise ValueError(f"{sample_id}: invalid input SHA-256")
        for axis in GROUPS:
            key = clip[axis]
            if not valid_name(key) or groups.setdefault((axis, key), split) != split:
                raise ValueError(f"{sample_id}: invalid or cross-split {axis}")
        membership = {key: clip[key] for key in GROUPS}
        index.append(row("split", sample_id, dict(membership, kind="asr", split=split)))
        if split != "dev":
            continue

        if clip["language"] not in ("en", "zh-Hans", "zh-Hant") or not valid_name(clip["category"]):
            raise ValueError(f"{sample_id}: invalid language or category")
        if type(clip["frames"]) is not int or not 16 <= clip["frames"] <= SAMPLE_RATE * 3600:
            raise ValueError(f"{sample_id}: expected 1 ms to one hour of audio")
        if not isinstance(clip["reference"], str):
            raise ValueError(f"{sample_id}: expected reference text")
        duration = clip["frames"] * 1000 // SAMPLE_RATE
        labels.append(row("label", sample_id, {
            "language": clip["language"], "category": clip["category"],
            "target": {
                "type": "asr", "reference": clip["reference"], "hotwords": terms,
                "onset_ms": 0, "end_ms": duration, "audio_ms": duration,
            },
        }))
        dev.append({key: clip[key] for key in ("id", "language", "wav", "frames", "input_sha256")})

    if not dev:
        raise ValueError("no dev clips")
    has_holdout = "holdout" in groups.values()
    fields = {"schema", "clips", *PROVENANCE}
    if "dev_hotwords" in corpus:
        fields.add("dev_hotwords")
    if has_holdout:
        fields.add("holdout_labels_sha256")
    if set(corpus) != fields:
        raise ValueError("unexpected corpus fields or missing holdout label digest")
    dataset = {key: corpus[key] for key in PROVENANCE}
    dataset["schema"] = "speech.dataset.v1"
    dataset["index"] = write_pin(out / "index.jsonl", *index)
    dataset["partitions"] = [{
        "kind": "asr", "split": "dev", "labels": write_pin(out / "dev.labels.jsonl", *labels),
    }]
    if has_holdout:
        # Only the reviewer has this file. The evaluator requires its pin for membership.
        digest = corpus["holdout_labels_sha256"]
        if not re.fullmatch("[0-9a-f]{64}", digest):
            raise ValueError("expected reviewer-supplied holdout label digest")
        dataset["partitions"].append({
            "kind": "asr", "split": "holdout",
            "labels": {"path": "holdout.labels.jsonl", "sha256": digest},
        })
    return write_pin(out / "dataset.json", dataset), dev


def stage_wav(root, clip, target):
    # Decode the authorized input once. Feed precisely the hashed samples to the CLI.
    path = Path(clip["wav"])
    if path.anchor or not (root / path).resolve().is_relative_to(root):
        raise ValueError("WAV must be relative to the corpus directory")
    with wave.open(str(root / path), "rb") as audio:
        if (audio.getnchannels(), audio.getsampwidth(), audio.getframerate(), audio.getnframes()) != (
            1, 2, SAMPLE_RATE, clip["frames"]
        ):
            raise ValueError("expected indexed 16 kHz mono PCM16 WAV")
        pcm = audio.readframes(clip["frames"])
    if len(pcm) != 2 * clip["frames"] or hashlib.sha256(pcm).hexdigest() != clip["input_sha256"]:
        raise ValueError("truncated WAV or PCM SHA-256 mismatch")
    with wave.open(str(target), "wb") as audio:
        audio.setparams((1, 2, SAMPLE_RATE, 0, "NONE", "not compressed"))
        audio.writeframes(pcm)


def observation(clip, events):
    history = []
    duration_ns = clip["frames"] * SAMPLE_NS
    source = observed = 0
    stable = raw = ""
    if not events or events[-1]["type"] != "final":
        raise ValueError("missing final ASR event")
    for seq, event in enumerate(events, 1):
        if (
            event["schema_version"] != 1 or event["language"] != clip["language"]
            or event["session_id"] != events[0]["session_id"] or event["sequence"] != seq
        ):
            raise ValueError("invalid ASR event identity or sequence")
        if (
            not source <= event["source_time_ns"] <= duration_ns
            or event["source_time_ns"] % SAMPLE_NS or observed > event["observed_time_ns"]
        ):
            raise ValueError("invalid ASR event clock")
        source, observed = event["source_time_ns"], event["observed_time_ns"]
        op = event["type"]
        if op == "eou":
            if (stable, raw) != (event["stable_text"], event["raw_text"]):
                raise ValueError("EOU changed the transcript")
            continue
        if op not in ("partial", "commit", "replace", "final") or (op == "final" and seq != len(events)):
            raise ValueError("unexpected ASR event")
        stable, raw = event["stable_text"], event["raw_text"]
        if not raw.startswith(stable) or (op != "partial" and raw != stable):
            raise ValueError("invalid stable/provisional snapshot")
        # Offline revisions are visible at the consumed sample boundary. The SDK's
        # elapsed clock measures session work and cannot be compared with media time.
        ms = source // 1_000_000
        history.append({
            "seq": len(history) + 1, "op": op, "stable": stable, "partial": raw[len(stable):],
            "when": {"source_ms": ms, "available_ms": ms, "at_ms": ms},
        })
    if source != duration_ns:
        raise ValueError("final event did not cover the indexed audio")
    result = {"type": "asr", "history": history, "compute_ms": observed // 1_000_000}
    return row("observation", clip["id"], {"input_sha256": clip["input_sha256"], "result": result})


def recognize(args, clips):
    root = args.corpus.resolve().parent
    observations = args.out / "observations.jsonl"
    events_dir = args.out / "events"
    events_dir.mkdir()
    logs = []
    with tempfile.TemporaryDirectory(dir=args.out) as temp, observations.open("xb") as output:
        wav = Path(temp) / "input.wav"
        for i, clip in enumerate(clips, 1):
            try:
                stage_wav(root, clip, wav)
                command = [
                    args.speech, "asr", "--file", wav, "--models", args.models,
                    "--language", clip["language"], "--verbatim",
                    "--threads", str(THREADS), "--beam", str(args.beam),
                ]
                command.extend(f"--hotword={term}" for term in args.hotword)
                command.extend(f"--context={term}" for term in args.context)
                log = events_dir / f"{i:06}.jsonl"
                with log.open("xb") as stdout:
                    subprocess.run(command, stdout=stdout, check=True)
                logs.append({"id": clip["id"], "path": f"events/{log.name}", "sha256": sha256(log)})
                events = [json.loads(line) for line in log.read_bytes().splitlines()]
                output.write(encode(observation(clip, events)))
            except (EOFError, OSError, ValueError, KeyError, wave.Error, subprocess.CalledProcessError) as exc:
                raise ValueError(f"{clip['id']}: {exc}") from exc
    return {"path": observations.name, "sha256": sha256(observations)}, logs


def run(args):
    args.speech = args.speech.resolve(strict=True)
    args.out.mkdir(parents=True)
    dataset, dev = prepare(args.corpus, args.sha256, args.out)
    root = args.runtime_root

    def version(*command):
        return subprocess.check_output(command, cwd=root, encoding="utf-8").strip()

    model_lock = root / "models/tinyasr.toml"
    with model_lock.open("rb") as file:
        models = tomllib.load(file)["models"]
    (revision,) = {model["engine_revision"] for model in models}
    library = Path(os.environ["SPEECH_TINYASR_LIBRARY"])
    library_sha256 = sha256(library)
    dirty = version("git", "status", "--porcelain", "--", "Cargo.toml", "Cargo.lock", ".cargo",
                    "crates", "apps/speech-cli", "models/tinyasr.toml")
    config = write_pin(args.out / "config.json", {
        "schema": "speech.asr.config.v1", "beam": args.beam, "threads": THREADS,
        "hotwords": args.hotword, "context": args.context,
        "profile": args.profile, "library_sha256": library_sha256,
        "verbatim": True, "normalization": "speech.metrics.v1", "clock": "clip-samples-v1",
        "runtime_dirty": bool(dirty),
        "engine_env": {key: os.environ[key] for key in ENGINE_ENV if key in os.environ},
    })
    producer = {
        "commit": version("git", "rev-parse", "HEAD"),
        "conditions": {
            "cargo_lock_sha256": sha256(root / "Cargo.lock"), "engine_revision": revision,
            "model_manifest_sha256": sha256(model_lock), "config_sha256": config["sha256"],
            "cargo_vv": version("cargo", "-Vv"), "rustc_vv": version("rustc", "-Vv"),
            "cpu": args.cpu, "os": platform.platform(), "simd": args.simd,
            "backend": "TinyASR CPU", "sample_rate_hz": SAMPLE_RATE, "threads": THREADS,
            "seed": 0, "warm": False, "mode": "offline",
        },
    }
    binary = sha256(args.speech)
    observations, logs = recognize(args, dev)
    if binary != sha256(args.speech) or library_sha256 != sha256(library):
        raise ValueError("speech executable or native library changed during recognition")
    write_pin(args.out / "provenance.json", {
        "speech_sha256": binary, "runner_sha256": sha256(Path(__file__)),
        "corpus_sha256": args.sha256, "python": platform.python_version(), "events": logs,
    })
    manifest = args.out / "asr.json"
    write_pin(manifest, {
        "schema": "speech.bench.v1", "evaluator": "speech.metrics.v1", "kind": "asr",
        "split": "dev", "dataset": dataset, "observations": observations, "producer": producer,
    })
    subprocess.run([
        args.speech, "bench", "asr", "--manifest", manifest, "--out", args.out / "report",
    ], check=True)


if __name__ == "__main__":
    parser = argparse.ArgumentParser(description=__doc__)
    parser.add_argument("--corpus", type=Path, required=True)
    parser.add_argument("--sha256", required=True, help="reviewed SHA-256 of corpus.json")
    parser.add_argument("--out", type=Path, required=True, help="new local directory")
    parser.add_argument("--speech", type=Path, required=True, help="path to a TinyASR-enabled speech CLI")
    parser.add_argument("--models", type=Path, required=True)
    parser.add_argument("--beam", type=int, choices=range(1, 33), default=4, metavar="1..32")
    parser.add_argument("--hotword", action="append", default=[], help="fixed decoder hint for every clip")
    parser.add_argument("--context", action="append", default=[], help="approved context for every clip")
    parser.add_argument("--runtime-root", type=Path, default=Path.cwd(), help="CLI source checkout")
    parser.add_argument("--profile", choices=["debug", "release"], required=True)
    parser.add_argument("--cpu", required=True)
    parser.add_argument("--simd", required=True)
    try:
        run(parser.parse_args())
    except (OSError, KeyError, TypeError, ValueError, subprocess.CalledProcessError) as error:
        parser.exit(1, f"ASR benchmark failed: {error}\n")
