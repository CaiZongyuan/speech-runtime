"""Prepare the fixed dev-clean sample from a local, verified OpenSLR 12 archive."""

import argparse
import hashlib
import json
from pathlib import Path, PurePosixPath
import subprocess
import tarfile
import wave


ARCHIVE_SHA256 = "76f87d090650617fca0cac8f88b9416e0ebf80350acb97b343a85fa903728ab3"


def prepare(archive_path, out):
    with archive_path.open("rb") as source:
        if hashlib.file_digest(source, "sha256").hexdigest() != ARCHIVE_SHA256:
            raise ValueError("expected the pinned LibriSpeech dev-clean.tar.gz")

    # Select by path alone, keeping just one FLAC per reader in memory.
    selected = {}
    transcripts = {}
    with tarfile.open(archive_path, "r|gz") as archive:
        for member in archive:
            path = PurePosixPath(member.name)
            if not member.isfile() or path.parts[:2] != ("LibriSpeech", "dev-clean"):
                continue
            speaker = path.parts[2]
            if path.suffix == ".flac":
                if speaker not in selected or path < selected[speaker][0]:
                    selected[speaker] = (path, archive.extractfile(member).read())
            elif path.name.endswith(".trans.txt"):
                transcripts[path.parent] = archive.extractfile(member).read()
    if len(selected) != 40:
        raise ValueError("expected 40 dev-clean speakers")

    out.mkdir(parents=True)
    clips = []
    for speaker, (path, flac) in sorted(selected.items()):
        lines = transcripts[path.parent].decode("utf-8").splitlines()
        (reference,) = [line.split(" ", 1)[1] for line in lines if line.startswith(path.stem + " ")]
        # The pinned release is 16 kHz mono, 16-bit. Decode losslessly without filters.
        pcm = subprocess.run(
            ["ffmpeg", "-v", "error", "-xerror", "-i", "pipe:0", "-f", "s16le", "pipe:1"],
            input=flac, stdout=subprocess.PIPE, check=True,
        ).stdout
        wav = path.stem + ".wav"
        with wave.open(str(out / wav), "wb") as audio:
            audio.setparams((1, 2, 16000, 0, "NONE", "not compressed"))
            audio.writeframes(pcm)
        clips.append({
            "id": path.stem, "split": "dev", "speaker": speaker,
            "session": path.parent.name, "source": path.parent.name,
            "wav": wav, "frames": len(pcm) // 2,
            "input_sha256": hashlib.sha256(pcm).hexdigest(),
            "language": "en", "category": "read-speech", "reference": reference,
        })

    corpus = {
        "schema": "speech.asr.corpus.v1",
        "source": "LibriSpeech (c) 2014 Vassil Panayotov, https://www.openslr.org/12/",
        "revision": f"dev-clean.tar.gz sha256:{ARCHIVE_SHA256} first-per-reader-v1",
        "basis": "licensed", "license": "CC BY 4.0 https://creativecommons.org/licenses/by/4.0/",
        "retention": "Local development corpus and observations only.",
        "retain_observations": True, "clips": clips,
    }
    data = (json.dumps(corpus, ensure_ascii=False, indent=2, sort_keys=True) + "\n").encode()
    (out / "corpus.json").write_bytes(data)
    print(hashlib.sha256(data).hexdigest())


if __name__ == "__main__":
    parser = argparse.ArgumentParser(description=__doc__)
    parser.add_argument("archive", type=Path)
    parser.add_argument("out", type=Path)
    args = parser.parse_args()
    prepare(args.archive, args.out)
