import hashlib
import json
import os
from pathlib import Path
import platform
import subprocess
import sys
import tempfile
import unittest
import wave

import run


class CorpusTests(unittest.TestCase):
    def setUp(self):
        folder = tempfile.TemporaryDirectory()
        self.addCleanup(folder.cleanup)
        self.root = Path(folder.name).resolve()
        self.pcm = b"\0\0" * 320
        with wave.open(str(self.root / "clip.wav"), "wb") as audio:
            audio.setparams((1, 2, 16000, 0, "NONE", "not compressed"))
            audio.writeframes(self.pcm)
        self.dev = {
            "id": "speaker-a-01", "split": "dev", "speaker": "A", "session": "1", "source": "a",
            "input_sha256": hashlib.sha256(self.pcm).hexdigest(), "wav": "clip.wav", "frames": 320,
            "language": "zh-Hans", "category": "test", "reference": "  测试 A.B!  ",
        }
        self.other = {
            "id": "b", "split": "holdout", "speaker": "B", "session": "2", "source": "b",
            "input_sha256": "a" * 64,
        }
        self.corpus = {
            "schema": "speech.asr.corpus.v1", "basis": "synthetic", "revision": "1",
            "license": "test", "source": "generated", "retention": "temporary",
            "retain_observations": True, "holdout_labels_sha256": "b" * 64,
            "clips": [self.dev, self.other],
        }

    def prepare(self, folder="run", digest=None):
        out = self.root / folder
        out.mkdir(exist_ok=True)
        path = self.root / "corpus.json"
        path.write_bytes(run.encode(self.corpus))
        return run.prepare(path, digest or run.sha256(path), out)

    def test_stable_pins_and_reference_isolation(self):
        pin, clips = self.prepare()
        self.corpus["clips"].reverse()
        self.assertEqual((pin, clips), self.prepare("repeat"))
        self.assertEqual([c["id"] for c in clips], [self.dev["id"]])
        self.assertNotIn("reference", clips[0])
        out = self.root / "run"
        self.assertEqual(pin["sha256"], run.sha256(out / "dataset.json"))
        label = json.loads((out / "dev.labels.jsonl").read_bytes())
        self.assertEqual(label["value"]["target"]["reference"], self.dev["reference"])
        self.assertFalse((out / "holdout.labels.jsonl").exists())

    def test_rejects_cross_split_groups_before_recognition(self):
        for split in ("train", "holdout"):
            for field in ("source", "session", "speaker", "input_sha256"):
                with self.subTest(split=split, field=field):
                    self.corpus["clips"][1] = dict(self.other, split=split, **{field: self.dev[field]})
                    with self.assertRaisesRegex(ValueError, "cross-split " + field):
                        self.prepare()

    def test_scoring_terms_stay_out_of_inference(self):
        self.corpus["dev_hotwords"] = ["A.B", "absent"]
        _, clips = self.prepare()
        self.assertNotIn("dev_hotwords", clips[0])
        label = json.loads((self.root / "run/dev.labels.jsonl").read_bytes())
        self.assertEqual(label["value"]["target"]["hotwords"], ["A.B", "absent"])
        self.corpus["dev_hotwords"] = "invalid"
        with self.assertRaisesRegex(ValueError, "dev hotwords"):
            self.prepare("invalid")

    def test_rejects_untrusted_corpus_and_invalid_membership(self):
        with self.assertRaisesRegex(ValueError, "SHA-256"):
            self.prepare(digest="0" * 64)
        self.other["reference"] = ""
        with self.assertRaisesRegex(ValueError, "fields"):
            self.prepare()
        del self.other["reference"]
        self.other["id"] = self.dev["id"]
        with self.assertRaisesRegex(ValueError, "duplicate"):
            self.prepare()
        self.corpus["retain_observations"] = False
        with self.assertRaisesRegex(ValueError, "permission"):
            self.prepare()

    def test_wav_content_and_location_are_checked(self):
        staged = self.root / "staged.wav"
        run.stage_wav(self.root, self.dev, staged)
        with wave.open(str(staged)) as wav:
            self.assertEqual(wav.readframes(320), self.pcm)
        for edit in ({"input_sha256": "0" * 64}, {"wav": "../clip.wav"}, {"frames": 321}):
            with self.subTest(edit=edit), self.assertRaises(ValueError):
                run.stage_wav(self.root, dict(self.dev, **edit), staged)

    @unittest.skipUnless(os.getenv("SPEECH_TEST_CLI"), "set SPEECH_TEST_CLI for local TinyASR")
    def test_cli_scores_only_dev_with_no_holdout_file(self):
        self.dev.update(language="en", reference="")
        self.corpus["dev_hotwords"] = ["scored"]
        path = self.root / "corpus.json"
        path.write_bytes(run.encode(self.corpus))
        out = self.root / "run"
        command = [
            sys.executable, run.__file__, "--corpus", path, "--sha256", run.sha256(path),
            "--speech", os.environ["SPEECH_TEST_CLI"], "--models", os.environ["SPEECH_TINYASR_MODELS"],
            "--profile", "debug", "--cpu", platform.processor() or platform.machine(),
            "--simd", "runtime dispatch", "--out", out,
            "--beam", "1", "--hotword", "Rust", "--context", "PyTorch",
        ]
        report = json.loads(subprocess.check_output(command))
        config = json.loads((out / "config.json").read_bytes())
        self.assertEqual(config["hotwords"], ["Rust"])
        self.assertEqual(config["context"], ["PyTorch"])
        self.assertEqual(config["beam"], 1)
        self.assertEqual(report["overall"]["cases"], 1)
        self.assertEqual(report["split"], "dev")
        self.assertEqual(report["dataset"]["dataset_sha256"], run.sha256(out / "dataset.json"))
        self.assertEqual(report["observations_sha256"], run.sha256(out / "report/trace.jsonl"))
        self.assertTrue((out / "report/run.json").is_file())
        self.assertFalse((out / "holdout.labels.jsonl").exists())
        retry = subprocess.run(command, capture_output=True)
        self.assertNotEqual(retry.returncode, 0)
        self.assertEqual(report["observations_sha256"], run.sha256(out / "report/trace.jsonl"))


class ObservationTests(unittest.TestCase):
    def setUp(self):
        self.clip = {"id": "x", "language": "en", "frames": 320, "input_sha256": "a" * 64}
        self.events = []
        for op, stable, raw in [
            ("commit", "A", "A"), ("eou", "A", "A"), ("partial", "A", "A B"),
            ("replace", "C", "C"), ("final", "C", "C"),
        ]:
            seq = len(self.events) + 1
            self.events.append({
                "schema_version": 1, "sequence": seq, "session_id": 2, "language": "en",
                "type": op, "stable_text": stable, "raw_text": raw, "text": "cleaned",
                "source_time_ns": seq * 4_000_000, "observed_time_ns": seq * 1_000_000,
            })

    def test_preserves_raw_history_and_separate_clocks(self):
        result = run.observation(self.clip, self.events)["value"]["result"]
        history = result["history"]
        self.assertEqual([r["op"] for r in history], ["commit", "partial", "replace", "final"])
        self.assertEqual([r["seq"] for r in history], [1, 2, 3, 4])
        self.assertEqual(history[1]["partial"], " B")
        self.assertEqual(history[-1]["stable"], "C")
        self.assertEqual(history[-1]["when"], {"source_ms": 20, "available_ms": 20, "at_ms": 20})
        self.assertEqual(result["compute_ms"], 5)

    def test_rejects_dropped_mixed_or_incomplete_events(self):
        for edit in ({"sequence": 7}, {"session_id": 1}, {"type": "cancelled"}, {"raw_text": ""},
                     {"observed_time_ns": 0}, {"source_time_ns": 19_000_000}):
            events = self.events[:-1] + [dict(self.events[-1], **edit)]
            with self.subTest(edit=edit), self.assertRaises(ValueError):
                run.observation(self.clip, events)
