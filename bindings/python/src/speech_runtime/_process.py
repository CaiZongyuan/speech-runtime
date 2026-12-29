"""One bounded JSONL reader per CLI invocation. The consumer drives stdout."""

import json
import subprocess
from collections.abc import Generator, Iterator
from contextlib import contextmanager
from pathlib import Path
from threading import Thread
from typing import BinaryIO, TypeVar


class CliError(RuntimeError):
    """The command exited unsuccessfully. Only the tail of stderr is retained."""

    def __init__(self, command: str, returncode: int, stderr: bytes):
        self.returncode = returncode
        self.stderr = stderr.decode("utf-8", errors="replace").strip()
        super().__init__(f"speech {command} exited with {returncode}: {self.stderr}")


class ProtocolError(RuntimeError):
    """The configured CLI returned unexpected or incomplete JSONL."""


_MAX_LINE = 64 * 1024 * 1024
_STDERR_LIMIT = 8192
Row = dict[str, object]


def _drain(stderr: BinaryIO, tail: bytearray) -> None:
    # A full stderr pipe would otherwise stall both the CLI and the stdout reader.
    while block := stderr.read(_STDERR_LIMIT):
        tail.extend(block)
        del tail[:-_STDERR_LIMIT]


def _invalid_number(value: str) -> None:
    raise ValueError(value)


def _read(stdout: BinaryIO) -> Iterator[Row]:
    number = 0
    while line := stdout.readline(_MAX_LINE + 1):
        number += 1
        if len(line) > _MAX_LINE or not line.endswith(b"\n"):
            raise ProtocolError(f"oversized or truncated JSONL record {number}")
        try:
            row = json.loads(line.decode("utf-8"), parse_constant=_invalid_number)
        except (ValueError, RecursionError) as error:
            raise ProtocolError(f"invalid JSONL record {number}") from error
        if not isinstance(row, dict):
            raise ProtocolError(f"expected an object at JSONL record {number}")
        yield row


def rows(
    executable: Path, args: list[str], env: dict[str, str]
) -> Generator[Row, None, None]:
    with subprocess.Popen(
        [str(executable), *args],
        stdin=subprocess.DEVNULL,
        stdout=subprocess.PIPE,
        stderr=subprocess.PIPE,
        env=env,
    ) as process:
        assert process.stdout is not None and process.stderr is not None
        tail = bytearray()
        reader = Thread(target=_drain, args=(process.stderr, tail))
        try:
            reader.start()
            yield from _read(process.stdout)
            code = process.wait()
        finally:
            if process.poll() is None:
                process.kill()
            process.wait()
            if reader.ident is not None:
                reader.join()
        if code:
            raise CliError(args[0], code, bytes(tail))


_T = TypeVar("_T")


class EventStream(Iterator[_T]):
    """Consume in one thread. Call cancel between events to stop and reap the CLI."""

    def __init__(self, source: Generator[_T, None, None]):
        self._source = source
        # Surface launch, load and first-record errors on entering the context.
        self._first: _T | None = next(source)

    def __next__(self) -> _T:
        if self._first is not None:
            first, self._first = self._first, None
            return first
        return next(self._source)

    def cancel(self) -> None:
        self._first = None
        self._source.close()


@contextmanager
def stream(source: Generator[_T, None, None]) -> Iterator[EventStream[_T]]:
    events = EventStream(source)
    try:
        yield events
    finally:
        events.cancel()
