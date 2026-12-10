"""Makes the kunlun-chan icons from a square picture of the icon: a rounded square on a solid
dark background. The background left in the four corners becomes transparent, and the result is
written as icon.png (256x256 RGBA, the window icon) and icon.ico (the Windows executable icon,
embedded by build.rs) with the sizes Windows picks from.

The corners are found from the picture itself, so any corner shape works (a circular arc or a
squircle): the near-black pixels connected to each corner are the background, and the one-pixel
seam between them and the square gets the colour of the square near that corner with an opacity
that follows its brightness, so the edge stays smooth and shows no dark fringe.

The two outputs are small and are tracked by git; the source picture is not, and the build never
runs this script.

Usage (Pillow 11 or later):
    python -I tools/make_icon.py <source.png> assets/icon.png assets/icon.ico
"""
import sys
from collections import deque

from PIL import Image

# A pixel whose brightest channel is at most this is background.
BLACK = 12
# Width of the seam that gets a partial opacity, in source pixels.
SEAM = 2
# Distance inside the square, along each corner's diagonal, where its colour is read.
SAMPLE_INSET = 24
PNG_SIZE = 256
ICO_SIZES = [(16, 16), (24, 24), (32, 32), (48, 48), (64, 64), (128, 128), (256, 256)]


def luminance(p):
    return 0.2126 * p[0] + 0.7152 * p[1] + 0.0722 * p[2]


def background(px, w, h):
    """The background: the near-black pixels connected to the four corners."""
    outside = bytearray(w * h)
    queue = deque()
    for x, y in ((0, 0), (w - 1, 0), (0, h - 1), (w - 1, h - 1)):
        if max(px[x, y]) <= BLACK:
            outside[y * w + x] = 1
            queue.append((x, y))
    while queue:
        x, y = queue.popleft()
        for nx, ny in ((x + 1, y), (x - 1, y), (x, y + 1), (x, y - 1)):
            if 0 <= nx < w and 0 <= ny < h and not outside[ny * w + nx] and max(px[nx, ny]) <= BLACK:
                outside[ny * w + nx] = 1
                queue.append((nx, ny))
    return outside


def corner_colour(px, w, h, outside, cx, cy):
    """The colour of the square near the corner at (`cx`, `cy`): the first pixel along the
    diagonal that is not background, moved `SAMPLE_INSET` pixels further in."""
    dx = 1 if cx == 0 else -1
    dy = 1 if cy == 0 else -1
    i = 0
    while i < min(w, h) // 2 and outside[(cy + dy * i) * w + (cx + dx * i)]:
        i += 1
    i += SAMPLE_INSET
    return px[cx + dx * i, cy + dy * i]


def cut(source):
    """The picture with its background transparent."""
    im = source.convert("RGB")
    w, h = im.size
    px = im.load()
    outside = background(px, w, h)
    colours = {
        (cx, cy): corner_colour(px, w, h, outside, cx, cy)
        for cx, cy in ((0, 0), (w - 1, 0), (0, h - 1), (w - 1, h - 1))
    }

    def nearest_colour(x, y):
        cx = 0 if x < w / 2 else w - 1
        cy = 0 if y < h / 2 else h - 1
        return colours[(cx, cy)]

    out = im.convert("RGBA")
    op = out.load()
    # Distance in pixels from the background, up to SEAM, for the pixels of the square.
    near = {}
    frontier = [(x, y) for y in range(h) for x in range(w) if outside[y * w + x]]
    seen = set()
    for step in range(1, SEAM + 1):
        nxt = []
        for x, y in frontier:
            for nx in (x - 1, x, x + 1):
                for ny in (y - 1, y, y + 1):
                    if 0 <= nx < w and 0 <= ny < h and not outside[ny * w + nx] and (nx, ny) not in seen:
                        seen.add((nx, ny))
                        near[(nx, ny)] = step
                        nxt.append((nx, ny))
        frontier = nxt
    for y in range(h):
        for x in range(w):
            if outside[y * w + x]:
                r, g, b = nearest_colour(x, y)
                op[x, y] = (r, g, b, 0)
    for (x, y) in near:
        ref = nearest_colour(x, y)
        alpha = min(1.0, luminance(px[x, y]) / max(1.0, luminance(ref)))
        if alpha < 0.98:
            op[x, y] = (ref[0], ref[1], ref[2], round(alpha * 255))
    return out


def main():
    if len(sys.argv) != 4:
        sys.exit(__doc__)
    icon = cut(Image.open(sys.argv[1]))
    icon.resize((PNG_SIZE, PNG_SIZE), Image.Resampling.LANCZOS).save(sys.argv[2], "PNG", optimize=True)
    icon.resize((256, 256), Image.Resampling.LANCZOS).save(sys.argv[3], "ICO", sizes=ICO_SIZES)


if __name__ == "__main__":
    main()
