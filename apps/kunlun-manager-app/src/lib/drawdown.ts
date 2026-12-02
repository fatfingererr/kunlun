/**
 * The max drawdown (`最大回撤`) and recovery factor (`恢复因子`) cells of a PnL row, from the
 * drawdown window kunlun-position reports on the row.
 *
 * The series of a node (a position, an account, a fund) is its P&L to date
 * `S = cum_realized + unrealized`. Its window starts on `dd_since_day` at `S = dd_base`; `dd_peak`
 * is the highest `S` since and `mdd` the largest fall from it, the row's own mark included. A
 * position's window is its round, from the trade that opens it from flat to the trade that brings
 * it back to zero; an account's and a fund's window starts at its first close and never ends.
 *
 * | Figure | Value |
 * |---|---|
 * | max drawdown | `mdd ÷ mdd_capital` in basis points, rounded half away from zero, shown as a percentage with two decimals (`0.65%`); `—` without a capital above zero |
 * | recovery factor | the window's P&L `S − dd_base` ÷ `mdd` in hundredths, rounded half away from zero, shown with two decimals (`-0.16`); `0.00` when `mdd` is zero and when the max drawdown shows `0.00%` |
 *
 * | Row | Max drawdown | Recovery factor |
 * |---|---|---|
 * | with a window | as above | as above |
 * | a flat position whose round ended on the trading day | `0.00%` (`—` without a capital) | `0.00` |
 * | without a window otherwise: a held position before its first close, a position service without drawdowns | `—` | `—` |
 *
 * The capital is the account's net cash allocations in the row's currency (a position takes its
 * account's), their sum for a fund. Zero never shows as `-0.00`. The rules and the rounding are
 * those of kunlun-common's `position::drawdown`, which the trading App and kunlun-cli use, so every
 * client shows the same figures for the same row. Amounts are scaled integers (`AMOUNT_SCALE`
 * places); every computation is on `bigint`.
 */
import { AMOUNT_SCALE, parseScaled, roundHalfAway } from './risk'
import type { PnlRow } from './types'

/** The row fields the two cells read. */
export type DrawdownFields = Pick<
  PnlRow,
  | 'cum_realized'
  | 'unrealized'
  | 'dd_since_day'
  | 'dd_base'
  | 'dd_peak'
  | 'mdd'
  | 'mdd_capital'
  | 'ended_mdd'
>

/** The two drawdown figures of a row. */
export type DrawdownShown = {
  /** Max drawdown over the capital in basis points; `null` without a capital above zero. */
  mddBp: bigint | null
  /** Recovery factor in hundredths ({@link shownRecoveryCenti}). */
  recoveryCenti: bigint
}

/** What the two cells of a row show. */
export type DrawdownCells = {
  /** Max drawdown (`0.65%`), or `—`. */
  mdd: string
  /** Recovery factor (`-0.16`), or `—`. */
  recovery: string
  /** Sign of the recovery factor shown (-1, 0, 1), for its colour. */
  recoverySign: number
}

/** The text of a cell without a figure. */
export const NO_FIGURE = '—'

/** `num × scale ÷ den` rounded half away from zero; `null` when `den` is not above zero. */
function ratio(num: bigint, scale: bigint, den: bigint): bigint | null {
  return den > 0n ? roundHalfAway(num * scale, den) : null
}

/**
 * `mdd ÷ capital` in basis points, rounded half away from zero; `null` for a capital not above
 * zero. Both amounts are at the same scale.
 */
export function mddBp(mdd: bigint, capital: bigint): bigint | null {
  return ratio(mdd, 10_000n, capital)
}

/**
 * `pnl ÷ mdd` in hundredths, rounded half away from zero; 0 when `mdd` is not above zero. Both
 * amounts are at the same scale.
 */
export function recoveryCenti(pnl: bigint, mdd: bigint): bigint {
  return ratio(pnl, 100n, mdd) ?? 0n
}

/**
 * The recovery factor a row shows, in hundredths: 0 when the max drawdown shows as 0 basis points
 * (`bp` of 0), otherwise {@link recoveryCenti}. Without a percentage (`bp` of `null`: no capital
 * above zero) only an `mdd` of zero shows 0.
 */
export function shownRecoveryCenti(
  pnl: bigint,
  mdd: bigint,
  bp: bigint | null
): bigint {
  return bp === 0n ? 0n : recoveryCenti(pnl, mdd)
}

/** The figures of a window P&L `pnl` and a max drawdown `mdd`, the percentage over `capital`. */
export function drawdownShown(
  pnl: bigint,
  mdd: bigint,
  capital: bigint | null
): DrawdownShown {
  const bp = capital === null ? null : mddBp(mdd, capital)
  return { mddBp: bp, recoveryCenti: shownRecoveryCenti(pnl, mdd, bp) }
}

/** Hundredths with two decimals: `-16` → `-0.16`, `166667` → `1666.67`, `0` → `0.00`. */
export function centiText(centi: bigint): string {
  const neg = centi < 0n
  const abs = neg ? -centi : centi
  const frac = (abs % 100n).toString().padStart(2, '0')
  return `${neg ? '-' : ''}${abs / 100n}.${frac}`
}

/** Basis points as a percentage with two decimals: `65` → `0.65%`, `-5042` → `-50.42%`. */
export function bpPctText(bp: bigint): string {
  return `${centiText(bp)}%`
}

const amount = (v: string | null | undefined): bigint | null =>
  parseScaled(v, AMOUNT_SCALE)

/**
 * The figures of a row; `null` when it has no drawdown state to show. A row with a window shows
 * its window; a flat position whose round ended on the trading day (no window, `ended_mdd` set)
 * shows a drawdown of zero.
 */
export function rowDrawdown(row: DrawdownFields): DrawdownShown | null {
  const capital = amount(row.mdd_capital)
  const base = amount(row.dd_base)
  const peak = amount(row.dd_peak)
  const mdd = amount(row.mdd)
  if (
    row.dd_since_day != null &&
    base !== null &&
    peak !== null &&
    mdd !== null
  ) {
    const realized = amount(row.cum_realized)
    const unrealized = amount(row.unrealized)
    if (realized === null || unrealized === null) return null
    return drawdownShown(realized + unrealized - base, mdd, capital)
  }
  if (amount(row.ended_mdd) !== null) return drawdownShown(0n, 0n, capital)
  return null
}

/** The texts of the two cells of a row. */
export function drawdownCells(row: DrawdownFields): DrawdownCells {
  const shown = rowDrawdown(row)
  if (!shown) {
    return { mdd: NO_FIGURE, recovery: NO_FIGURE, recoverySign: 0 }
  }
  const c = shown.recoveryCenti
  return {
    mdd: shown.mddBp === null ? NO_FIGURE : bpPctText(shown.mddBp),
    recovery: centiText(c),
    recoverySign: c > 0n ? 1 : c < 0n ? -1 : 0,
  }
}
