"""Public API tests with a synthetic child process and the explicitly selected CLI."""

import json
import os
import subprocess
import sys
import tempfile
import unittest
import wave
from contextlib import chdir
from pathlib import Path
from unittest.mock import patch

from speech_runtime import CliError, ProtocolError, SpeechRuntime

BENCHMARKS = Path(__file__).resolve().parents[3] / "benchmarks"
CLI = os.environ.get("SPEECH_TEST_CLI")
MOCK_TTS = os.environ.get("SPEECH_TEST_MOCK_TTS")
POPEN = subprocess.Popen


def jsonl(*events):
    return b"".join(
        json.dumps(row, ensure_ascii=False).encode() + b"\n" for row in events
    )


def snapshot(sequence, kind, raw, stable, revision, **payload):
    return {
        "schema_version": 1,
        "session_id": 1,
        "segment_id": 1,
        "language": "zh-Hans",
        "sequence": sequence,
        "revision": revision,
        "type": kind,
        "source_time_ns": 320000000,
        "observed_time_ns": 1000000,
        "raw_text": raw,
        "stable_text": stable,
        "text": raw.removeprefix("嗯"),
        **payload,
    }


PCM = {"type": "pcm", "segment": 1, "first_frame": 0, "frames": 2}
FINAL = {
    "type": "final",
    "sample_rate": 24000,
    "frames": 2,
    "words": 0,
    "load_ms": 1,
    "first_pcm_ms": 2,
    "elapsed_ms": 3,
}


class CliTests(unittest.TestCase):
    def setUp(self):
        self.root = Path(self.enterContext(tempfile.TemporaryDirectory()))
        self.output = self.root / "out.wav"
        self.wav = self.root / "input with spaces.wav"
        with wave.open(str(self.wav), "wb") as audio:
            audio.setparams((1, 2, 16000, 0, "NONE", ""))
            audio.writeframes(bytes(320))
        self.enterContext(
            patch.dict(
                os.environ,
                {
                    "TTS_LIBRARY": sys.executable,
                    "TTS_BACKBONE": str(self.wav),
                    "TTS_DECODER": str(self.wav),
                    "TTS_DATA": str(self.root),
                    "TTS_VOICE": str(self.wav),
                    "TTS_TRANSCRIPT": "fixture",
                    "TTS_VOICE_LANGUAGE": "en",
                },
            )
        )
        os.environ.pop("SPEECH_TINYASR_LIBRARY", None)
        self.cli = SpeechRuntime(sys.executable)

    def child(self, payload, *, code=0, wait=False):
        # Keep pipes, argv boundaries and termination real on Windows and Unix.
        script = f"""
import sys, time, wave
from pathlib import Path
for arg in sys.argv:
    if arg.startswith('--output='):
        wav = Path(arg.split('=', 1)[1])
        (wav.parent / '.partial').touch()
        with wave.open(str(wav), 'wb') as audio:
            audio.setparams((1, 2, 24000, 0, 'NONE', ''))
            audio.writeframes(bytes(4))
sys.stderr.buffer.write(b'x' * 200000 + b'fixture diagnostic')
sys.stderr.flush()
sys.stdout.buffer.write({payload!r})
sys.stdout.flush()
if {wait}:
    time.sleep(15)
sys.exit({code})
"""

        def spawn(argv, **kwargs):
            self.argv = argv
            self.process = POPEN([argv[0], "-I", "-c", script, *argv[1:]], **kwargs)
            return self.process

        self.enterContext(patch("speech_runtime._process.subprocess.Popen", spawn))

    def test_validation_precedes_launch(self):
        with patch("subprocess.Popen") as launch:
            with self.assertRaises(ValueError):
                SpeechRuntime("speech")
            with self.assertRaises(FileNotFoundError):
                self.cli.recognize(self.output, models=self.root)
            for options in (
                {"beam": 0},
                {"threads": 33},
                {"language": "unknown"},
                {"hotwords": "word"},
                {"context": ["字" * 1500]},
            ):
                with self.assertRaises(ValueError):
                    self.cli.recognize(self.wav, models=self.root, **options)
            with self.assertRaises(FileExistsError):
                self.cli.synthesize("test", self.wav)
            with self.assertRaises(ValueError):
                self.cli.synthesize("test", self.output, seed=-1)
            os.environ["TTS_LIBRARY"] = "relative.dll"
            with self.assertRaises(ValueError):
                self.cli.synthesize("test", self.output)
            del os.environ["TTS_LIBRARY"]
            with self.assertRaisesRegex(ValueError, "TTS_LIBRARY"):
                self.cli.synthesize("test", self.output)
            launch.assert_not_called()

    def test_recognition_keeps_all_snapshots_and_literal_hints(self):
        word = {"text": "嗯好", "start": 0, "end": 0.1, "join": False}
        expected = [
            snapshot(1, "partial", "嗯好", "", 1, open=[word], tail=[]),
            snapshot(2, "commit", "嗯好", "嗯好", 2, words=[word]),
            snapshot(3, "eou", "嗯好", "嗯好", 2, at=0.1, p=0.6),
            snapshot(4, "replace", "好", "好", 3, words=[dict(word, text="好")]),
            snapshot(5, "final", "好", "好", 3, extra="preserved"),
        ]
        self.child(jsonl(*expected))
        with self.cli.recognize(
            self.wav,
            models=self.root,
            hotwords=["--mic", "a b"],
            context=["x"],
            project="--device",
        ) as events:
            self.assertEqual(list(events), expected)
        self.assertIn(f"--file={self.wav}", self.argv)
        self.assertIn("--hotword=--mic", self.argv)
        self.assertIn("--hotword=a b", self.argv)
        self.assertIn("--project=--device", self.argv)
        self.assertNotIn("--mic", self.argv)

    def test_truncated_recognition_keeps_the_last_observation_and_reports_failure(self):
        partial = snapshot(1, "partial", "", "", 1, open=[], tail=[])
        self.child(jsonl(partial))
        with self.cli.recognize(self.wav, models=self.root) as events:
            self.assertEqual(next(events), partial)
            with self.assertRaises(ProtocolError):
                next(events)

    def test_error_on_enter_and_bounded_stderr(self):
        self.child(b"", code=9)
        with (
            self.assertRaises(CliError) as raised,
            self.cli.recognize(self.wav, models=self.root),
        ):
            self.fail("entered failed stream")
        self.assertEqual(raised.exception.returncode, 9)
        self.assertEqual(len(raised.exception.stderr), 8192)
        self.assertTrue(raised.exception.stderr.endswith("fixture diagnostic"))

    def test_invalid_records_fail_and_reap(self):
        for payload in (
            b"",
            b"[]\n",
            b"{}\n",
            b"\xff\n",
            b"{",
            b"not json\n",
            jsonl(snapshot(2, "final", "", "", 0)),
        ):
            with self.subTest(payload=payload):
                self.child(payload)
                with (
                    self.assertRaises(ProtocolError),
                    self.cli.recognize(self.wav, models=self.root),
                ):
                    self.fail("entered invalid stream")
                self.assertIsNotNone(self.process.returncode)

    def test_mili_uses_voice_ids_without_neutts_paths(self):
        self.child(jsonl(PCM, FINAL))
        os.environ.pop("TTS_LIBRARY")
        with self.cli.synthesize(
            "測試", self.output, engine="mili", voice="linxi", models=self.root, language="zh-Hant"
        ) as events:
            self.assertEqual(list(events), [PCM, FINAL])
        self.assertIn("--tts-engine=mili", self.argv)
        self.assertIn("--voice=linxi", self.argv)
        self.assertIn(f"--mili-models={self.root}", self.argv)
        self.assertFalse(any(a.startswith("--tts-threads") for a in self.argv))

    def test_early_exit_and_cancellation_reap_and_discard_staging(self):
        self.child(jsonl(PCM), wait=True)
        for action in ("cancel", "leave", "interrupt"):
            with self.subTest(action=action):
                try:
                    with self.cli.synthesize("--stream", self.output) as events:
                        self.assertIsNone(self.process.poll())
                        self.assertEqual(next(events), PCM)
                        self.assertIn("--text=--stream", self.argv)
                        self.assertNotIn("--stream", self.argv)
                        if action == "cancel":
                            events.cancel()
                            events.cancel()
                            self.assertIsNotNone(self.process.returncode)
                        elif action == "interrupt":
                            raise KeyboardInterrupt
                except KeyboardInterrupt:
                    self.assertEqual(action, "interrupt")
                self.assertEqual(list(events), [])
                self.assertIsNotNone(self.process.returncode)
                self.assertTrue(
                    self.process.stdout.closed and self.process.stderr.closed
                )
                self.assertEqual(list(self.root.iterdir()), [self.wav])

    def test_final_requires_clean_exit_and_complete_stream(self):
        for payload, code, error in (
            (jsonl(PCM), 0, ProtocolError),
            (jsonl(PCM, FINAL, FINAL), 0, ProtocolError),
            (jsonl(PCM, FINAL), 4, CliError),
            (jsonl(PCM, dict(FINAL, frames=3)), 0, ProtocolError),
        ):
            with self.subTest(payload=payload, code=code):
                self.child(payload, code=code)
                with self.cli.synthesize("text", self.output) as events:
                    self.assertEqual(next(events), PCM)
                    with self.assertRaises(error):
                        next(events)
                self.assertEqual(list(self.root.iterdir()), [self.wav])

    def test_publication_never_clobbers_concurrent_create(self):
        self.child(jsonl(PCM, FINAL))
        with self.cli.synthesize("text", self.output) as events:
            self.assertEqual(next(events), PCM)
            self.assertFalse(self.output.exists())
            self.output.write_bytes(b"other owner")
            with self.assertRaises(FileExistsError):
                next(events)
        self.assertEqual(self.output.read_bytes(), b"other owner")

    def test_wav_is_ready_only_at_successful_final(self):
        self.child(jsonl(PCM, FINAL))
        with self.cli.synthesize("text", self.output) as events:
            self.assertEqual(next(events), PCM)
            self.assertFalse(self.output.exists())
            self.assertEqual(next(events), FINAL)
            with wave.open(str(self.output), "rb") as audio:
                self.assertEqual(audio.readframes(2), bytes(4))
            self.assertEqual(list(events), [])
        self.assertCountEqual(self.root.iterdir(), [self.wav, self.output])


@unittest.skipUnless(CLI, "set SPEECH_TEST_CLI to a trusted absolute speech executable")
class RustCliTests(unittest.TestCase):
    def setUp(self):
        self.root = Path(self.enterContext(tempfile.TemporaryDirectory()))
        self.cli = SpeechRuntime(CLI)

    def test_conformance_and_replay(self):
        trace = self.root / "local trace.jsonl"
        summary = self.cli.conformance(trace)
        self.assertEqual(
            summary,
            {
                "steps": 16,
                "rendered_frames": 480,
                "duplicate_receipts": 1,
                "stale_rejections": 2,
                "cancellations": 1,
                "peak_waiting": 1,
            },
        )
        self.assertEqual(self.cli.replay(trace), summary)
        self.assertEqual(
            trace.read_bytes(),
            (BENCHMARKS / "fixtures/cancellation-v1.jsonl").read_bytes(),
        )
        with self.assertRaises(FileExistsError):
            self.cli.conformance(trace)
        trace.write_text("{}\n", encoding="utf-8")
        with self.assertRaises(CliError):
            self.cli.replay(trace)

    def test_evaluations_and_comparison(self):
        data = BENCHMARKS / "evaluation"
        for kind in ("asr", "tts", "duplex"):
            out = self.root / kind
            report = self.cli.bench(kind, data / f"{kind}.json", out)
            self.assertEqual(report["kind"], kind)
            self.assertEqual(report, json.loads((out / "metrics.json").read_bytes()))
            with self.assertRaises(FileExistsError):
                self.cli.bench(kind, data / f"{kind}.json", out)
        candidate = self.root / "candidate"
        expected = self.cli.bench("asr", data / "asr-candidate.json", candidate)
        self.assertEqual(
            self.cli.compare(self.root / "asr", candidate)["candidate"], expected
        )
        self.assertEqual(
            self.cli.compare(self.root / "asr/metrics.json", candidate)["candidate"],
            expected,
        )
        with self.assertRaises(CliError):
            self.cli.compare(self.root / "tts", candidate)

    def test_empty_asr_assets_fail_before_reading_input(self):
        wav = self.root / "silence.wav"
        wav.touch()
        with patch.dict(os.environ):
            os.environ.pop("SPEECH_TINYASR_LIBRARY", None)
            with (
                self.assertRaises(CliError),
                self.cli.recognize(wav, models=self.root, language="en"),
            ):
                self.fail("opened a recognizer with no assets")

    @unittest.skipUnless(
        MOCK_TTS, "set SPEECH_TEST_MOCK_TTS to the compiled tests/mock.c"
    )
    def test_cli_with_synthetic_neutts_abi(self):
        # The repo's mock.c asserts these exact relative paths, options and seed.
        self.enterContext(chdir(self.root))
        for name in ("backbone", "decoder", "voice"):
            Path(name).touch()
        Path("data").mkdir()
        self.enterContext(
            patch.dict(
                os.environ,
                {
                    "TTS_LIBRARY": MOCK_TTS,
                    "TTS_BACKBONE": "backbone",
                    "TTS_DECODER": "decoder",
                    "TTS_DATA": "data",
                    "TTS_TRANSCRIPT": "ok",
                    "TTS_VOICE_LANGUAGE": "en",
                },
            )
        )
        options = {
            "voice": "voice",
            "language": "en",
            "threads": 3,
            "seed": 2**64 - 1,
            "normalise": True,
        }
        with self.cli.synthesize("ok", "new.wav", **options) as events:
            rows = list(events)
        self.assertEqual(
            [row["type"] for row in rows],
            ["normalised", "generated_word", "pcm", "pcm", "final"],
        )
        self.assertEqual(rows[-1]["frames"], 3)
        with wave.open("new.wav", "rb") as audio:
            self.assertEqual(audio.getparams()[:4], (1, 2, 24000, 3))
        with (
            self.assertRaises(CliError),
            self.cli.synthesize("short", "failed.wav", **options) as events,
        ):
            list(events)
        self.assertFalse(Path("failed.wav").exists())
