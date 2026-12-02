/**
 * Fund names: how a fund is shown and the rule a new name follows.
 *
 * A fund is shown as `name (code)`, or by its code alone while the name is empty or the same as
 * the code. A name may use any script (Simplified or Traditional Chinese, English, …) and is at
 * most {@link MAX_FUND_NAME_WIDTH} display columns wide: Chinese, Japanese and Korean characters
 * and full-width forms take two columns, every other character one. kunlun-system applies the
 * same rule (`check_fund_name` in kunlun-common) and answers E4005 otherwise.
 */

/** Widest fund name: 24 columns, which hold 12 Chinese characters or 24 Latin letters. */
export const MAX_FUND_NAME_WIDTH = 24

/** Code point ranges of two-column characters (the same ranges as kunlun-common). */
const WIDE: [number, number][] = [
  [0x1100, 0x115f],
  [0x2e80, 0x303e],
  [0x3041, 0x33ff],
  [0x3400, 0x4dbf],
  [0x4e00, 0x9fff],
  [0xa000, 0xa4cf],
  [0xac00, 0xd7a3],
  [0xf900, 0xfaff],
  [0xfe30, 0xfe4f],
  [0xff00, 0xff60],
  [0xffe0, 0xffe6],
  [0x20000, 0x3fffd],
]

function isWide(cp: number): boolean {
  return WIDE.some(([lo, hi]) => cp >= lo && cp <= hi)
}

/** Display width of text in columns. */
export function displayWidth(s: string): number {
  let w = 0
  for (const ch of s) w += isWide(ch.codePointAt(0) ?? 0) ? 2 : 1
  return w
}

/** Why a name (already trimmed) cannot be used, or `null` when it can. */
export function fundNameProblem(name: string): 'empty' | 'tooWide' | null {
  if (name.trim() === '') return 'empty'
  if (displayWidth(name) > MAX_FUND_NAME_WIDTH) return 'tooWide'
  return null
}

/** Whether `name` as typed (spaces at either end are dropped when sent) can be a fund name. */
export function fundNameOk(name: string): boolean {
  return fundNameProblem(name.trim()) === null
}

/**
 * The name a heading puts before the word "fund" (`{name}基金({code})`): the fund's name without
 * a trailing 基金 of its own, so `新手村基金` does not become `新手村基金基金`; `null` while the
 * fund has no name of its own (empty or equal to the code).
 */
export function fundHeadingName(
  code: string,
  name?: string | null
): string | null {
  const n = name?.trim()
  if (!n || n === code) return null
  const stem = n.endsWith('基金') ? n.slice(0, -2).trimEnd() : n
  return stem === '' ? n : stem
}

/** `name (code)`, or the code alone while the name is empty or equal to the code. */
export function fundLabel(code: string, name?: string | null): string {
  const n = name?.trim()
  return n && n !== code ? `${n} (${code})` : code
}
