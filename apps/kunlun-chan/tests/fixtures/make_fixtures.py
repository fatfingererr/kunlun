"""Writes the two tiny animated WebP clips of the unit tests next to this script.

mini_loop.webp: 3 frames of 16x16 with delays 80, 160 and 80 ms, with transparent, opaque and
partly transparent pixels. mini_once.webp: 2 frames of 16x16, 100 ms each. Both stay under 1 KB.

Usage (Pillow 11 or later with WebP animation support):
    python -I make_fixtures.py
"""
import os

from PIL import Image, ImageDraw

SIZE = 16
HERE = os.path.dirname(os.path.abspath(__file__))


def frame(shade):
    """A disc with a soft rim on a transparent background, in a shade of green."""
    img = Image.new("RGBA", (SIZE, SIZE), (0, 0, 0, 0))
    d = ImageDraw.Draw(img)
    d.ellipse([1, 1, SIZE - 2, SIZE - 2], fill=(40, shade, 120, 128))
    d.ellipse([3, 3, SIZE - 4, SIZE - 4], fill=(40, shade, 120, 255))
    return img


def save(name, shades, delays):
    frames = [frame(s) for s in shades]
    frames[0].save(
        os.path.join(HERE, name),
        save_all=True,
        append_images=frames[1:],
        duration=delays,
        loop=0,
        lossless=True,
        minimize_size=False,
    )


save("mini_loop.webp", [90, 160, 230], [80, 160, 80])
save("mini_once.webp", [100, 200], [100, 100])
