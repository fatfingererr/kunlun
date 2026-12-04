#!/usr/bin/env python3
"""Resize a square PNG for the site's brand files (Pillow).

    make_icons.py <source.png> <destination.png> [--size 180]

The docs-branch setup script uses it to make `apple-touch-icon.png` (180 x 180) from the 256 px PNG of the
manager App's icons, so the site's touch icon is the application icon at the size iOS asks for.

Exit status: 0 done, 1 the source is missing or Pillow is not installed, 2 bad usage.
"""

import argparse
import sys
from pathlib import Path


def main(argv=None):
    parser = argparse.ArgumentParser(description="Resize a square PNG with Pillow.")
    parser.add_argument("source", type=Path)
    parser.add_argument("destination", type=Path)
    parser.add_argument("--size", type=int, default=180, help="edge length in pixels (default 180)")
    args = parser.parse_args(argv)
    try:
        from PIL import Image
    except ImportError:
        print("error: Pillow is not installed; install it with: python -m pip install Pillow", file=sys.stderr)
        return 1
    if not args.source.is_file():
        print(f"error: the source image {args.source} does not exist", file=sys.stderr)
        return 1
    with Image.open(args.source) as image:
        image = image.convert("RGBA")
        if image.width != image.height:
            print(f"error: {args.source} is {image.width}x{image.height}, not square", file=sys.stderr)
            return 1
        resized = image.resize((args.size, args.size), Image.LANCZOS)
        args.destination.parent.mkdir(parents=True, exist_ok=True)
        resized.save(args.destination, format="PNG", optimize=True)
    print(f"wrote {args.destination} ({args.size}x{args.size})")
    return 0


if __name__ == "__main__":
    sys.exit(main())
