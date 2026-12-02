"""Draws the kunlun-trading-app window icon (icon.png, 128x128 RGBA).

Two mountain peaks on a rounded dark-blue square, anti-aliased by 4x4 supersampling.
Uses only the Python standard library; the build never runs this script.

Usage: python -I make_icon.py <output.png>
"""
import struct
import sys
import zlib

SIZE = 128
SS = 4
RADIUS = 26.0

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


def render():
    rows = []
    n = SS * SS
    for py in range(SIZE):
        row = bytearray([0])
        for px in range(SIZE):
            r = g = b = a = 0
            for sy in range(SS):
                for sx in range(SS):
                    c = sample(px + (sx + 0.5) / SS, py + (sy + 0.5) / SS)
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


def main():
    raw = render()
    png = b"\x89PNG\r\n\x1a\n"
    png += chunk(b"IHDR", struct.pack(">IIBBBBB", SIZE, SIZE, 8, 6, 0, 0, 0))
    png += chunk(b"IDAT", zlib.compress(raw, 9))
    png += chunk(b"IEND", b"")
    with open(sys.argv[1], "wb") as out:
        out.write(png)


if __name__ == "__main__":
    main()
