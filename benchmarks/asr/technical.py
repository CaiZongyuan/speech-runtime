"""Prepare a synthetic development corpus with Windows offline desktop voices."""

import argparse
import csv
import hashlib
import io
import json
from pathlib import Path
import subprocess
import wave


PROMPTS = Path(__file__).resolve().parents[1] / "tts/listening-v1.tsv"
PROMPTS_SHA256 = "e93dd1b7c6c1b12b33b9a51d9c00c26b8d74bbe8d9babc8acb636ccc989d5ea4"
VOICES = {"zh": "Microsoft Huihui Desktop", "en": "Microsoft Zira Desktop"}
TERMS = ["hello", "transformer", "API", "GPU", "PyTorch", "AlphaFold", "getUserID",
         "Ada Lovelace", "Kubernetes", "Docker"]

# Pass data on stdin, independent of the shell code and current code page.
SYNTHESIZE = r"""
$ErrorActionPreference = 'Stop'
Add-Type -AssemblyName System.Speech
$format = [System.Speech.AudioFormat.SpeechAudioFormatInfo]::new(
    16000, [System.Speech.AudioFormat.AudioBitsPerSample]::Sixteen,
    [System.Speech.AudioFormat.AudioChannel]::Mono)
$synth = [System.Speech.Synthesis.SpeechSynthesizer]::new()
try {
    $items = ConvertFrom-Json -InputObject ([Console]::In.ReadToEnd())
    foreach ($item in $items) {
        $synth.SelectVoice($item.speaker)
        if ($synth.Voice.Name -ne $item.speaker) { throw 'Requested voice unavailable' }
        $synth.SetOutputToWaveFile((Join-Path $PWD $item.wav), $format)
        $synth.Speak($item.reference)
        $synth.SetOutputToNull()
    }
} finally {
    $synth.Dispose()
}
"""


def prepare(out):
    source = PROMPTS.read_text(encoding="utf-8")
    if hashlib.sha256(source.encode()).hexdigest() != PROMPTS_SHA256:
        raise ValueError("unexpected listening-v1 prompts")
    clips = []
    for prompt in csv.DictReader(io.StringIO(source), delimiter="\t"):
        language = prompt["language"]
        speaker = VOICES[language]
        clips.append({
            "id": prompt["id"], "split": "dev", "speaker": speaker,
            "session": speaker, "source": prompt["id"], "wav": prompt["id"] + ".wav",
            "language": "zh-Hans" if language == "zh" else "en",
            "category": prompt["category"], "reference": prompt["text"],
        })
    out.mkdir(parents=True)
    subprocess.run(["powershell.exe", "-NoProfile", "-NonInteractive", "-Command", SYNTHESIZE],
                   cwd=out, input=json.dumps(clips).encode("ascii"), check=True)
    for clip in clips:
        with wave.open(str(out / clip["wav"]), "rb") as audio:
            if (audio.getnchannels(), audio.getsampwidth(), audio.getframerate()) != (1, 2, 16000):
                raise ValueError("unexpected synthetic audio format")
            clip["frames"] = audio.getnframes()
            clip["input_sha256"] = hashlib.sha256(audio.readframes(clip["frames"])).hexdigest()
    corpus = {
        "schema": "speech.asr.corpus.v1", "basis": "synthetic",
        "source": "Speech Runtime listening-v1 prompts and local Windows System.Speech voices",
        "revision": "technical-v1 prompts-lf-sha256:" + PROMPTS_SHA256,
        "license": "MIT prompts. Installed desktop voice terms apply to synthesized audio.",
        "retention": "Private local development checks only", "retain_observations": True,
        "dev_hotwords": TERMS, "clips": clips,
    }
    data = (json.dumps(corpus, ensure_ascii=False, sort_keys=True, indent=2) + "\n").encode()
    with (out / "corpus.json").open("xb") as output:
        output.write(data)
    print(hashlib.sha256(data).hexdigest())


if __name__ == "__main__":
    parser = argparse.ArgumentParser(description=__doc__)
    parser.add_argument("out", type=Path, help="fresh local output directory")
    prepare(parser.parse_args().out)
