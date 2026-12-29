"""Optional synchronous Python host for Speech Runtime."""

from ._process import CliError, EventStream, ProtocolError
from .cli import SpeechRuntime
from .events import (
    Comparison,
    ConformanceSummary,
    RecognitionEvent,
    Report,
    SynthesisEvent,
)
from .pcm import AudioFault, HostAudioStream, PcmError, PcmStatus, SuspendReason

__all__ = [
    "AudioFault",
    "CliError",
    "Comparison",
    "ConformanceSummary",
    "EventStream",
    "HostAudioStream",
    "PcmError",
    "PcmStatus",
    "ProtocolError",
    "RecognitionEvent",
    "Report",
    "SpeechRuntime",
    "SuspendReason",
    "SynthesisEvent",
]
