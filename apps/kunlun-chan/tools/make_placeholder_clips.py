"""Random placeholder art for kunlun-chan: one animated WebP per emotion, the five stills of the
eyes that follow the pointer over the chart, the ten stills of the hand that points at a price set
on the chart, and the portrait.

This is not the real character. A procedural chibi face (silver hair, jade accents) with one
animation per emotion, drawn at 4x of 330x480 and downsampled so that edges and blush carry soft
alpha. A gaze still is the first frame of idle_calm with only the irises moved: toward the right of
the screen (where the chart is), from up (gaze_1, the top of the chart) to down (gaze_5, its
bottom). A pointing still is the same first frame with her left arm (at the right of the screen)
drawn as a sleeve line, a hand and a finger toward the right edge, and the irises looking the same
way: point_01 points at the top of the chart and point_10 at its bottom, the fingertips evenly from
eye level down to the waist. The files are written under the character folder and are not tracked by
git.

Usage (Pillow 11 or later with WebP animation support):
    python -I tools/make_placeholder_clips.py <character_dir> [seed]

Output:
    <character_dir>/clips/<emotion>@1x.webp and @2x.webp
    <character_dir>/gaze/gaze_<1..5>@1x.png and @2x.png
    <character_dir>/point/point_<01..10>@1x.png and @2x.png
    <character_dir>/portrait.png            the first frame of idle_calm
"""
import math
import os
import random
import sys

from PIL import Image, ImageChops, ImageDraw

W, H = 330, 480
SS = 4  # supersampling factor relative to 1x
FPS = 12
SKIN = (255, 228, 214, 255)
HAIR = (226, 232, 245, 255)
HAIR_SHADE = (190, 198, 226, 255)
JADE = (46, 160, 132, 255)
JADE_DARK = (22, 104, 86, 255)
IRIS = (52, 170, 140, 255)
LINE = (70, 52, 70, 255)
BLUSH = (255, 120, 150, 110)  # semi-transparent on purpose

# Where the irises of a gaze still look, as (right, down) at 1x, by band: 1 is the top of the chart.
GAZE_LOOK = {1: (6, -8), 2: (6, -4), 3: (6, 0), 4: (6, 4), 5: (6, 8)}

# A pointing still, by band (1 is the top of the chart, 10 its bottom): the fingertip at 1x, from eye
# level down to the waist near the right edge, and where the irises look, as for a gaze still. The
# arm starts at her left shoulder, at the right of the screen.
POINT_BANDS = 10
POINT_TIP_X = 314
POINT_TIP_Y = (218, 410)  # the first and the last band
POINT_SHOULDER = (220, 342)
POINT_TIP = {k: (POINT_TIP_X, POINT_TIP_Y[0] + (POINT_TIP_Y[1] - POINT_TIP_Y[0]) * (k - 1) / (POINT_BANDS - 1))
             for k in range(1, POINT_BANDS + 1)}
POINT_LOOK = {k: (6, -8 + 16 * (k - 1) / (POINT_BANDS - 1)) for k in range(1, POINT_BANDS + 1)}

CLIPS = {
    # name: (frames, once)
    "idle_calm": (30, False),
    "idle_tense": (30, False),
    "thinking": (30, False),
    "talking": (24, False),
    "happy": (18, True),
    "excited": (18, True),
    "sad": (24, True),
    "frustrated": (30, False),
    "surprised": (15, True),
}


def s(v):
    return int(round(v * SS))


def ell(d, cx, cy, rx, ry, fill, outline=None, width=0):
    d.ellipse([s(cx - rx), s(cy - ry), s(cx + rx), s(cy + ry)], fill=fill, outline=outline, width=s(width) if width else 0)


def poly(d, pts, fill):
    d.polygon([(s(x), s(y)) for x, y in pts], fill=fill)


def line(d, pts, fill, width):
    d.line([(s(x), s(y)) for x, y in pts], fill=fill, width=s(width), joint="curve")


def arc_pts(cx, cy, rx, ry, a0, a1, n=24):
    return [(cx + rx * math.cos(math.radians(a0 + (a1 - a0) * i / n)),
             cy + ry * math.sin(math.radians(a0 + (a1 - a0) * i / n))) for i in range(n + 1)]


def draw_iris(img, d, ex, eye_y, ry, look_x, look_y, clip):
    """The iris, the pupil and the highlight, moved by (look_x, look_y). With clip they are cut to
    the white of the eye inside its outline, so a look far up or down is hidden by the lids."""
    target = d
    layer = None
    if clip:
        layer = Image.new("RGBA", img.size, (0, 0, 0, 0))
        target = ImageDraw.Draw(layer, "RGBA")
    ell(target, ex + look_x, eye_y + 3 + look_y, 12, ry - 6, IRIS)
    ell(target, ex + look_x, eye_y + 5 + look_y, 6, 8, JADE_DARK)
    ell(target, ex + look_x - 4, eye_y - 4 + look_y, 4, 4, (255, 255, 255, 255))
    if layer is not None:
        mask = Image.new("L", img.size, 0)
        ImageDraw.Draw(mask).ellipse([s(ex - 14), s(eye_y - ry + 3), s(ex + 14), s(eye_y + ry - 3)], fill=255)
        layer.putalpha(ImageChops.multiply(layer.getchannel("A"), mask))
        img.alpha_composite(layer)


def draw_arm(d, band):
    """Her left arm pointing at band (1 to 10): a sleeve from the shoulder, a hand and a finger
    whose tip is at POINT_TIP[band]."""
    tx, ty = POINT_TIP[band]
    sx, sy = POINT_SHOULDER
    length = math.hypot(tx - sx, ty - sy)
    ux, uy = (tx - sx) / length, (ty - sy) / length
    hand = (tx - 20 * ux, ty - 20 * uy)
    wrist = (tx - 30 * ux, ty - 30 * uy)
    line(d, [(sx, sy), wrist], JADE_DARK, 16)
    line(d, [(sx, sy), wrist], JADE, 12)
    line(d, [hand, (tx, ty)], LINE, 6)
    line(d, [hand, (tx - 1.5 * ux, ty - 1.5 * uy)], SKIN, 3.5)
    ell(d, hand[0], hand[1], 9, 9, SKIN, LINE, 2)


def draw_frame(name, i, n, rng_state, gaze=None, point=None):
    """Frame i of n of the clip name; with gaze (a band, 1 to 5) the irises look at that band, with
    point (a band, 1 to 10) the left arm points at that band and the irises look the same way."""
    rng = random.Random(rng_state)
    t = i / n  # 0..1 over the clip
    img = Image.new("RGBA", (W * SS, H * SS), (0, 0, 0, 0))
    d = ImageDraw.Draw(img, "RGBA")

    bob = math.sin(t * 2 * math.pi) * 3.0
    shake = 0.0
    if name == "excited":
        bob = -abs(math.sin(t * 3 * math.pi)) * 14.0
    if name == "surprised":
        shake = math.sin(t * 10 * math.pi) * 4.0 * (1 - t)
        bob = -6.0 * (1 - t)
    if name == "frustrated":
        shake = math.sin(t * 16 * math.pi) * 1.5
    if name == "sad":
        bob = 4.0 + math.sin(t * 2 * math.pi) * 1.5
    ox, oy = shake, bob
    hx, hy = 165 + ox, 200 + oy  # head centre

    # soft ground shadow (semi-transparent, does not move with the bob)
    ell(d, 165, 466, 95, 10, (40, 20, 60, 60))
    # back hair
    poly(d, [(hx - 104, hy - 30), (hx - 118, hy + 210), (hx - 60, hy + 235), (hx, hy + 120),
             (hx + 60, hy + 235), (hx + 118, hy + 210), (hx + 104, hy - 30)], HAIR_SHADE)
    ell(d, hx, hy - 10, 108, 110, HAIR)
    # body (dress) and collar
    poly(d, [(hx - 62, 330 + oy), (hx + 62, 330 + oy), (hx + 100, 462), (hx - 100, 462)], JADE)
    poly(d, [(hx - 62, 330 + oy), (hx, 368 + oy), (hx + 62, 330 + oy), (hx + 40, 322 + oy), (hx - 40, 322 + oy)], (250, 250, 252, 255))
    ell(d, hx, 356 + oy, 9, 9, (230, 70, 90, 255))  # ribbon knot
    poly(d, [(hx - 22, 345 + oy), (hx - 2, 356 + oy), (hx - 22, 368 + oy)], (230, 70, 90, 255))
    poly(d, [(hx + 22, 345 + oy), (hx + 2, 356 + oy), (hx + 22, 368 + oy)], (230, 70, 90, 255))
    # neck and face
    poly(d, [(hx - 20, hy + 80), (hx + 20, hy + 80), (hx + 18, 330 + oy), (hx - 18, 330 + oy)], SKIN)
    ell(d, hx, hy + 12, 92, 96, SKIN)
    # bangs
    for k in range(7):
        bx = hx - 96 + k * 32
        poly(d, [(bx - 4, hy - 82), (bx + 34, hy - 82), (bx + 16 + (k - 3) * 2, hy - 18 + (k % 2) * 10)], HAIR)
    ell(d, hx, hy - 78, 98, 34, HAIR)
    # jade hairpin with a little cloud swirl
    ell(d, hx + 78, hy - 58, 14, 14, JADE, JADE_DARK, 2)
    ell(d, hx + 78, hy - 58, 5, 5, (220, 255, 240, 255))

    # eyes
    blink = (name in ("idle_calm", "idle_tense", "talking", "thinking", "frustrated")
             and (i % 24) in (11, 12))
    eye_y = hy + 18
    for side in (-1, 1):
        ex = hx + side * 36
        if name in ("happy", "excited"):
            line(d, arc_pts(ex, eye_y + 6, 16, 12, 200, 340), LINE, 4)
        elif blink or name == "sad" and (i % 12) < 2:
            line(d, [(ex - 16, eye_y + 2), (ex + 16, eye_y + 2)], LINE, 4)
        else:
            ry = 24 if name == "surprised" else 21
            ell(d, ex, eye_y, 17, ry, (255, 255, 255, 255), LINE, 3)
            look_x, look_y = 0.0, 0.0
            if name == "thinking":
                look_x = 6.0 * math.sin(t * 2 * math.pi)
            if gaze is not None:
                look_x, look_y = GAZE_LOOK[gaze]
            if point is not None:
                look_x, look_y = POINT_LOOK[point]
            draw_iris(img, d, ex, eye_y, ry, look_x, look_y, clip=gaze is not None or point is not None)
        # brows
        tilt = {"idle_tense": 6, "sad": 8, "frustrated": -9, "surprised": 0, "thinking": 4 * side}.get(name, 0)
        by = eye_y - 34 - (8 if name == "surprised" else 0)
        line(d, [(ex - 14, by + side * tilt * 0.5), (ex + 14, by - side * tilt * 0.5)], LINE, 3)

    # blush (semi-transparent)
    if name not in ("sad",):
        a = 110 if name in ("happy", "excited", "talking") else 70
        for side in (-1, 1):
            ell(d, hx + side * 56, hy + 48, 15, 8, (BLUSH[0], BLUSH[1], BLUSH[2], a))

    # mouth
    my = hy + 62
    if name == "idle_calm":
        line(d, arc_pts(hx, my - 6, 10, 6, 20, 160), LINE, 3)
    elif name == "idle_tense":
        pts = [(hx - 14 + k * 4, my + (2 if k % 2 else -2)) for k in range(8)]
        line(d, pts, LINE, 3)
    elif name == "thinking":
        ell(d, hx + 8, my, 5, 4, (200, 90, 100, 255))
    elif name == "talking":
        open_ = abs(math.sin(i * math.pi / 3))
        ell(d, hx, my, 11, 3 + 9 * open_, (200, 80, 95, 255), LINE, 2)
    elif name in ("happy", "excited"):
        poly(d, arc_pts(hx, my - 4, 18, 16, 0, 180), (200, 80, 95, 255))
        line(d, [(hx - 18, my - 4), (hx + 18, my - 4)], LINE, 3)
    elif name == "sad":
        line(d, arc_pts(hx, my + 8, 11, 7, 200, 340), LINE, 3)
    elif name == "frustrated":
        d.rectangle([s(hx - 16), s(my - 6), s(hx + 16), s(my + 6)], fill=(255, 255, 255, 255), outline=LINE, width=s(2))
        line(d, [(hx - 16, my), (hx + 16, my)], LINE, 2)
    elif name == "surprised":
        ell(d, hx, my + 2, 10, 13, (170, 60, 80, 255), LINE, 2)

    # effects
    if name == "idle_tense":  # sliding sweat drop
        sy = hy - 40 + 40 * t
        ell(d, hx - 92, sy, 7, 11, (140, 200, 255, 200))
    if name == "thinking":  # three dots bubble
        ell(d, hx + 110, hy - 110, 46, 30, (255, 255, 255, 230), LINE, 2)
        for k in range(3):
            on = (i // 4) % 4 > k
            ell(d, hx + 92 + k * 18, hy - 110, 5, 5, LINE if on else (200, 200, 210, 255))
    if name == "excited":  # sparkles at random spots
        for _ in range(7):
            sx, sy = rng.uniform(20, 310), rng.uniform(20, 300)
            r = 6 + 6 * abs(math.sin((t + rng.random()) * 4 * math.pi))
            poly(d, [(sx, sy - r), (sx + r / 3, sy), (sx, sy + r), (sx - r / 3, sy)], (255, 210, 60, 230))
            poly(d, [(sx - r, sy), (sx, sy + r / 3), (sx + r, sy), (sx, sy - r / 3)], (255, 210, 60, 230))
    if name == "sad":  # tears falling
        for side in (-1, 1):
            ty = eye_y + 20 + (i % 12) * 6
            ell(d, hx + side * 40, ty, 5, 8, (120, 190, 255, 210))
    if name == "frustrated":  # pulsing anger mark
        r = 14 + 4 * math.sin(t * 6 * math.pi)
        cx, cy = hx + 82, hy - 88
        for ang in (45, 135, 225, 315):
            a = math.radians(ang)
            line(d, [(cx + math.cos(a) * r * 0.3, cy + math.sin(a) * r * 0.3), (cx + math.cos(a) * r, cy + math.sin(a) * r)], (230, 40, 60, 255), 5)
    if name == "surprised":  # exclamation mark
        poly(d, [(hx + 104, hy - 150), (hx + 120, hy - 150), (hx + 115, hy - 100), (hx + 109, hy - 100)], (230, 60, 60, 255))
        ell(d, hx + 112, hy - 88, 7, 7, (230, 60, 60, 255))
    if name == "happy":  # small rising notes
        ny = hy - 60 - 60 * t
        ell(d, hx - 120, ny, 8, 6, (255, 150, 180, int(230 * (1 - t))))
        line(d, [(hx - 113, ny), (hx - 113, ny - 24)], (255, 150, 180, int(230 * (1 - t))), 3)

    if point is not None:
        draw_arm(d, point)
    return img


def main():
    character_dir = sys.argv[1]
    seed = int(sys.argv[2]) if len(sys.argv) > 2 else 7
    out = os.path.join(character_dir, "clips")
    os.makedirs(out, exist_ok=True)
    gaze_out = os.path.join(character_dir, "gaze")
    os.makedirs(gaze_out, exist_ok=True)
    point_out = os.path.join(character_dir, "point")
    os.makedirs(point_out, exist_ok=True)
    master = random.Random(seed)
    for name, (n, once) in CLIPS.items():
        state = master.random()
        big = [draw_frame(name, i, n, state) for i in range(n)]
        if name == "idle_calm":
            big[0].resize((W, H), Image.Resampling.LANCZOS).save(os.path.join(character_dir, "portrait.png"), "PNG")
            for band in GAZE_LOOK:
                still = draw_frame(name, 0, n, state, gaze=band)
                for scale, tag in ((2, "2x"), (1, "1x")):
                    path = os.path.join(gaze_out, f"gaze_{band}@{tag}.png")
                    still.resize((W * scale, H * scale), Image.Resampling.LANCZOS).save(path, "PNG")
                print(f"gaze_{band}: 1x and 2x")
            for band in POINT_TIP:
                still = draw_frame(name, 0, n, state, point=band)
                for scale, tag in ((2, "2x"), (1, "1x")):
                    path = os.path.join(point_out, f"point_{band:02d}@{tag}.png")
                    still.resize((W * scale, H * scale), Image.Resampling.LANCZOS).save(path, "PNG")
                print(f"point_{band:02d}: 1x and 2x")
        for scale, tag in ((2, "2x"), (1, "1x")):
            frames = [f.resize((W * scale, H * scale), Image.Resampling.LANCZOS) for f in big]
            path = os.path.join(out, f"{name}@{tag}.webp")
            frames[0].save(path, "WEBP", save_all=True, append_images=frames[1:],
                           duration=round(1000 / FPS), loop=0 if not once else 1,
                           quality=85, alpha_quality=100, method=4)
            print(f"{name}@{tag}: {n} frames, {os.path.getsize(path) // 1024} KB")


if __name__ == "__main__":
    main()
