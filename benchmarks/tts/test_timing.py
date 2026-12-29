"""Synthetic observations for the local timing runner. No model installation required."""

from contextlib import redirect_stdout
import csv
import io
import json
import os
from pathlib import Path
import subprocess
import tempfile
from types import SimpleNamespace
import unittest
from unittest.mock import patch

from benchmarks.tts import run


NORMALIZED = '  中\t"hello"\r\nnext  '


def stream(prompts, with_text=False):
    output = io.StringIO(newline="")
    output.write("running 1 test\n")
    rows = csv.writer(output, delimiter="\t")
    rows.writerow(["tts.init.v1", "2.0.1", "pin", 24000, 42, 4, 5_000_000_000])
    for i, prompt in enumerate(prompts):
        rows.writerow([
            "tts.case.v1", prompt["id"], i + 2, 1, 24000 * (i + 1), 2, 1,
            i * 1_000_000, 500_000_000, "ok", NORMALIZED if with_text else "",
        ])
    output.write("test stream_cancel_restart ... ok\n")
    return output.getvalue().encode()


class TimingTests(unittest.TestCase):
    def test_warm_percentiles_and_duration_weighted_rtf(self):
        prompts = run.corpus()
        self.assertEqual(len(prompts), 14)
        config, cases = run.parse(stream(prompts, True), prompts, True)
        self.assertEqual(config["init_ms"], 5000)
        self.assertEqual(cases[0]["normalized"], NORMALIZED)
        self.assertEqual(cases[0]["text"], prompts[0]["text"])
        self.assertIsNone(cases[0]["first_audible_ms"])
        self.assertEqual(cases[1]["rtf"], 0.25)
        metrics = run.summarize(cases)
        self.assertEqual(metrics["percentiles"]["first_pcm_ms"], {"p50": 6, "p95": 13, "p99": 13})
        self.assertAlmostEqual(metrics["rtf"], 7 / sum(range(1, 15)))
        self.assertEqual(metrics["totals"]["chunks"], 28)
        self.assertEqual(run.distribution(reversed(range(100))), {"p50": 49, "p95": 94, "p99": 98})

    def test_failed_prefix_and_unknown_measurements(self):
        prompts = run.corpus()[:2]
        data = stream(prompts).replace(b"\tok\t", b"\ttruncated\t", 1)
        _, cases = run.parse(data, prompts, False)
        self.assertEqual(cases[0]["first_pcm_ms"], 0)
        self.assertIsNone(cases[0]["rtf"])
        self.assertNotIn("normalized", cases[0])
        summary = run.summarize(cases)
        self.assertEqual(summary["failed"], 1)
        self.assertEqual(summary["totals"]["frames"], 48000)
        self.assertEqual(summary["rtf"], 0.25)
        missing = run.summarize(cases[:1])
        self.assertIsNone(missing["rtf"])
        self.assertIsNone(missing["percentiles"]["first_pcm_ms"]["p50"])

    def test_rejects_missing_reordered_or_invalid_cases(self):
        prompts = run.corpus()[:2]
        data = stream(prompts)
        for invalid in (
            stream(prompts[:1]), stream(prompts[::-1]), data.replace(b"500000000\tok", b"1\tok"),
            data.replace(b"24000\t42\t4", b"16000\t42\t4"),
        ):
            with self.assertRaises(ValueError):
                run.parse(invalid, prompts, False)
        with self.assertRaises(ValueError):
            run.parse(data, prompts, True)

    def test_console_privacy_and_fresh_local_output(self):
        def fake_test(command, cwd, env, stdout):
            self.assertEqual(command, run.COMMAND)
            self.assertEqual(stdout, subprocess.PIPE)
            self.assertEqual(env["NEUTTS_TELEMETRY"], "0")
            self.assertEqual(env["SPEECH_TTS_TIMING"], "with-text" if args.out else "metrics")
            data = stream(run.corpus(), bool(args.out))
            if failed:
                data = data.replace(b"\tok\t", b"\ttruncated\t", 1)
            return subprocess.CompletedProcess(command, int(failed), data)

        env = {key: "private" for key in (
            "TTS_LIBRARY", "TTS_BACKBONE", "TTS_DECODER", "TTS_DATA", "TTS_VOICE",
            "TTS_TRANSCRIPT", "TTS_VOICE_LANGUAGE",
        )}
        with (
            tempfile.TemporaryDirectory() as folder, patch.object(run, "ROOT", Path(folder).resolve()),
            patch.dict(os.environ, env), patch.object(subprocess, "run", fake_test),
            patch.object(run, "provenance", return_value={}), redirect_stdout(io.StringIO()) as console,
        ):
            failed = False
            args = SimpleNamespace(out=None)
            run.run(args)
            self.assertFalse(list(run.ROOT.iterdir()))
            args.out = run.ROOT / "runs" / ".." / "tracked"
            with self.assertRaises(ValueError):
                run.run(args)
            args.out = run.ROOT / "runs" / "local"
            run.run(args)
            with self.assertRaises(FileExistsError):
                run.run(args)
            self.assertNotIn("hello", console.getvalue())
            self.assertNotIn("private", console.getvalue())
            self.assertEqual({p.name for p in args.out.iterdir()}, {"cases.jsonl", "metrics.json", "run.json"})
            manifest = json.loads((args.out / "run.json").read_bytes())
            self.assertEqual(manifest["cases_sha256"], run.sha256(args.out / "cases.jsonl"))
            metrics = json.loads((args.out / "metrics.json").read_bytes())
            self.assertEqual(metrics["language"]["zh"]["complete"], 10)
            self.assertEqual(metrics["category"]["spell"]["complete"], 3)
            failed = True
            args.out = run.ROOT / "runs" / "failed"
            with self.assertRaisesRegex(ValueError, "1 failed case"):
                run.run(args)
            self.assertFalse(json.loads((args.out / "run.json").read_bytes())["success"])
            self.assertEqual(len((args.out / "cases.jsonl").read_bytes().splitlines()), 14)
