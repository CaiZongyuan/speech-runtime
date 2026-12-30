"""Synchronous, local file operations against a caller-selected speech CLI."""

import os
import wave
from collections.abc import Generator, Sequence
from contextlib import AbstractContextManager, closing
from pathlib import Path
from tempfile import TemporaryDirectory
from typing import Literal, cast

from ._inputs import PathLike, directory, file, integer
from ._process import EventStream, ProtocolError, Row, rows, stream
from .events import (
    Comparison,
    ConformanceSummary,
    EndOfUtterance,
    GeneratedWord,
    Normalised,
    Partial,
    PcmChunk,
    RecognitionEvent,
    RecognitionFinal,
    Report,
    Revision,
    SynthesisEvent,
    SynthesisFinal,
    Task,
)

_RECOGNITION = {
    "partial": Partial.__required_keys__,
    "commit": Revision.__required_keys__,
    "replace": Revision.__required_keys__,
    "eou": EndOfUtterance.__required_keys__,
    "final": RecognitionFinal.__required_keys__,
}
_SYNTHESIS = {
    "normalised": Normalised.__required_keys__,
    "generated_word": GeneratedWord.__required_keys__,
    "pcm": PcmChunk.__required_keys__,
    "final": SynthesisFinal.__required_keys__,
}


def _check_event(row: Row, fields: dict[str, frozenset[str]]) -> None:
    kind = row.get("type")
    if (
        not isinstance(kind, str)
        or kind not in fields
        or not fields[kind] <= row.keys()
    ):
        raise ProtocolError("unknown or incomplete speech event")


def _new_path(path: PathLike) -> Path:
    target = Path(path).absolute()
    if os.path.lexists(target):
        raise FileExistsError(target)
    return target


def _text(name: str, value: str) -> str:
    if not isinstance(value, str) or not value.strip() or "\0" in value:
        raise ValueError(f"expected nonempty {name} without NUL")
    return value


def _terms(dictionary: PathLike | None, project: str | None) -> list[str]:
    args = []
    if dictionary is not None:
        args.append(f"--dictionary={file(dictionary)}")
    if project is not None:
        args.append(f"--project={_text('project', project)}")
    return args


def _hints(name: str, values: Sequence[str]) -> list[str]:
    if isinstance(values, str) or len(values) > 32:
        raise ValueError(f"expected a sequence of up to 32 {name} entries")
    if sum(len(_text(name, value).encode()) for value in values) > 4096:
        raise ValueError(f"{name} entries exceed 4096 UTF-8 bytes")
    return [f"--{name}={value}" for value in values]


def _recognition(
    executable: Path, args: list[str], env: dict[str, str]
) -> Generator[RecognitionEvent, None, None]:
    with closing(rows(executable, args, env)) as records:
        for number, row in enumerate(records, start=1):
            _check_event(row, _RECOGNITION)
            if row["schema_version"] != 1 or row["sequence"] != number:
                raise ProtocolError("unexpected ASR schema or sequence")
            event = cast(RecognitionEvent, row)
            if event["type"] == "final":
                if next(records, None) is not None:
                    raise ProtocolError("extra record after ASR final")
                yield event
                return
            yield event
        raise ProtocolError("missing ASR final")


def _publish(wav: Path, output: Path, frames: int) -> None:
    try:
        with wave.open(str(wav), "rb") as audio:
            if audio.getparams()[:4] != (1, 2, 24000, frames) or frames < 1:
                raise ProtocolError(
                    "WAV format or length disagrees with synthesis events"
                )
            audio.setpos(frames - 1)
            if len(audio.readframes(1)) != 2:
                raise ProtocolError("truncated WAV")
    except (FileNotFoundError, EOFError, wave.Error) as error:
        raise ProtocolError("missing or invalid synthesis WAV") from error
    # A concurrent creator wins. Never replace or unlink the caller's destination.
    output.hardlink_to(wav)


def _synthesis(
    executable: Path, args: list[str], env: dict[str, str], output: Path
) -> Generator[SynthesisEvent, None, None]:
    # Force-killing the CLI bypasses Rust destructors, including NamedTempFile's.
    with TemporaryDirectory(dir=output.parent, prefix=".speech-") as staging:
        wav = Path(staging) / "audio.wav"
        frames = 0
        with closing(rows(executable, [*args, f"--output={wav}"], env)) as records:
            for row in records:
                _check_event(row, _SYNTHESIS)
                event = cast(SynthesisEvent, row)
                if event["type"] == "pcm":
                    count = event["frames"]
                    if (
                        event["first_frame"] != frames
                        or type(count) is not int
                        or count <= 0
                    ):
                        raise ProtocolError("invalid synthesis PCM range")
                    frames += count
                if event["type"] == "final":
                    if next(records, None) is not None:
                        raise ProtocolError("extra record after synthesis final")
                    if event["sample_rate"] != 24000 or event["frames"] != frames:
                        raise ProtocolError("inconsistent synthesis final")
                    _publish(wav, output, frames)
                    break
                yield event
            else:
                raise ProtocolError("missing synthesis final")
    yield event


class SpeechRuntime:
    """Use an explicit, trusted executable. Each operation starts a local process."""

    def __init__(self, executable: PathLike):
        self._executable = file(executable, trusted=True).resolve(strict=True)
        if os.name == "nt" and self._executable.suffix.lower() != ".exe":
            raise ValueError("supply the speech .exe directly")
        if not os.access(self._executable, os.X_OK):
            raise PermissionError(self._executable)

    def recognize(
        self,
        wav: PathLike,
        *,
        models: PathLike,
        language: str = "zh-Hans",
        threads: int = 1,
        beam: int = 4,
        hotwords: Sequence[str] = (),
        context: Sequence[str] = (),
        dictionary: PathLike | None = None,
        project: str | None = None,
        verbatim: bool = False,
    ) -> AbstractContextManager[EventStream[RecognitionEvent]]:
        """Stream unmerged recognition snapshots from a local WAV."""
        if language.lower() not in ("zh", "zh-hans", "zh-hant", "en"):
            raise ValueError("expected zh, zh-Hans, zh-Hant or en")
        args = [
            "asr",
            f"--file={file(wav)}",
            f"--models={directory(models)}",
            f"--language={language}",
            f"--threads={integer('threads', threads, 32, minimum=1)}",
            f"--beam={integer('beam', beam, 32, minimum=1)}",
            *_hints("hotword", hotwords),
            *_hints("context", context),
            *_terms(dictionary, project),
        ]
        if verbatim:
            args.append("--verbatim")
        env = os.environ.copy()
        if "SPEECH_TINYASR_LIBRARY" in env:
            file(env["SPEECH_TINYASR_LIBRARY"], trusted=True)
        return stream(_recognition(self._executable, args, env))

    def synthesize(
        self,
        text: str,
        output: PathLike,
        *,
        engine: Literal["neutts", "mili"] = "neutts",
        models: PathLike | None = None,
        voice: PathLike | None = None,
        language: str = "zh",
        threads: int | None = None,
        seed: int = 42,
        dictionary: PathLike | None = None,
        project: str | None = None,
        normalise: bool = False,
    ) -> AbstractContextManager[EventStream[SynthesisEvent]]:
        """Stream word and PCM metadata. Publish a new WAV on successful final."""
        target = _new_path(output)
        directory(target.parent)
        if len(_text("text", text).encode()) > 64 * 1024:
            raise ValueError("text exceeds 64 KiB of UTF-8")
        args = [
            "tts",
            f"--text={text}",
            f"--lang={_text('language', language)}",
            f"--seed={integer('seed', seed, 2**64 - 1)}",
            *_terms(dictionary, project),
        ]
        env = os.environ.copy()
        if engine == "mili":
            if language not in ("zh", "zh-Hans", "zh-Hant"):
                raise ValueError("Mili-TTS supports Mandarin Chinese")
            if threads is not None or normalise:
                raise ValueError("threads and normalise apply to NeuTTS only")
            selected = "suqing" if voice is None else os.fspath(voice)
            if selected not in ("suqing", "linxi", "luchuan"):
                raise ValueError("expected a Mili voice ID: suqing, linxi or luchuan")
            args.extend(["--tts-engine=mili", f"--voice={selected}"])
            if models is not None:
                args.append(f"--mili-models={directory(models)}")
            return stream(_synthesis(self._executable, args, env, target))
        if engine != "neutts" or models is not None:
            raise ValueError("expected neutts or mili, models applies only to mili")
        count = 4 if threads is None else threads
        args.append(f"--tts-threads={integer('threads', count, 2**16 - 1)}")
        if normalise:
            args.append("--normalise")
        if voice is not None:
            env["TTS_VOICE"] = os.fspath(voice)
        for name in (
            "TTS_LIBRARY",
            "TTS_BACKBONE",
            "TTS_DECODER",
            "TTS_DATA",
            "TTS_VOICE",
            "TTS_TRANSCRIPT",
            "TTS_VOICE_LANGUAGE",
        ):
            _text(name, env.get(name, ""))
        file(env["TTS_LIBRARY"], trusted=True)
        for name in ("TTS_BACKBONE", "TTS_DECODER", "TTS_VOICE"):
            file(env[name])
        directory(env["TTS_DATA"])
        return stream(_synthesis(self._executable, args, env, target))

    def _single(
        self, args: list[str], keys: frozenset[str], schema: str | None = None
    ) -> Row:
        with closing(rows(self._executable, args, os.environ.copy())) as records:
            row = next(records, None)
            if row is None or next(records, None) is not None or not keys <= row.keys():
                raise ProtocolError(f"expected one complete {args[0]} result")
            if schema is not None and row.get("schema") != schema:
                raise ProtocolError(f"unexpected {args[0]} schema")
            return row

    def conformance(self, trace: PathLike | None = None) -> ConformanceSummary:
        args = ["conformance"]
        if trace is not None:
            args.append(f"--trace={_new_path(trace)}")
        return cast(
            ConformanceSummary, self._single(args, ConformanceSummary.__required_keys__)
        )

    def replay(self, trace: PathLike) -> ConformanceSummary:
        args = ["replay", f"--trace={file(trace)}"]
        return cast(
            ConformanceSummary, self._single(args, ConformanceSummary.__required_keys__)
        )

    def bench(self, kind: Task, manifest: PathLike, out: PathLike) -> Report:
        """Evaluate recorded observations into a new directory using the Rust scorer."""
        if kind not in ("asr", "tts", "duplex"):
            raise ValueError("expected asr, tts or duplex")
        args = [
            "bench",
            kind,
            f"--manifest={file(manifest)}",
            f"--out={_new_path(out)}",
        ]
        return cast(
            Report, self._single(args, Report.__required_keys__, "speech.metrics.v1")
        )

    def compare(self, baseline: PathLike, candidate: PathLike) -> Comparison:
        args = [
            "compare",
            f"--baseline={Path(baseline)}",
            f"--candidate={Path(candidate)}",
        ]
        return cast(
            Comparison,
            self._single(args, Comparison.__required_keys__, "speech.compare.v1"),
        )
