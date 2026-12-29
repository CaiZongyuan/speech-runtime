"""Mirror the synthetic C smoke case with the public Python binding."""

import os
import sys
import unittest
from array import array
from copy import copy
from unittest.mock import patch

from speech_runtime import (
    AudioFault,
    HostAudioStream,
    PcmError,
    PcmStatus,
    SuspendReason,
)

LIBRARY = os.environ.get("SPEECH_TEST_PCM_LIBRARY")


class AbiTests(unittest.TestCase):
    def test_path_and_version_checked_before_create(self):
        with patch("ctypes.CDLL") as load:
            with self.assertRaises(ValueError):
                HostAudioStream("speech_ffi.dll", 7)
            load.assert_not_called()
            lib = load.return_value
            lib.speech_pcm_v1_version.return_value = 2
            with self.assertRaises(PcmError) as error:
                HostAudioStream(sys.executable, 7)
            self.assertEqual(error.exception.status, PcmStatus.VERSION_MISMATCH)
            lib.speech_pcm_v1_create.assert_not_called()


@unittest.skipUnless(
    LIBRARY, "set SPEECH_TEST_PCM_LIBRARY to a trusted, matching speech-ffi cdylib"
)
class HostAudioTests(unittest.TestCase):
    def rejected(self, status, operation, *args, **kwargs):
        with self.assertRaises(PcmError) as error:
            operation(*args, **kwargs)
        self.assertEqual(error.exception.status, status)

    def test_interruption_restart_fault_and_release(self):
        mono = array("h", [0]) * 160
        stereo = array("f", [0.0]) * 960
        frame = {
            "clock": 7,
            "first_frame": 0,
            "timestamp_ns": 0,
            "sample_rate": 16000,
            "channels": 1,
        }
        with HostAudioStream(LIBRARY, 7) as stream:
            self.rejected(PcmStatus.ALREADY_ACTIVE, stream.resume, 8)
            self.assertEqual(stream.accept(mono, **frame), 160)
            mono[0] = 123
            self.rejected(PcmStatus.OVERLAPPING_FRAMES, stream.accept, mono, **frame)
            stream.suspend(SuspendReason.INTERRUPTION)
            self.rejected(PcmStatus.SUSPENDED, stream.accept, mono, **frame)
            self.rejected(PcmStatus.WRONG_CLOCK, stream.resume, 7)
            stream.resume(8)
            self.rejected(PcmStatus.WRONG_CLOCK, stream.accept, mono, **frame)
            frame.update(
                clock=8, timestamp_ns=10_000_000, sample_rate=48000, channels=2
            )
            self.rejected(PcmStatus.INVALID_FRAME, stream.accept, stereo[:-1], **frame)
            self.rejected(
                PcmStatus.MISSING_DISCONTINUITY, stream.accept, stereo, **frame
            )
            self.assertEqual(stream.accept(stereo, discontinuity=True, **frame), 480)
            frame.update(first_frame=480, timestamp_ns=20_000_000)
            self.rejected(PcmStatus.FORMAT_CHANGED, stream.accept, mono, **frame)
            self.assertEqual(stream.accept(stereo, **frame), 480)
            stream.fault(AudioFault.DEVICE_LOST)
            self.rejected(PcmStatus.FAULTED, stream.resume, 9)
            stream.reset()
            self.rejected(PcmStatus.STOPPED, stream.accept, stereo, **frame)
            stream.resume(9)
            frame.update(clock=9, discontinuity=True)
            self.rejected(
                PcmStatus.NON_MONOTONIC_TIMESTAMP, stream.accept, stereo, **frame
            )
            frame.update(timestamp_ns=30_000_000)
            self.assertEqual(stream.accept(stereo, **frame), 480)
        stream.close()
        with self.assertRaisesRegex(ValueError, "closed"):
            stream.reset()

    def test_invalid_inputs_cannot_wrap_or_advance_the_cursor(self):
        with HostAudioStream(LIBRARY, 1) as stream:
            frame = {
                "clock": 1,
                "first_frame": 0,
                "timestamp_ns": 0,
                "sample_rate": 16000,
                "channels": 1,
            }
            pcm = array("h", [42])
            for field, value in (
                ("timestamp_ns", -1),
                ("clock", 2**64 + 1),
                ("channels", 65537),
            ):
                with self.assertRaises(ValueError):
                    stream.accept(pcm, **{**frame, field: value})
            with self.assertRaises(TypeError):
                stream.accept(array("H", [0]), **frame)
            with self.assertRaises(TypeError):
                copy(stream)
            self.rejected(PcmStatus.INVALID_FRAME, stream.accept, array("h"), **frame)
            self.assertEqual(stream.accept(pcm, **frame), 1)
