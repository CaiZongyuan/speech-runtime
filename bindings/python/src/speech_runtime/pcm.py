"""Worker-thread binding to crates/speech-ffi/include/speech_pcm.h."""

from __future__ import annotations

import ctypes as c
from array import array
from enum import IntEnum
from threading import Lock
from types import TracebackType
from typing import Never, Self
from weakref import finalize

from ._inputs import PathLike, file, integer

_VERSION = 1
_U64_MAX = 2**64 - 1


class PcmStatus(IntEnum):
    OK = 0
    VERSION_MISMATCH = 1
    INVALID_ARGUMENT = 2
    INVALID_FRAME = 3
    ALREADY_ACTIVE = 4
    SUSPENDED = 5
    FAULTED = 6
    STOPPED = 7
    WRONG_CLOCK = 8
    MISSING_DISCONTINUITY = 9
    FORMAT_CHANGED = 10
    OVERLAPPING_FRAMES = 11
    NON_MONOTONIC_TIMESTAMP = 12
    PANIC = 13


class SuspendReason(IntEnum):
    INTERRUPTION = 1
    ROUTE_CHANGED = 2
    BACKGROUND = 3


class AudioFault(IntEnum):
    PERMISSION_DENIED = 4
    DEVICE_LOST = 5
    DEVICE_FAILURE = 6


class PcmError(RuntimeError):
    def __init__(self, status: int):
        self.status = PcmStatus(status)
        super().__init__(self.status.name)


class _Frame(c.Structure):
    _fields_ = [
        ("clock", c.c_uint64),
        ("first_frame", c.c_uint64),
        ("timestamp_ns", c.c_uint64),
        ("sample_rate", c.c_uint32),
        ("channels", c.c_uint16),
        ("discontinuity", c.c_uint16),
    ]


def _load(path: PathLike) -> c.CDLL:
    lib = c.CDLL(str(file(path, trusted=True)))
    lib.speech_pcm_v1_version.argtypes = []
    lib.speech_pcm_v1_version.restype = c.c_uint32
    if lib.speech_pcm_v1_version() != _VERSION:
        raise PcmError(PcmStatus.VERSION_MISMATCH)
    handle = c.c_void_p
    signatures = {
        "create": [c.c_uint32, c.c_uint64, c.POINTER(handle)],
        "release": [c.POINTER(handle)],
        "accept_i16": [handle, _Frame, c.POINTER(c.c_int16), c.c_size_t],
        "accept_f32": [handle, _Frame, c.POINTER(c.c_float), c.c_size_t],
        "suspend": [handle, c.c_uint32],
        "resume": [handle, c.c_uint64],
        "fault": [handle, c.c_uint32],
        "reset": [handle],
    }
    for name, args in signatures.items():
        function = getattr(lib, f"speech_pcm_v1_{name}")
        function.argtypes = args
        function.restype = c.c_int32
    return lib


def _release(lib: c.CDLL, slot: c.c_void_p) -> None:
    status = lib.speech_pcm_v1_release(c.byref(slot))
    if status:
        raise PcmError(status)


class HostAudioStream:
    """Own one C handle. Submit interleaved native signed shorts or floats."""

    def __init__(self, library: PathLike, clock: int):
        integer("clock", clock, _U64_MAX)
        self._lib = _load(library)
        self._slot = c.c_void_p()
        self._lock = Lock()
        self._release = finalize(self, _release, self._lib, self._slot)
        status = self._lib.speech_pcm_v1_create(_VERSION, clock, c.byref(self._slot))
        if status:
            raise PcmError(status)

    def __enter__(self) -> Self:
        if not self._slot.value:
            raise ValueError("closed PCM stream")
        return self

    def __reduce__(self) -> Never:
        raise TypeError(
            "a PCM stream owns one native handle and cannot be copied or pickled"
        )

    def __exit__(
        self,
        exc_type: type[BaseException] | None,
        exc: BaseException | None,
        tb: TracebackType | None,
    ) -> None:
        self.close()

    def close(self) -> None:
        with self._lock:
            self._release()

    def _call(self, name: str, *args: object) -> None:
        # CDLL releases the GIL, so release and all calls must share this lock.
        with self._lock:
            if not self._slot.value:
                raise ValueError("closed PCM stream")
            status = getattr(self._lib, f"speech_pcm_v1_{name}")(self._slot, *args)
            if status == PcmStatus.PANIC:
                self._release()
            if status:
                raise PcmError(status)

    def accept(
        self,
        samples: array[int] | array[float],
        *,
        clock: int,
        first_frame: int,
        timestamp_ns: int,
        sample_rate: int,
        channels: int,
        discontinuity: bool = False,
    ) -> int:
        """Return the accepted frame count, or raise with zero accepted frames."""
        if not isinstance(discontinuity, bool):
            raise TypeError("discontinuity must be a bool")
        frame = _Frame(
            integer("clock", clock, _U64_MAX),
            integer("first_frame", first_frame, _U64_MAX),
            integer("timestamp_ns", timestamp_ns, _U64_MAX),
            integer("sample_rate", sample_rate, 2**32 - 1),
            integer("channels", channels, 2**16 - 1),
            discontinuity,
        )
        # Snapshot mutable Python storage before lending it to Rust without the GIL.
        with memoryview(samples) as data:
            if data.ndim != 1 or not data.c_contiguous:
                raise TypeError("expected one interleaved array")
            count = len(data)
            if data.format == "h" and data.itemsize == 2:
                self._call(
                    "accept_i16",
                    frame,
                    (c.c_int16 * count).from_buffer_copy(data),
                    count,
                )
            elif data.format == "f" and data.itemsize == 4:
                self._call(
                    "accept_f32",
                    frame,
                    (c.c_float * count).from_buffer_copy(data),
                    count,
                )
            else:
                raise TypeError("expected array('h') or array('f')")
        return count // channels

    def suspend(self, reason: SuspendReason) -> None:
        self._call("suspend", SuspendReason(reason).value)

    def resume(self, clock: int) -> None:
        self._call("resume", integer("clock", clock, _U64_MAX))

    def fault(self, cause: AudioFault) -> None:
        self._call("fault", AudioFault(cause).value)

    def reset(self) -> None:
        self._call("reset")
