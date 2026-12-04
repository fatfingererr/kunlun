# Embedded fonts

`kunlun-trading-app` embeds these two files with `include_bytes!` and never reads fonts
from the file system. Both are subsets of SIL Open Font License 1.1 fonts; the license
texts are in [`OFL.txt`](OFL.txt), which ships next to the executable in the App package.

| File | Size | Source font | Outlines | Contents |
|---|---|---|---|---|
| `NotoSansSC-Regular-GB2312.otf` | 1,556,472 bytes | Noto Sans SC Regular 2.004 (static) | CFF | 7,854 glyphs, 7,863 code points |
| `NotoSansMono-Regular-ASCII.ttf` | 9,532 bytes | Noto Sans Mono Regular 2.014 (static, unhinted) | TrueType | 97 glyphs, printable ASCII and U+25FB `◻` |

The interface registers Noto Sans SC first in the Proportional family and Noto Sans Mono
first in the Monospace family; each family falls back to the other font. egui draws `◻`
(U+25FB) for a character no font has; Noto Sans SC lacks that glyph, so the Mono subset
carries it and both families can show it.

egui 0.33 renders through `ab_glyph`/`ttf-parser`, which handles both CFF and TrueType
outlines, so the static CFF instance of Noto Sans SC is used as published; a static
instance also avoids the default-axis weight a variable font would get. The test
`fonts::tests::cjk_glyphs_are_rasterised` checks that CJK glyphs actually reach the
font atlas.

## Sources

| Font | URL | SHA-256 of the downloaded file |
|---|---|---|
| Noto Sans SC | <https://github.com/notofonts/noto-cjk/raw/Sans2.004/Sans/SubsetOTF/SC/NotoSansSC-Regular.otf> | `faa6c9df652116dde789d351359f3d7e5d2285a2b2a1f04a2d7244df706d5ea9` |
| Noto Sans SC license | <https://raw.githubusercontent.com/notofonts/noto-cjk/Sans2.004/LICENSE> | `6a73f9541c2de74158c0e7cf6b0a58ef774f5a780bf191f2d7ec9cc53efe2bf2` |
| Noto Sans Mono | <https://github.com/notofonts/latin-greek-cyrillic/releases/download/NotoSansMono-v2.014/NotoSansMono-v2.014.zip>, member `NotoSansMono/unhinted/ttf/NotoSansMono-Regular.ttf` | zip `090cf6c5e03f337a755630ca888b1fef463e64ae7b33ee134e9309c05f978732`, ttf `87f8ce0522a6c99b743ee5fc75b4073cfdd575639119672828b7b9944b65b4f4` |
| Noto Sans Mono license | `OFL.txt` in the same zip | `cee9892f9f0cc8fe882c9e9537ee6a89621d86ee7ceaf70b02e2b2b1c25c061a` |

## Character set of the Noto Sans SC subset

- ASCII U+0020–U+007E
- Latin-1 punctuation and symbols U+00A0–U+00FF
- General Punctuation U+2000–U+206F
- Arrows U+2190–U+21FF and Geometric Shapes U+25A0–U+25FF (egui draws `◻` for missing glyphs)
- CJK Symbols and Punctuation U+3000–U+303F
- Halfwidth and Fullwidth Forms U+FF00–U+FFEF
- All of GB2312: the 6,763 hanzi (rows 0xB0–0xF7) and the 682 symbols (rows 0xA1–0xA9)

Code points the source font does not contain are skipped by `pyftsubset`. Interface
texts are English or Simplified Chinese only, so GB2312 covers every hanzi they use; the
test `fonts::tests::every_interface_character_is_in_the_embedded_fonts` fails when a new
text needs a character outside the subset.

## Reproducing the files

Tools: Python 3.12 with fontTools 4.59.1 (`pip install fonttools==4.59.1`). The build does
not need Python.

1. Write the code point list (one `U+XXXX` per line):

   ```python
   ranges = [(0x0020, 0x007E), (0x00A0, 0x00FF), (0x2000, 0x206F), (0x2190, 0x21FF),
             (0x25A0, 0x25FF), (0x3000, 0x303F), (0xFF00, 0xFFEF)]
   cps = {cp for lo, hi in ranges for cp in range(lo, hi + 1)}
   for row in range(0xA1, 0xF8):
       for col in range(0xA1, 0xFF):
           try:
               cps.add(ord(bytes([row, col]).decode("gb2312")))
           except UnicodeDecodeError:
               pass
   with open("sc-unicodes.txt", "w", encoding="ascii", newline="\n") as out:
       out.writelines("U+%04X\n" % cp for cp in sorted(cps))
   ```

   This yields 8,099 code points (6,763 hanzi and 682 symbols from GB2312).

2. Subset:

   ```sh
   pyftsubset NotoSansSC-Regular.otf --unicodes-file=sc-unicodes.txt \
     --layout-features="" --no-hinting --notdef-outline \
     --name-IDs="*" --name-languages="*" --drop-tables+=vhea,vmtx,VORG \
     --output-file=NotoSansSC-Regular-GB2312.otf

   pyftsubset NotoSansMono-Regular.ttf --unicodes="U+0020-007E,U+25FB" \
     --layout-features="" --no-hinting --notdef-outline \
     --name-IDs="*" --name-languages="*" \
     --output-file=NotoSansMono-Regular-ASCII.ttf
   ```

   Layout features, hints and vertical metrics are dropped because egui does not use
   them; all name records (copyright, license) are kept. The output is deterministic:

   | File | SHA-256 |
   |---|---|
   | `NotoSansSC-Regular-GB2312.otf` | `b255000b34752a17958a3f01c80d698691d540e26ca8adcbb00e9e4d6309fe5f` |
   | `NotoSansMono-Regular-ASCII.ttf` | `aadc366cc6f791770eb5de32c0bbc79af62a6a63935eb1052143ee124954e12b` |

3. `OFL.txt` holds a short header naming both subsets, followed by the noto-cjk `LICENSE`
   and the Noto Sans Mono `OFL.txt` verbatim (line endings normalised to LF).

## Window and executable icons

`../icon.png` (128x128 RGBA, the window icon) and `../icon.ico` (16 to 256 pixels, the icon of the
Windows executables `kunlun-trading-app.exe` and `kunlun-cli.exe`, embedded by their `build.rs`) are
original artwork drawn by `../make_icon.py` with the Python standard library only:
`python -I make_icon.py icon.png icon.ico`.
