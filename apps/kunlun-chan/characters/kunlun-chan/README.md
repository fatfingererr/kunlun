# kunlun-chan character folder

The window reads the character from `<exe>/characters/kunlun-chan/` (a development build falls back to
this folder).

| File | In git | What it is |
|---|---|---|
| `portrait.png` | no | The still picture of the left column. Without it the window draws a placeholder portrait. |
| `clips/` | no | One animated WebP per emotion, at 1x and 2x. |
| `gaze/` | no | Optional: `gaze_1@1x.png` to `gaze_5@1x.png` and the same at `@2x`, RGBA PNG stills of 330x480 (1x) and 660x960 (2x). Each is the first frame of `idle_calm` with only the eyes moved, looking toward the right of the screen: `gaze_1` at the top of the chart, `gaze_5` at its bottom. While the pointer is over the chart and her face is the calm loop, the still of the pointer's fifth of the chart's height stands in for the animation. Without all five at the clips' scale her eyes do not follow the pointer. |
| `point/` | no | Optional: `point_01@1x.png` to `point_10@1x.png` and the same at `@2x`, RGBA PNG stills of 330x480 (1x) and 660x960 (2x). Each is the first frame of `idle_calm` with her left arm (at the right of the screen) pointing toward the right of the screen and the eyes looking the same way: `point_01` at the top of the chart, `point_10` at its bottom, the fingertips evenly from eye level down to the waist. After a right click on the chart (which sets a price in the order form) and while her face is the calm loop, the still of the click's tenth of the chart's height stands in for the animation for about five seconds; it goes before `gaze/`. Without all ten at the clips' scale she does not point. |
| `LICENSE` | yes | The licence of the artwork. |

Animations, gaze and pointing stills and the portrait are kept out of git. For development, generate random
placeholder art:

```text
python -I apps/kunlun-chan/tools/make_placeholder_clips.py apps/kunlun-chan/characters/kunlun-chan
```

This needs Pillow 11 or later with WebP animation support. The generated art is not the real
character.

## Persona

The `persona/` folder holds the text her AI reads. `IDENTITY.md`, `SOUL.md`, `AGENTS.md` and `BOOT.md` are joined into the working rules of the chat; `EXPLAIN.md` holds the style rules of her explanations and is read when a script is asked for.

A player changes them for one account without touching these files: a file of the same name in the account's working folder, `accounts/<account>/kunlun-chan/persona/`, replaces the sections of the shipped file that have the same `## ` heading. A section the shipped file does not have is left out, `## 红线` and `## 决策区块规格` are never replaced, and a missing file or a section with no words leaves the shipped text.

| File | What it holds |
|---|---|
| `EXPLAIN.md` | One line a section: `## 看图` (what to pick and how to reason, rule 1 of the prompt), `## 说话` (rule 3: the length and the tone of a sentence), `## 行话` (rule 4: words the player does not know yet), `## 画图` (rule 5: when to draw) and `## 换商品` (rule 6: changing symbols). A reply that names no symbol keeps its own first rule. The number of sentences, the rule to say only what the reply and the prices say, the keys of prices, the format of a script and the example are fixed in the program. A rule is cut at 400 characters. |
