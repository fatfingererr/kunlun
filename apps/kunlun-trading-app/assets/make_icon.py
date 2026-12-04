"""Draws the kunlun-trading-app icon: icon.png (128x128 RGBA, the window icon) and, when a second
path is given, icon.ico (the Windows executable icon, embedded by build.rs) with every size Windows
picks from: 16, 24, 32, 48, 64, 128 and 256 pixels.

Two mountain peaks on a rounded dark-blue square, anti-aliased by 4x4 supersampling. The shapes are
defined on a 128-unit square and drawn again at each size, so small sizes stay sharp instead of being
scaled down. The ICO holds each size as a PNG image. Uses only the Python standard library; the build
never runs this script.

Usage: python -I make_icon.py <output.png> [<output.ico>]
"""
import struct
import sys
import zlib

SIZE = 128
SS = 4
RADIUS = 26.0
ICO_SIZES = (16, 24, 32, 48, 64, 128, 256)

BACKGROUND = (31, 58, 95)
FAR_PEAK = (110, 168, 214)
NEAR_PEAK = (236, 241, 247)
SNOW_LINE = (31, 58, 95)

FAR = [(54.0, 104.0), (88.0, 44.0), (120.0, 104.0)]
NEAR = [(8.0, 104.0), (50.0, 26.0), (92.0, 104.0)]


def inside_rounded_square(x, y):
    lo, hi = RADIUS, SIZE - RADIUS
    cx = min(max(x, lo), hi)
    cy = min(max(y, lo), hi)
    return (x - cx) ** 2 + (y - cy) ** 2 <= RADIUS ** 2


def inside_triangle(x, y, tri):
    (x1, y1), (x2, y2), (x3, y3) = tri
    d1 = (x - x2) * (y1 - y2) - (x1 - x2) * (y - y2)
    d2 = (x - x3) * (y2 - y3) - (x2 - x3) * (y - y3)
    d3 = (x - x1) * (y3 - y1) - (x3 - x1) * (y - y1)
    neg = d1 < 0 or d2 < 0 or d3 < 0
    pos = d1 > 0 or d2 > 0 or d3 > 0
    return not (neg and pos)


def on_snow_line(x, y):
    # A zigzag across the near peak below its summit.
    if not inside_triangle(x, y, NEAR):
        return False
    base = 50.0
    zig = 4.0 * abs(((x - 30.0) / 8.0) % 2.0 - 1.0)
    return base + zig <= y <= base + zig + 3.0


def sample(x, y):
    if not inside_rounded_square(x, y):
        return None
    if on_snow_line(x, y):
        return SNOW_LINE
    if inside_triangle(x, y, NEAR):
        return NEAR_PEAK
    if inside_triangle(x, y, FAR):
        return FAR_PEAK
    return BACKGROUND


def render(size):
    """RGBA rows of the icon at `size` pixels, each row led by PNG filter byte 0."""
    rows = []
    n = SS * SS
    scale = SIZE / size
    for py in range(size):
        row = bytearray([0])
        for px in range(size):
            r = g = b = a = 0
            for sy in range(SS):
                for sx in range(SS):
                    c = sample((px + (sx + 0.5) / SS) * scale, (py + (sy + 0.5) / SS) * scale)
                    if c is not None:
                        r += c[0]
                        g += c[1]
                        b += c[2]
                        a += 1
            if a:
                row += bytes([r // a, g // a, b // a, a * 255 // n])
            else:
                row += bytes([0, 0, 0, 0])
        rows.append(bytes(row))
    return b"".join(rows)


def chunk(tag, data):
    body = tag + data
    return struct.pack(">I", len(data)) + body + struct.pack(">I", zlib.crc32(body) & 0xFFFFFFFF)


def png(size):
    """The icon at `size` pixels as a PNG file."""
    out = b"\x89PNG\r\n\x1a\n"
    out += chunk(b"IHDR", struct.pack(">IIBBBBB", size, size, 8, 6, 0, 0, 0))
    out += chunk(b"IDAT", zlib.compress(render(size), 9))
    out += chunk(b"IEND", b"")
    return out


def ico(sizes):
    """An ICO file holding the icon at each of `sizes` as a PNG image. The directory gives 0 for a
    width or height of 256, as the format requires."""
    images = [png(s) for s in sizes]
    header = struct.pack("<HHH", 0, 1, len(images))
    offset = len(header) + 16 * len(images)
    entries = b""
    for s, data in zip(sizes, images):
        side = 0 if s >= 256 else s
        entries += struct.pack("<BBBBHHII", side, side, 0, 0, 1, 32, len(data), offset)
        offset += len(data)
    return header + entries + b"".join(images)


def main():
    with open(sys.argv[1], "wb") as out:
        out.write(png(SIZE))
    if len(sys.argv) > 2:
        with open(sys.argv[2], "wb") as out:
            out.write(ico(ICO_SIZES))


if __name__ == "__main__":
    main()
