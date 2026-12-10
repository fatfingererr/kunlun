"""Short tones for the sounds of kunlun-chan, written with the standard library only.

Nothing here is third-party material: each sound is a sum of sine waves with a fast attack and an
exponential decay, written as 16-bit mono WAV at 44.1 kHz. The files go into the character folder
and are not tracked by git.

Usage:
    python -I tools/make_sounds.py <character_dir>

Output:
    <character_dir>/sounds/{fill,profit_exit,stop_out,notice,pause}.wav
"""
import math
import os
import struct
import sys
import wave

RATE = 44100
VOLUME = 0.35

# name: list of (start in seconds, frequency in hertz, length in seconds)
SOUNDS = {
    # one short tick
    "fill": [(0.00, 880.0, 0.12)],
    # a rising pair
    "profit_exit": [(0.00, 659.25, 0.14), (0.12, 987.77, 0.30)],
    # a falling pair
    "stop_out": [(0.00, 392.00, 0.16), (0.14, 261.63, 0.34)],
    # a single bell-like tone with a soft fifth
    "notice": [(0.00, 740.0, 0.35), (0.00, 1110.0, 0.35)],
    # two equal low taps
    "pause": [(0.00, 330.0, 0.10), (0.16, 330.0, 0.10)],
}


def render(notes):
    length = max(start + dur for start, _, dur in notes)
    count = int(RATE * (length + 0.05))
    samples = [0.0] * count
    for start, freq, dur in notes:
        first = int(RATE * start)
        for i in range(int(RATE * dur)):
            t = i / RATE
            attack = min(1.0, t / 0.005)
            decay = math.exp(-5.0 * t / dur)
            if first + i < count:
                samples[first + i] += attack * decay * math.sin(2 * math.pi * freq * t)
    peak = max(1e-9, max(abs(v) for v in samples))
    return [v / peak * VOLUME for v in samples]


def write(path, samples):
    with wave.open(path, "wb") as out:
        out.setnchannels(1)
        out.setsampwidth(2)
        out.setframerate(RATE)
        out.writeframes(b"".join(struct.pack("<h", int(v * 32767)) for v in samples))


def main():
    if len(sys.argv) != 2:
        sys.exit(__doc__)
    folder = os.path.join(sys.argv[1], "sounds")
    os.makedirs(folder, exist_ok=True)
    for name, notes in SOUNDS.items():
        write(os.path.join(folder, name + ".wav"), render(notes))
        print("wrote", os.path.join(folder, name + ".wav"))


if __name__ == "__main__":
    main()
