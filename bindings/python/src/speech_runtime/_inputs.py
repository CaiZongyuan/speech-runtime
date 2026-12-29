import os
from pathlib import Path
from typing import TypeAlias

PathLike: TypeAlias = str | os.PathLike[str]


def file(path: PathLike, *, trusted: bool = False) -> Path:
    value = Path(path)
    if trusted and not value.is_absolute():
        raise ValueError("supply an absolute path to the trusted executable or library")
    if not value.is_file():
        raise FileNotFoundError(f"expected a local file: {value}")
    return value


def directory(path: PathLike) -> Path:
    value = Path(path)
    if not value.is_dir():
        raise NotADirectoryError(value)
    return value


def integer(name: str, value: int, maximum: int, *, minimum: int = 0) -> int:
    if (
        isinstance(value, bool)
        or not isinstance(value, int)
        or not minimum <= value <= maximum
    ):
        raise ValueError(f"{name} must be an integer in {minimum}..{maximum}")
    return value
