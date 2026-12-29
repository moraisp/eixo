# /// script
# requires-python = ">=3.10,<3.13"
# dependencies = ["kokoro-onnx>=0.4", "soundfile"]
# ///
"""Speaks the lines of the video with Kokoro, a small speech model that runs on this machine.

    uv run voice/speak.py <lines.json> <folder>

`lines.json` has "say" (how to pronounce some words, as IPA) and "lines", a list of {"id", "text", "voice",
"speed"}. Each line becomes <folder>/<id>.wav, and its length in seconds is printed. The model files are
downloaded once into ~/.cache/eixo-video/kokoro (about 350 MB).
"""
import json
import sys
import urllib.request
from pathlib import Path

import soundfile
from kokoro_onnx import Kokoro

MODEL = Path.home() / ".cache" / "eixo-video" / "kokoro"
FILES = "https://github.com/thewh1teagle/kokoro-onnx/releases/download/model-files-v1.0/"

script, folder = json.loads(Path(sys.argv[1]).read_text()), Path(sys.argv[2])
MODEL.mkdir(parents=True, exist_ok=True)
folder.mkdir(parents=True, exist_ok=True)
for name in ("kokoro-v1.0.onnx", "voices-v1.0.bin"):
    if not (MODEL / name).exists():
        print(f"downloading {name}", file=sys.stderr)
        urllib.request.urlretrieve(FILES + name, MODEL / name)

kokoro = Kokoro(str(MODEL / "kokoro-v1.0.onnx"), str(MODEL / "voices-v1.0.bin"))
sounds = lambda text: kokoro.tokenizer.phonemize(text, "en-us")
# A word that the model would read wrong is replaced by its sounds, after the line was turned into sounds.
say = {sounds(word): ipa for word, ipa in script.get("say", {}).items()}

for line in script["lines"]:
    spoken = sounds(line["text"])
    for wrong, right in say.items():
        spoken = spoken.replace(wrong, right)
    samples, rate = kokoro.create(spoken, voice=line["voice"], speed=line.get("speed", 1.0), is_phonemes=True)
    soundfile.write(folder / f"{line['id']}.wav", samples, rate)
    print(f"{line['id']}\t{len(samples) / rate:.3f}")
