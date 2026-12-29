"""The CLI's JSON objects, including the original ASR revision snapshots."""

from typing import Literal, NotRequired, TypeAlias, TypedDict


class Word(TypedDict):
    text: str
    start: float
    end: float
    join: bool


class _Snapshot(TypedDict):
    schema_version: Literal[1]
    session_id: int
    segment_id: int
    language: Literal["zh-Hans", "zh-Hant", "en"]
    sequence: int
    revision: int
    source_time_ns: int
    observed_time_ns: int
    raw_text: str
    stable_text: str
    text: str
    cleanup_fallback: NotRequired[bool]


class Partial(_Snapshot):
    type: Literal["partial"]
    open: list[Word]
    tail: list[Word]


class Revision(_Snapshot):
    type: Literal["commit", "replace"]
    words: list[Word]


class EndOfUtterance(_Snapshot):
    type: Literal["eou"]
    at: float
    p: float


class RecognitionFinal(_Snapshot):
    type: Literal["final"]


RecognitionEvent: TypeAlias = Partial | Revision | EndOfUtterance | RecognitionFinal


class Normalised(TypedDict):
    type: Literal["normalised"]
    segment: int
    text: str


class GeneratedWord(TypedDict):
    type: Literal["generated_word"]
    segment: int
    index: int
    text: str
    start_s: float
    end_s: float


class PcmChunk(TypedDict):
    type: Literal["pcm"]
    segment: int
    first_frame: int
    frames: int


class SynthesisFinal(TypedDict):
    type: Literal["final"]
    sample_rate: int
    frames: int
    words: int
    load_ms: float
    first_pcm_ms: float
    elapsed_ms: float


SynthesisEvent: TypeAlias = Normalised | GeneratedWord | PcmChunk | SynthesisFinal


class ConformanceSummary(TypedDict):
    steps: int
    rendered_frames: int
    duplicate_receipts: int
    stale_rejections: int
    cancellations: int
    peak_waiting: int


Task: TypeAlias = Literal["asr", "tts", "duplex"]


class Metrics(TypedDict):
    cases: int
    ratios: dict[str, dict[str, int | float | None]]
    distributions: dict[str, dict[str, int | None]]


class Report(TypedDict):
    schema: Literal["speech.metrics.v1"]
    kind: Task
    split: Literal["train", "dev", "holdout"]
    dataset: dict[str, str]
    producer: dict[str, object] | None
    observations_sha256: str
    cases_sha256: str
    overall: Metrics
    by_language: dict[str, Metrics]
    by_category: dict[str, Metrics]


class Comparison(TypedDict):
    schema: Literal["speech.compare.v1"]
    baseline: Report
    candidate: Report
    overall_delta: dict[str, object]
