"""Measure the 14 local NeuTTS dev prompts with a single release-mode Rust test."""

import argparse
import csv
import hashlib
import io
import json
from math import ceil
import os
from pathlib import Path
import platform
import subprocess
import tomllib


ROOT = Path(__file__).resolve().parents[2]
CORPUS = ROOT / "benchmarks/tts/listening-v1.tsv"
CORPUS_SHA256 = "e93dd1b7c6c1b12b33b9a51d9c00c26b8d74bbe8d9babc8acb636ccc989d5ea4"
COMMAND = [
    "cargo", "test", "--offline", "--locked", "--release", "-p", "speech-tts", "--features", "neutts",
    "--test", "local_neutts", "--", "--ignored", "--exact", "stream_cancel_restart", "--nocapture",
]


def corpus():
    # Git can check out CRLF on Windows. Both readers use the same logical lines.
    text = CORPUS.read_text(encoding="utf-8")
    if hashlib.sha256(text.encode()).hexdigest() != CORPUS_SHA256:
        raise ValueError("listening-v1.tsv differs from the reviewed prompts")
    return list(csv.DictReader(io.StringIO(text), delimiter="\t"))


def parse(stream, prompts, with_text):
    records = csv.reader(io.StringIO(stream.decode("utf-8"), newline=""), delimiter="\t")
    rows = [row for row in records if row and row[0] in ("tts.init.v1", "tts.case.v1")]
    if len(rows) != len(prompts) + 1 or rows[0][0] != "tts.init.v1":
        raise ValueError("incomplete Rust measurement stream, check the private smoke test")
    _, abi, pin, rate, seed, threads, init_ns = rows[0]
    if (rate, seed, threads) != ("24000", "42", "4") or int(init_ns) < 0:
        raise ValueError("unexpected NeuTTS timing configuration")
    config = {
        "abi_version": abi, "abi_source_pin": pin, "library_source_revision": None,
        "sample_rate_hz": int(rate), "seed": int(seed), "threads": int(threads),
        "init_ms": int(init_ns) / 1e6,
    }
    cases = []
    for generation, (prompt, row) in enumerate(zip(prompts, rows[1:], strict=True), 2):
        tag, case, gen, segment, frames, chunks, words, first, wall, status, normalized = row
        if (tag, case, gen, segment) != ("tts.case.v1", prompt["id"], str(generation), "1"):
            raise ValueError("unexpected case order or request identity")
        frames, chunks, words = int(frames), int(chunks), int(words)
        first_ms = int(first) / 1e6 if first else None
        wall_ms = int(wall) / 1e6 if wall else None
        if first_ms is not None and (wall_ms is None or not 0 <= first_ms <= wall_ms):
            raise ValueError(f"{case}: inconsistent callback times")
        if status == "ok" and (
            frames <= 0 or chunks < 2 or words <= 0 or first_ms is None or (with_text and not normalized)
        ):
            raise ValueError(f"{case}: incomplete successful case")
        duration_ms = frames * 1000 / config["sample_rate_hz"]
        sample = {
            "id": case, "language": prompt["language"], "category": prompt["category"],
            "generation": generation, "segment": int(segment), "status": status,
            "frames": frames, "chunks": chunks, "words": words, "generated_ms": duration_ms,
            "first_pcm_ms": first_ms, "synthesis_ms": wall_ms, "first_audible_ms": None,
            "rtf": wall_ms / duration_ms if status == "ok" else None,
        }
        if with_text:
            sample.update(prompt, normalized=normalized or None, g2p=None)
        cases.append(sample)
    return config, cases


def distribution(values):
    ordered = sorted(values)
    n = len(ordered)
    return {f"p{p}": ordered[ceil(p * n / 100) - 1] if n else None for p in (50, 95, 99)}


def summarize(cases):
    complete = [case for case in cases if case["status"] == "ok"]
    totals = {
        key: sum(case[key] for case in complete)
        for key in ("frames", "chunks", "words", "generated_ms", "synthesis_ms")
    }
    return {
        "cases": len(cases), "complete": len(complete), "failed": len(cases) - len(complete),
        "totals": totals,
        "rtf": totals["synthesis_ms"] / totals["generated_ms"] if complete else None,
        "percentiles": {
            key: distribution(case[key] for case in complete)
            for key in ("first_pcm_ms", "synthesis_ms", "rtf")
        },
    }


def sha256(path):
    with path.open("rb") as file:
        return hashlib.file_digest(file, "sha256").hexdigest()


def provenance(args, env):
    def version(*cmd):
        return subprocess.check_output(cmd, cwd=ROOT, encoding="utf-8").strip()

    # Hash after synthesis so the measurement tool doesn't pre-read the weights.
    lock = ROOT / "models/neutts-mini-1.toml"
    (profile,) = tomllib.loads(lock.read_text(encoding="utf-8"))["models"]
    paths = {role: Path(env[f"TTS_{role.upper()}"]) for role in ("library", "backbone", "decoder", "voice")}
    paths["voice_metadata"] = paths["voice"].with_name("voices.json")
    for asset in profile["assets"]:
        if asset["role"] not in paths:
            relative = Path(asset["path"]).relative_to("cache/neutts/neutts-data")
            paths[asset["role"]] = Path(env["TTS_DATA"]) / relative
    hashes = {role: sha256(path) if path.is_file() else None for role, path in paths.items()}
    return {
        "runtime_commit": version("git", "rev-parse", "HEAD"),
        "dirty": bool(version("git", "status", "--porcelain", "--", "Cargo.toml", "Cargo.lock", ".cargo",
                              "crates", "benchmarks/tts", "models/neutts-mini-1.toml")),
        "cargo_lock_sha256": sha256(ROOT / "Cargo.lock"), "runner_sha256": sha256(Path(__file__)),
        "test_sha256": sha256(ROOT / "crates/speech-tts/tests/local_neutts.rs"),
        "corpus": CORPUS.name, "corpus_lf_sha256": CORPUS_SHA256,
        "model_manifest_sha256": sha256(lock), "asset_sha256": hashes,
        "stock_file_hashes_match": all(hashes[a["role"]] == a["sha256"] for a in profile["assets"]),
        "voice_language": env["TTS_VOICE_LANGUAGE"], "command": COMMAND,
        "cargo_vv": version("cargo", "-Vv"), "rustc_vv": version("rustc", "-Vv"),
        "python": platform.python_version(), "os": platform.platform(), "cpu": args.cpu,
        "backend": args.backend,
    }


def output_dir(path):
    path = path.resolve()
    if ROOT / "runs" not in path.parents:
        raise ValueError("choose a fresh directory under this checkout's runs/")
    path.mkdir(mode=0o700, parents=True)
    return path


def write(path, *rows):
    with path.open("x", encoding="utf-8", newline="\n") as file:
        for row in rows:
            file.write(json.dumps(row, ensure_ascii=False, sort_keys=True) + "\n")
    return sha256(path)


def run(args):
    prompts = corpus()
    env = dict(
        os.environ, NEUTTS_TELEMETRY="0", DO_NOT_TRACK="1",
        SPEECH_TTS_TIMING="with-text" if args.out else "metrics",
    )
    for field in ("LIBRARY", "BACKBONE", "DECODER", "DATA", "VOICE"):
        key = f"TTS_{field}"
        if not env.get(key):
            raise ValueError(f"set {key} as described in docs/TTS.md")
        env[key] = str(Path(env[key]).resolve())
    for key in ("TTS_TRANSCRIPT", "TTS_VOICE_LANGUAGE"):
        if not env.get(key):
            raise ValueError(f"set {key} privately as described in docs/TTS.md")
    out = output_dir(args.out) if args.out else None
    process = subprocess.run(COMMAND, cwd=ROOT, env=env, stdout=subprocess.PIPE)
    config, cases = parse(process.stdout, prompts, bool(out))
    metrics = {
        "schema": "speech.tts.timing.v1", "split": "dev", "input_policy": "T0-unchanged",
        "mode": "offline", "warmup": "cancel-at-first-pcm", **config, "overall": summarize(cases),
    }
    for key in ("language", "category"):
        metrics[key] = {
            value: summarize([case for case in cases if case[key] == value])
            for value in sorted({case[key] for case in cases})
        }
    failed = metrics["overall"]["failed"]
    if process.returncode and not failed:
        raise ValueError("Rust test failed outside the measured cases")
    if out:
        source = provenance(args, env)
        write(out / "run.json", {
            "schema": "speech.tts.run.v1", "source": source, "success": not failed,
            "cases_sha256": write(out / "cases.jsonl", *cases),
            "metrics_sha256": write(out / "metrics.json", metrics),
        })
    print(json.dumps({"init_ms": config["init_ms"], **metrics["overall"]}, indent=2))
    if failed:
        raise ValueError(f"{failed} failed case(s) excluded from warm statistics")


if __name__ == "__main__":
    parser = argparse.ArgumentParser(description=__doc__)
    parser.add_argument("--out", type=Path, help="save metrics and normalized prompts in a new runs/ directory")
    parser.add_argument("--cpu", default=platform.processor() or None, help="CPU model for the local manifest")
    parser.add_argument("--backend", help="known compute backend, otherwise unknown")
    try:
        run(parser.parse_args())
    except (OSError, ValueError, csv.Error, subprocess.CalledProcessError) as error:
        parser.exit(1, f"TTS measurement failed: {error}\n")
