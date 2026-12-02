/**
 * Today's PnL of a whole fund, or of one account, in one market and currency, as the trading
 * App's positions tab shows an account's (`apps/kunlun-trading-app/src/model/day_pnl.rs`,
 * `model/positions.rs`, `ui/positions.rs`): the sixteen summary cells (of the fund's accounts
 * added up, or of the account), for a fund its bank transfer PnL of the day and in total beside
 * them, and the symbol table, one line per instrument (market, code, trade class) with the
 * accounts that hold it under it ({@link fundToday}, {@link accountToday}).
 *
 * # Summary
 *
 * The figures come from the node's row (`f`: the fund row of `pnl.fund_board`, the account row
 * of `pnl.account_detail`, at the server's marks `M`), its cash and its symbol rows:
 *
 * | Cell | Value |
 * |---|---|
 * | `资金` | the cash of the node's accounts (`cash`); `—` without a cash record |
 * | `总市值` | `f.market_value` |
 * | `持仓占比` | `总市值 ÷ 总资产`; `—` without an equity above zero |
 * | `总资产` | `资金 + 总市值` |
 * | `至昨未实现` | `f.unrealized + f.realized − f.day_net` |
 * | `至昨已实现` | `f.cum_realized − f.realized` |
 * | `基准损益` | `f.carry`; `*` when a symbol row held at the open has no previous close |
 * | `当日未实现` | the row's `intraday_sum.unrealized`, else `Σ open_qty × M − open_cost` of the symbol rows |
 * | `当日已实现` | the row's `intraday_sum.realized`, else `Σ round_sell_amt − round_buy_amt`; both `*` when a track that traded does not know its matched fills |
 * | `费税` | `−(f.fee + f.tax)` |
 * | `交易损益` | `f.trading − f.fee − f.tax` |
 * | `当日盈亏` | `f.day_net`; `*` as `基准损益` |
 * | `至今盈亏` | `f.cum_realized + f.unrealized` |
 * | `%` | `至今盈亏 ÷ 初始资金` (the cash record's `transfers`); `—` without one above zero |
 * | `最大回撤`, `恢复因子` | the row's own window ({@link rowDrawdown}): `mdd ÷ mdd_capital`, `(至今盈亏 − dd_base) ÷ mdd` |
 * | `当日银行转移损益`, `累计银行转移损益` | the fund row's `transfer_pnl` (the A-share row in CNY); `—` without it; not in an account's summary ({@link ACCOUNT_SUMMARY_KEYS}) |
 *
 * The identities `至今盈亏 = 至昨已实现 + 至昨未实现 + 当日盈亏`, `当日盈亏 = 基准损益 + 交易损益`
 * and, when every track that traded knows its matched fills, `交易损益 = 当日未实现 + 当日已实现 +
 * 费税` hold exactly. Amounts show to the cent with thousands separators; the PnL cells, `%` and
 * the recovery factor are red above zero and green below. A percentage is in basis points
 * rounded half away from zero, shown with two decimals. The values on hover carry the cell's
 * numbers (`4,788,000.00 ÷ 5,988,000.00 = 79.96%`), as the trading App's.
 *
 * The summary's heading names the latest trading day with its day of the week and how long ago
 * the figures were taken, `最新交易日：2026/11/27 (五)．上次更新：3 分钟前`; its hover gives the
 * time of the figures and says they are at the server's marks ({@link summaryHeading}).
 *
 * # Symbol table
 *
 * A track of a symbol row is listed when it holds a quantity, shows today's trades (fees and
 * taxes, today unrealized or realized other than zero, or not known while it traded) or ended a
 * round today, the trading App's rule; with `显示已平仓` every track is. Tracks of the same market,
 * code and trade class make one line:
 *
 * | Column | Line of several accounts | Line of one account, and each account under a line |
 * |---|---|---|
 * | `账户数` | the accounts | 1 |
 * | `数量` | `Σ qty`, in lots for A-shares | `qty` |
 * | `贡献比率` | `|市值| ÷ Σ |市值|` of the listed lines in whole percent, signed like the value; 0% for a flat line | (account lines: none) |
 * | `市值` and the nine PnL columns | the sums; a sum that leaves out a track whose figure is not known has `*` | the track's figures; `—` (or empty) for a figure not known |
 * | `建仓成本` | `Σ cost ÷ Σ qty` while the held quantities have one sign, else `—` | `avg_cost` |
 * | `平仓成本` | the running rounds' closes `Σ(lc_amt ∓ lc_fee ∓ lc_tax) ÷ Σ lc_qty` (charges taken off for long rounds, added for short ones) while they have one side, else `—` | `lc` (on a flat track, the round that ended today, muted) |
 * | `标价` | the server's mark (else the previous close), two decimals for A-shares | the same |
 * | `%` (spread) | `(标价 − 建仓成本) ÷ 建仓成本`, each as shown; red when it favours the position | the same |
 * | `%` | `至今盈亏 ÷ 初始资金` of the fund (of the account on its page), so the lines add up | the same denominator |
 * | `最大回撤`, `恢复因子` | `—`: drawdowns of several tracks do not add up | the track's ({@link drawdownCells}) |
 *
 * Lines sort by absolute market value, largest first, then by code, market and trade class; the
 * accounts of a line the same way, then by account. The total line adds up the listed lines; its
 * PnL to date differs from the summary's by the closed instruments the table does not list
 * ({@link symbolTable}'s `unlisted`).
 *
 * Every amount is a scaled integer ({@link ONE}); every computation is exact, on `bigint`.
 */
import { formatDistanceToNow } from 'date-fns'
import { enUS, zhCN } from 'date-fns/locale'
import { translate } from '@/i18n/translate'
import { transferPnlOf } from './cost-basis'
import {
  bpPctText,
  centiText,
  drawdownCells,
  NO_FIGURE,
  rowDrawdown,
  type DrawdownShown,
} from './drawdown'
import {
  amountOf,
  boardCash,
  boardSession,
  figuresOf,
  intradayOf,
  intradaySumOf,
  ONE,
  perUnitOf,
  rowOf,
  symbolOf,
  trackOf,
  tradingDayOf,
  type CashRead,
  type SymbolRead,
  type TrackKey,
} from './fund-wire'
import { formatQty } from './money'
import { formatScaled, roundHalfAway } from './risk'
import { formatDay, formatDaySlashed, formatUs, weekdayName } from './time'
import type {
  Lang,
  Market,
  PnlAccountDetailAnswer,
  PnlFundBoardAnswer,
  PnlRow,
} from './types'

// ========== Arithmetic and texts ==========

/** `num ÷ den` in basis points, rounded half away from zero; `null` when `den` is not above 0. */
export function ratioBp(num: bigint, den: bigint | null): bigint | null {
  return den !== null && den > 0n ? roundHalfAway(num * 10_000n, den) : null
}

/** The sign of an amount: -1, 0 or 1. */
export function signOf(v: bigint | null | undefined): number {
  return v === null || v === undefined ? 0 : v > 0n ? 1 : v < 0n ? -1 : 0
}

/** An amount to the cent with thousands separators (`1,200,000.00`, `-393.55`, `0.00`). */
export function grouped(v: bigint, ccy = 'CNY'): string {
  return formatScaled(v, ccy)
}

/** A scaled amount rounded half away from zero to whole cents, still scaled. */
export function roundCents(v: bigint): bigint {
  const cent = ONE / 100n
  return roundHalfAway(v, cent) * cent
}

/**
 * A price per unit (scaled) as the positions tab shows it: rounded half away from zero to two
 * decimals for A-shares, without separators (`1678.57`); exact otherwise.
 */
export function priceText(unit: bigint, market: string): string {
  if (market === 'cna') {
    const c = roundHalfAway(unit, ONE / 100n)
    const neg = c < 0n
    const abs = neg ? -c : c
    return `${neg ? '-' : ''}${abs / 100n}.${(abs % 100n).toString().padStart(2, '0')}`
  }
  const neg = unit < 0n
  const abs = neg ? -unit : unit
  const frac = (abs % ONE).toString().padStart(10, '0').replace(/0+$/, '')
  return `${neg ? '-' : ''}${abs / ONE}${frac ? `.${frac}` : ''}`
}

/** A price as shown, per unit: to the cent for A-shares, exact otherwise. */
function shownPrice(unit: bigint, market: string): bigint {
  return market === 'cna' ? roundCents(unit) : unit
}

/** Signed shares in lots of 100 (`28`, `-3`, `1.5`, `0.01`), the A-share quantity. */
export function signedLots(shares: number): string {
  const neg = shares < 0
  const abs = Math.abs(shares)
  const whole = Math.floor(abs / 100)
  const rest = abs % 100
  const lots =
    rest === 0
      ? String(whole)
      : rest % 10 === 0
        ? `${whole}.${rest / 10}`
        : `${whole}.${String(rest).padStart(2, '0')}`
  return neg ? `-${lots}` : lots
}

/** A quantity as the positions tab shows it: lots for A-shares, units otherwise. */
export function qtyText(qty: number, market: string): string {
  return market === 'cna' ? signedLots(qty) : String(qty)
}

/**
 * `|value| ÷ total` in whole percent, rounded half away from zero and signed like `value`;
 * `null` when `total` is not above zero.
 */
export function weightPct(value: bigint, total: bigint): number | null {
  if (total <= 0n) return null
  const abs = value < 0n ? -value : value
  const pct = Number(roundHalfAway(abs * 100n, total))
  return value < 0n ? -pct : pct
}

// ========== One track's day ==========

/**
 * Today's figures of one track at the server's mark `M` (the trading App's `DayPnl`); `null`
 * for a figure that is not known.
 */
export type TrackDay = {
  /** `至昨未实现`: `U + R − DN`. */
  toYesterday: bigint
  /** `至昨已实现`: `CR − R`. */
  priorRealized: bigint
  /** `基准损益`: `carry`; `null` for a track held at the open without a previous close. */
  baseline: bigint | null
  /** `当日未实现`: `open_qty × M − open_cost`; `null` when the matched fills are not known and it traded. */
  unrealizedDay: bigint | null
  /** `当日已实现`: `round_sell_amt − round_buy_amt`; `null` as `unrealizedDay`. */
  realizedDay: bigint | null
  /** `费税`: `−(fee + tax)`. */
  charges: bigint
  /** `交易损益`: `trading − fee − tax`. */
  trading: bigint
  /** `当日盈亏`: `day_net`; `null` without a baseline. */
  dayPnl: bigint | null
  /** `至今盈亏`: `CR + U`. */
  toDate: bigint
  marketValue: bigint
}

/** Whether the track clearly traded nothing today: the position of the open, no charges, no trading figure. */
function untraded(row: PnlRow, s: SymbolRead): boolean {
  const f = figuresOf(row)
  return s.qty === s.qOpen && f.fee + f.tax === 0n && f.trading === 0n
}

/**
 * The figures of a symbol row. Its matched fills count when they make its trading figure
 * (`round_sell_amt − round_buy_amt + open_qty × M − open_cost = trading`); a track that clearly
 * traded nothing has today unrealized and realized zero without them.
 */
export function trackDay(row: PnlRow): TrackDay {
  const f = figuresOf(row)
  const s = symbolOf(row)
  const fills = intradayOf(row)
  let split: { unrealized: bigint; realized: bigint } | null = null
  if (fills) {
    const realized =
      (amountOf(fills.round_sell_amt) ?? 0n) -
      (amountOf(fills.round_buy_amt) ?? 0n)
    const unrealized =
      s.priceUnit * BigInt(fills.open_qty) - (amountOf(fills.open_cost) ?? 0n)
    if (realized + unrealized === f.trading) split = { unrealized, realized }
  }
  if (!split && untraded(row, s)) split = { unrealized: 0n, realized: 0n }
  const charges = f.fee + f.tax
  const baseline = s.qOpen !== 0 && s.prevClose === null ? null : f.carry
  return {
    toYesterday: f.unrealized + f.realized - f.day_net,
    priorRealized: f.cum_realized - f.realized,
    baseline,
    unrealizedDay: split?.unrealized ?? null,
    realizedDay: split?.realized ?? null,
    charges: -charges,
    trading: f.trading - charges,
    dayPnl: baseline === null ? null : f.day_net,
    toDate: f.cum_realized + f.unrealized,
    marketValue: f.market_value,
  }
}

/**
 * Whether a symbol row is listed without `显示已平仓`: it holds a quantity, shows today's trades
 * (charges, today unrealized or realized other than zero, or not known while it traded) or ended
 * a round on its trading day.
 */
export function isActiveTrack(row: PnlRow): boolean {
  const s = symbolOf(row)
  if (s.qty !== 0 || s.endedLc !== null) return true
  const d = trackDay(row)
  if (d.charges !== 0n) return true
  // Without a split the track traded (an untraded track has a split of zero).
  if (d.unrealizedDay === null || d.realizedDay === null) return true
  return d.unrealizedDay !== 0n || d.realizedDay !== 0n
}

// ========== Sums ==========

/** Figures added up: the sums of the known figures and whether some were not known. */
export type DaySums = {
  toYesterday: bigint
  priorRealized: bigint
  baseline: bigint
  unrealizedDay: bigint
  realizedDay: bigint
  charges: bigint
  trading: bigint
  dayPnl: bigint
  toDate: bigint
  marketValue: bigint
  /** A track without a baseline (and so without a PnL of the day) was left out. */
  baselinePartial: boolean
  /** A track without today unrealized and realized was left out. */
  splitPartial: boolean
}

/** The figures of `days` added up, leaving out the ones not known (the trading App's `day_totals`). */
export function addDays(days: TrackDay[]): DaySums {
  const s: DaySums = {
    toYesterday: 0n,
    priorRealized: 0n,
    baseline: 0n,
    unrealizedDay: 0n,
    realizedDay: 0n,
    charges: 0n,
    trading: 0n,
    dayPnl: 0n,
    toDate: 0n,
    marketValue: 0n,
    baselinePartial: false,
    splitPartial: false,
  }
  for (const d of days) {
    s.toYesterday += d.toYesterday
    s.priorRealized += d.priorRealized
    s.charges += d.charges
    s.trading += d.trading
    s.toDate += d.toDate
    s.marketValue += d.marketValue
    if (d.baseline === null || d.dayPnl === null) s.baselinePartial = true
    else {
      s.baseline += d.baseline
      s.dayPnl += d.dayPnl
    }
    if (d.unrealizedDay === null || d.realizedDay === null) {
      s.splitPartial = true
    } else {
      s.unrealizedDay += d.unrealizedDay
      s.realizedDay += d.realizedDay
    }
  }
  return s
}

// ========== Summary ==========

/** The keys of the summary's cells, in order: the trading App's sixteen and the two of the bank. */
export const SUMMARY_KEYS = [
  'cash',
  'marketValue',
  'exposure',
  'equity',
  'unrealizedPrior',
  'realizedPrior',
  'baseline',
  'unrealizedDay',
  'realizedDay',
  'charges',
  'trading',
  'dayPnl',
  'toDate',
  'pct',
  'mdd',
  'recovery',
  'transferDay',
  'transferCum',
] as const

export type SummaryKey = (typeof SUMMARY_KEYS)[number]

/** The keys of an account's summary: the trading App's sixteen (the bank transfer PnL is the fund's). */
export const ACCOUNT_SUMMARY_KEYS: readonly SummaryKey[] = SUMMARY_KEYS.filter(
  (k) => k !== 'transferDay' && k !== 'transferCum'
)

/** The fund's drawdown window as its row reports it, for the hovers. */
export type FundWindow = {
  shown: DrawdownShown
  sinceDay: number
  peak: bigint
  mdd: bigint
  /** `至今盈亏` at the row's marks (`当前`). */
  now: bigint
  /** `至今盈亏 − dd_base`. */
  pnl: bigint
  capital: bigint | null
}

/** The fund's figures of today (see the module documentation). */
export type BoardFigures = DaySums & {
  /** The two parts of `至今盈亏`: the row's `cum_realized` and its `unrealized`. */
  cumRealized: bigint
  unrealized: bigint
  /** `资金`; `null` without a cash record. */
  cash: bigint | null
  /** `初始资金`: the net cash allocations; `null` without a cash record. */
  deposits: bigint | null
  /** `总资产`; `null` without a cash record. */
  equity: bigint | null
  /** The fund's drawdown figures; `null` without a window. */
  drawdown: DrawdownShown | null
  window: FundWindow | null
  /** The bank transfer PnL of the day and in total; `null` without it. */
  transfer: { day: bigint; cum: bigint } | null
  accounts: number | null
}

/** The fund's window of `row`, when it has one. */
function fundWindow(row: PnlRow): FundWindow | null {
  const shown = rowDrawdown(row)
  const sinceDay = row.dd_since_day
  const base = amountOf(row.dd_base)
  const peak = amountOf(row.dd_peak)
  const mdd = amountOf(row.mdd)
  if (!shown || sinceDay == null || base === null || peak === null) return null
  if (mdd === null) return null
  const f = figuresOf(row)
  const now = f.cum_realized + f.unrealized
  return {
    shown,
    sinceDay,
    peak,
    mdd,
    now,
    pnl: now - base,
    capital: amountOf(row.mdd_capital),
  }
}

/**
 * The figures of a fund or an account from its row `fundRow` (the fund row, the account row;
 * none: no PnL yet, every figure 0), its symbol rows `symbols` (only the baseline's `*` and,
 * without the row's `intraday_sum`, today unrealized and realized read them) and its `cash`.
 */
export function boardFigures(
  fundRow: PnlRow | undefined,
  symbols: PnlRow[],
  cash: CashRead | null
): BoardFigures {
  const f = figuresOf(fundRow)
  const charges = f.fee + f.tax
  const tracks = symbols.map(symbolOf)
  const baselinePartial = tracks.some(
    (s) => s.qOpen !== 0 && s.prevClose === null
  )
  const sum = intradaySumOf(fundRow?.intraday_sum)
  const split = sum
    ? {
        unrealizedDay: sum.unrealized,
        realizedDay: sum.realized,
        splitPartial: sum.partial,
      }
    : (() => {
        const s = addDays(symbols.map(trackDay))
        return {
          unrealizedDay: s.unrealizedDay,
          realizedDay: s.realizedDay,
          splitPartial: s.splitPartial,
        }
      })()
  const money = cash?.cash ?? null
  const transfer = fundRow ? transferPnlOf(fundRow) : undefined
  const transferDay = transfer ? amountOf(transfer.day) : null
  const transferCum = transfer ? amountOf(transfer.cum) : null
  return {
    toYesterday: f.unrealized + f.realized - f.day_net,
    priorRealized: f.cum_realized - f.realized,
    baseline: f.carry,
    ...split,
    charges: -charges,
    trading: f.trading - charges,
    dayPnl: f.day_net,
    toDate: f.cum_realized + f.unrealized,
    cumRealized: f.cum_realized,
    unrealized: f.unrealized,
    marketValue: f.market_value,
    baselinePartial,
    cash: money,
    deposits: cash?.transfers ?? null,
    equity: money === null ? null : money + f.market_value,
    drawdown: fundRow ? rowDrawdown(fundRow) : null,
    window: fundRow ? fundWindow(fundRow) : null,
    transfer:
      transferDay !== null && transferCum !== null
        ? { day: transferDay, cum: transferCum }
        : null,
    accounts: fundRow?.accounts ?? cash?.accounts ?? null,
  }
}

/** One cell of the summary. */
export type SummaryCell = {
  key: SummaryKey
  /** The figure as shown (`1,200,000.00`, `79.96%`, `20,000.00*`, `—`). */
  text: string
  /** Its colour: 1 red, -1 green, 0 the default. */
  sign: number
  /** Shown on hovering the figure, one line per entry; none when empty. */
  hover: string[]
  /** The sum leaves out tracks whose figure is not known (`*`). */
  partial: boolean
}

/** `num ÷ den = pct` with the numbers in. */
function shareHover(num: bigint, den: bigint, bp: bigint, ccy: string): string {
  return `${grouped(num, ccy)} ÷ ${grouped(den, ccy)} = ${bpPctText(bp)}`
}

/** A column's name inside a hover line: its first letter in lower case. */
function inner(name: string): string {
  return name.charAt(0).toLowerCase() + name.slice(1)
}

/**
 * The hover lines of the fund's max drawdown and recovery factor, those of the trading App's
 * account summary: `高点 … · 当前 … · 回撤 … ÷ … = 0.58%`, `起算日 …`, `分母为初始资金`; and
 * `区间盈亏 … ÷ 最大回撤 … = 12.57`, `区间盈亏 = 至今盈亏 – 起算日 … 的至今盈亏`, or the note of a
 * drawdown below 0.01%.
 */
export function drawdownHovers(
  w: FundWindow | null,
  lang: Lang,
  ccy = 'CNY'
): { mdd: string[]; recovery: string[] } {
  if (!w) return { mdd: [], recovery: [] }
  const t = (k: Parameters<typeof translate>[1], v?: Record<string, string>) =>
    translate(lang, k, v)
  const fall = `${t('board.ddHigh')} ${grouped(w.peak, ccy)} · ${t('board.ddNow')} ${grouped(w.now, ccy)} · ${t('board.ddFall')} ${grouped(w.mdd, ccy)}`
  const bp = w.shown.mddBp
  const mdd = [
    bp !== null && w.capital !== null
      ? `${fall} ÷ ${grouped(w.capital, ccy)} = ${bpPctText(bp)}`
      : fall,
    t('board.ddSince', { day: formatDay(w.sinceDay) }),
    t('board.ddCapitalNote'),
  ]
  const recovery =
    bp === 0n && w.mdd > 0n
      ? [`${t('pnl.mdd')} ${grouped(w.mdd, ccy)} ${t('board.ddTiny')}`]
      : [
          `${t('board.ddWindowPnl')} ${grouped(w.pnl, ccy)} ÷ ${inner(t('pnl.mdd'))} ${grouped(w.mdd, ccy)} = ${centiText(w.shown.recoveryCenti)}`,
          t('board.ddWindowDef', { day: formatDay(w.sinceDay) }),
        ]
  return { mdd, recovery }
}

/**
 * The summary's cells of `fig` in `ccy`, hovers in `lang`: those of `keys`, in the order of
 * {@link SUMMARY_KEYS} (all eighteen by default).
 */
export function summaryCells(
  fig: BoardFigures,
  lang: Lang,
  ccy = 'CNY',
  keys: readonly SummaryKey[] = SUMMARY_KEYS
): SummaryCell[] {
  return allCells(fig, lang, ccy).filter((c) => keys.includes(c.key))
}

/** The eighteen cells of `fig`. */
function allCells(fig: BoardFigures, lang: Lang, ccy: string): SummaryCell[] {
  const partialNote = translate(lang, 'board.partial')
  const plain = (key: SummaryKey, v: bigint | null): SummaryCell => ({
    key,
    text: v === null ? NO_FIGURE : grouped(v, ccy),
    sign: 0,
    hover: [],
    partial: false,
  })
  const pnl = (key: SummaryKey, v: bigint, partial = false): SummaryCell => ({
    key,
    text: partial ? `${grouped(v, ccy)}*` : grouped(v, ccy),
    sign: signOf(v),
    hover: partial ? [partialNote] : [],
    partial,
  })
  const share = (
    key: SummaryKey,
    num: bigint,
    den: bigint | null,
    coloured: boolean
  ): SummaryCell => {
    const bp = ratioBp(num, den)
    if (bp === null || den === null) {
      return { key, text: NO_FIGURE, sign: 0, hover: [], partial: false }
    }
    return {
      key,
      text: bpPctText(bp),
      sign: coloured ? signOf(num) : 0,
      hover: [shareHover(num, den, bp, ccy)],
      partial: false,
    }
  }
  const dd = fig.drawdown
  const ddHover = drawdownHovers(fig.window, lang, ccy)
  const c = dd?.recoveryCenti ?? 0n
  return [
    plain('cash', fig.cash),
    plain('marketValue', fig.marketValue),
    share('exposure', fig.marketValue, fig.equity, false),
    plain('equity', fig.equity),
    pnl('unrealizedPrior', fig.toYesterday),
    pnl('realizedPrior', fig.priorRealized),
    pnl('baseline', fig.baseline, fig.baselinePartial),
    pnl('unrealizedDay', fig.unrealizedDay, fig.splitPartial),
    pnl('realizedDay', fig.realizedDay, fig.splitPartial),
    pnl('charges', fig.charges),
    pnl('trading', fig.trading),
    pnl('dayPnl', fig.dayPnl, fig.baselinePartial),
    pnl('toDate', fig.toDate),
    share('pct', fig.toDate, fig.deposits, true),
    {
      key: 'mdd',
      text: dd
        ? dd.mddBp === null
          ? NO_FIGURE
          : bpPctText(dd.mddBp)
        : NO_FIGURE,
      sign: 0,
      hover: dd ? ddHover.mdd : [],
      partial: false,
    },
    {
      key: 'recovery',
      text: dd ? centiText(c) : NO_FIGURE,
      sign: dd ? signOf(c) : 0,
      hover: dd ? ddHover.recovery : [],
      partial: false,
    },
    fig.transfer
      ? pnl('transferDay', fig.transfer.day)
      : plain('transferDay', null),
    fig.transfer
      ? pnl('transferCum', fig.transfer.cum)
      : plain('transferCum', null),
  ]
}

/** A trading day with its day of the week, `2026/11/27 (五)`, `2026/11/27 (Fri)`; `—` without one. */
export function tradingDayText(day: number | null, lang: Lang): string {
  if (!day) return NO_FIGURE
  const date = formatDaySlashed(day)
  const w = weekdayName(day, lang)
  return w === null ? date : `${date} (${w})`
}

/**
 * How long before now the time `asOfUs` (UTC unix microseconds) was, in words of `lang` (`3 分钟前`,
 * `3 minutes ago`, date-fns `formatDistanceToNow`); a time after `nowMs` counts as `nowMs`, so a
 * server clock ahead of this computer's reads as just now.
 */
export function updatedAgo(asOfUs: number, lang: Lang, nowMs: number): string {
  const at = Math.min(Math.floor(asOfUs / 1000), nowMs)
  return formatDistanceToNow(at, {
    addSuffix: true,
    locale: lang === 'zh-CN' ? zhCN : enUS,
  })
}

/**
 * The heading of today's summary in `lang` at `nowMs`: the latest trading day and how long ago
 * the figures were taken (`最新交易日：2026/11/27 (五)．上次更新：3 分钟前`), and its hover lines,
 * the time of the figures (`截至 2026-11-27 09:09:06`) and that they are at the server's marks.
 */
export function summaryHeading(
  tradingDay: number | null,
  asOfUs: number | null | undefined,
  lang: Lang,
  nowMs: number
): { text: string; hover: string[] } {
  const ago = asOfUs ? updatedAgo(asOfUs, lang, nowMs) : NO_FIGURE
  const text = translate(lang, 'board.title', {
    day: tradingDayText(tradingDay, lang),
    ago,
  })
  const note = translate(lang, 'board.markNote')
  return {
    text,
    hover: asOfUs
      ? [translate(lang, 'pnl.asOf', { time: formatUs(asOfUs, lang) }), note]
      : [note],
  }
}

// ========== Today's board ==========

/** Today's board of a fund or of one account in one market and currency. */
export type BoardToday = {
  /** The node's row (none without PnL yet): the intraday curve samples it. */
  rows: PnlRow[]
  figures: BoardFigures
  /** Neither a row, a cash record nor a symbol row: no PnL yet. */
  empty: boolean
  tradingDay: number | null
  /** Whether today is a trading day; `null` when the answer does not say. */
  session: boolean | null
  table: SymbolTable
}

/** The board of the node's `row`, the symbol rows of `market` and `ccy` among `symbols`, its `cash`. */
function boardToday(args: {
  row: PnlRow | undefined
  symbols: PnlRow[]
  cash: CashRead | null
  tradingDay: number | null
  session: boolean | null
  market: Market
  ccy: string
  all: boolean
}): BoardToday {
  const { row, cash, market, ccy } = args
  const symbols = args.symbols.filter(
    (r) => r.market === market && r.ccy === ccy
  )
  const figures = boardFigures(row, symbols, cash)
  return {
    rows: row ? [row] : [],
    figures,
    empty: !row && !cash && symbols.length === 0,
    tradingDay: args.tradingDay,
    session: args.session,
    table: symbolTable({
      symbols,
      market,
      ccy,
      deposits: figures.deposits,
      toDate: figures.toDate,
      all: args.all,
    }),
  }
}

/**
 * A fund's board of `market` and `ccy` from `pnl.fund_board`: its fund row, its cash (the row's,
 * else the cash row of the currency), its symbol rows (every one listed with `all`), today's
 * trading day and session.
 */
export function fundToday(
  a: PnlFundBoardAnswer,
  market: Market,
  ccy: string,
  all: boolean
): BoardToday {
  const row = rowOf(a.fund, market, ccy)
  return boardToday({
    row,
    symbols: a.symbols ?? [],
    cash: boardCash(a, row, ccy),
    tradingDay: tradingDayOf(a, market),
    session: boardSession(a, row, market),
    market,
    ccy,
    all,
  })
}

/**
 * An account's board of `market` and `ccy` from `pnl.account_detail`, by the rules of a fund's:
 * its account row, its cash (the row's, else the cash row of the currency), its symbol rows
 * (every track of the account; the closed ones listed with `all`), today's trading day and the
 * account row's session. Its `%` and the symbol lines' are over the account's `初始资金`.
 */
export function accountToday(
  a: PnlAccountDetailAnswer,
  market: Market,
  ccy: string,
  all: boolean
): BoardToday {
  const row = rowOf(a.account, market, ccy)
  return boardToday({
    row,
    symbols: a.symbols ?? [],
    cash: boardCash(a, row, ccy),
    tradingDay: tradingDayOf(a, market),
    session: boardSession(null, row, market),
    market,
    ccy,
    all,
  })
}

// ========== Symbol table ==========

/** A price cell: its text and the price per unit it shows (scaled), when it has one. */
export type PriceCell = { text: string; unit: bigint | null }

/** The liquidation cost cell of a line. */
export type LiqCell = {
  text: string
  unit: bigint | null
  /** The round that ended today, on a flat line: shown muted. */
  ended: boolean
  /** Closed shares of the figure. */
  closedQty: number | null
  /** Start day of the running round(s); `null` when not one day. */
  sinceDay: number | null
  /** The accounts' rounds started on different days. */
  mixedSince: boolean
  /** Liquidation cost of a round that ended earlier today (an account's running round). */
  endedPrev: string | null
}

/** A percentage cell: its text, colour, hover and basis points (for sorting). */
export type PctCell = {
  text: string
  sign: number
  hover: string
  bp: bigint | null
}

/** The PnL figures of a line; `null` for one not known (a line of one track). */
export type LineFigures = {
  toYesterday: bigint
  priorRealized: bigint
  baseline: bigint | null
  unrealizedDay: bigint | null
  realizedDay: bigint | null
  charges: bigint
  trading: bigint
  dayPnl: bigint | null
  toDate: bigint
  baselinePartial: boolean
  splitPartial: boolean
}

/** One line of the symbol table: an instrument of the fund, or an account holding it. */
export type TableLine = {
  id: string
  kind: 'symbol' | 'account'
  track: TrackKey
  /** The account (an account line, or a line of one account). */
  account: string | null
  /** Accounts holding the line. */
  accounts: number
  ccy: string
  qty: number
  qtyText: string
  /** `贡献比率` in whole percent (instrument lines); `null` for none. */
  weight: number | null
  marketValue: bigint
  avgCost: PriceCell
  liqCost: LiqCell
  mark: PriceCell & { tsUs: number | null }
  spread: PctCell
  figures: LineFigures
  pct: PctCell
  /** Max drawdown and recovery factor; `multi` when several tracks make the line (`—`). */
  drawdown: {
    mdd: string
    recovery: string
    recoverySign: number
    multi: boolean
  }
  /** The accounts under an instrument line (one per track), sorted; none on account lines. */
  members: TableLine[]
}

/** The symbol table of a fund (see the module documentation). */
export type SymbolTable = {
  lines: TableLine[]
  /** The total line of the listed lines. */
  total: {
    marketValue: bigint
    figures: LineFigures
    pct: PctCell
  }
  /** `至今盈亏` of the summary less that of the listed lines: the instruments not listed. */
  unlisted: bigint
}

function lineKey(t: TrackKey): string {
  return `${t.market}|${t.symbol}|${t.tradeClass}`
}

/** The figures of one track as a line shows them. */
function trackFigures(d: TrackDay): LineFigures {
  return { ...d, baselinePartial: false, splitPartial: false }
}

/** The figures of several tracks as a line shows them: sums, `*` for the ones left out. */
function sumFigures(days: TrackDay[]): LineFigures {
  const s = addDays(days)
  return {
    toYesterday: s.toYesterday,
    priorRealized: s.priorRealized,
    baseline: s.baseline,
    unrealizedDay: s.unrealizedDay,
    realizedDay: s.realizedDay,
    charges: s.charges,
    trading: s.trading,
    dayPnl: s.dayPnl,
    toDate: s.toDate,
    baselinePartial: s.baselinePartial,
    splitPartial: s.splitPartial,
  }
}

/** Lines' figures added up; a figure not known on a line is left out with `*`. */
function addFigures(all: LineFigures[]): LineFigures {
  let baseline = 0n
  let dayPnl = 0n
  let unrealizedDay = 0n
  let realizedDay = 0n
  const out: LineFigures = {
    toYesterday: 0n,
    priorRealized: 0n,
    baseline: 0n,
    unrealizedDay: 0n,
    realizedDay: 0n,
    charges: 0n,
    trading: 0n,
    dayPnl: 0n,
    toDate: 0n,
    baselinePartial: false,
    splitPartial: false,
  }
  for (const f of all) {
    out.toYesterday += f.toYesterday
    out.priorRealized += f.priorRealized
    out.charges += f.charges
    out.trading += f.trading
    out.toDate += f.toDate
    if (f.baseline === null || f.dayPnl === null) out.baselinePartial = true
    else {
      baseline += f.baseline
      dayPnl += f.dayPnl
    }
    if (f.unrealizedDay === null || f.realizedDay === null) {
      out.splitPartial = true
    } else {
      unrealizedDay += f.unrealizedDay
      realizedDay += f.realizedDay
    }
    out.baselinePartial ||= f.baselinePartial
    out.splitPartial ||= f.splitPartial
  }
  return { ...out, baseline, dayPnl, unrealizedDay, realizedDay }
}

/** `toDate ÷ deposits` as a cell, `—` without deposits above zero. */
function pctCell(
  toDate: bigint,
  deposits: bigint | null,
  ccy: string
): PctCell {
  const bp = ratioBp(toDate, deposits)
  if (bp === null || deposits === null) {
    return { text: NO_FIGURE, sign: 0, hover: '', bp: null }
  }
  return {
    text: bpPctText(bp),
    sign: signOf(toDate),
    hover: shareHover(toDate, deposits, bp, ccy),
    bp,
  }
}

/** The spread cell of a price and an established cost as shown, for a position of `qty`. */
function spreadCell(
  mark: bigint | null,
  avg: bigint | null,
  qty: number,
  market: string
): PctCell {
  if (mark === null || avg === null) {
    return { text: NO_FIGURE, sign: 0, hover: '', bp: null }
  }
  const m = shownPrice(mark, market)
  const a = shownPrice(avg, market)
  const bp = ratioBp(m - a, a)
  if (bp === null) return { text: NO_FIGURE, sign: 0, hover: '', bp: null }
  const sign = qty > 0 ? signOf(m - a) : qty < 0 ? -signOf(m - a) : 0
  const at = priceText(a, market)
  return {
    text: bpPctText(bp),
    sign,
    hover: `(${priceText(m, market)} – ${at}) ÷ ${at} = ${bpPctText(bp)}`,
    bp,
  }
}

/** A price per unit as a cell. */
function priceCell(unit: bigint | null, market: string): PriceCell {
  return {
    text: unit === null ? NO_FIGURE : priceText(unit, market),
    unit,
  }
}

const ZERO_PRICE = (market: string): PriceCell => priceCell(0n, market)

/** The liquidation cost cell of one track (the trading App's rule, `@/lib/liq-cost`). */
function trackLiq(s: SymbolRead, market: string): LiqCell {
  const none: LiqCell = {
    ...ZERO_PRICE(market),
    ended: false,
    closedQty: null,
    sinceDay: null,
    mixedSince: false,
    endedPrev: null,
  }
  const ended = perUnitOf(s.endedLc)
  if (s.qty === 0) {
    if (ended === null) return none
    return {
      ...priceCell(ended, market),
      ended: true,
      closedQty: s.endedQty,
      sinceDay: null,
      mixedSince: false,
      endedPrev: null,
    }
  }
  const endedPrev = ended === null ? null : priceText(ended, market)
  const lc = perUnitOf(s.lc)
  if (lc === null) return { ...none, endedPrev }
  return {
    ...priceCell(lc, market),
    ended: false,
    closedQty: s.lcQty,
    sinceDay: s.roundSinceDay,
    mixedSince: false,
    endedPrev,
  }
}

/** The liquidation cost cell of several tracks of one instrument. */
function mergedLiq(tracks: SymbolRead[], market: string): LiqCell {
  const held = tracks.filter((s) => s.qty !== 0)
  const base = (over: Partial<LiqCell>): LiqCell => ({
    ...ZERO_PRICE(market),
    ended: false,
    closedQty: null,
    sinceDay: null,
    mixedSince: false,
    endedPrev: null,
    ...over,
  })
  if (held.length === 0) {
    const ended = tracks.filter(
      (s) => perUnitOf(s.endedLc) !== null && s.endedQty !== 0
    )
    const qty = ended.reduce((n, s) => n + Math.abs(s.endedQty), 0)
    if (qty === 0) return base({})
    const amount = ended.reduce(
      (n, s) => n + (perUnitOf(s.endedLc) ?? 0n) * BigInt(Math.abs(s.endedQty)),
      0n
    )
    return base({
      ...priceCell(roundHalfAway(amount, BigInt(qty)), market),
      ended: true,
      closedQty: qty,
    })
  }
  const sides = new Set(held.map((s) => Math.sign(s.qty)))
  const closing = held.filter((s) => s.lcQty !== 0 && s.lcAmt !== null)
  const days = new Set(
    held.map((s) => s.roundSinceDay).filter((d): d is number => d !== null)
  )
  const sinceDay = days.size === 1 ? [...days][0] : null
  const mixedSince = days.size > 1
  if (sides.size > 1) {
    return base({ text: NO_FIGURE, unit: null, sinceDay, mixedSince })
  }
  if (closing.length === 0) return base({ sinceDay, mixedSince })
  const long = held[0].qty > 0
  const qty = closing.reduce((n, s) => n + Math.abs(s.lcQty), 0)
  const net = closing.reduce((n, s) => {
    const charges = s.lcFee + s.lcTax
    return n + (s.lcAmt ?? 0n) + (long ? -charges : charges)
  }, 0n)
  return base({
    ...priceCell(roundHalfAway(net, BigInt(qty)), market),
    closedQty: qty,
    sinceDay,
    mixedSince,
  })
}

/** The established cost of several tracks: `Σ cost ÷ Σ qty` while the held ones have one sign. */
function mergedAvg(tracks: SymbolRead[], market: string): PriceCell {
  const held = tracks.filter((s) => s.qty !== 0)
  if (held.length === 0) return ZERO_PRICE(market)
  if (new Set(held.map((s) => Math.sign(s.qty))).size > 1) {
    return { text: NO_FIGURE, unit: null }
  }
  const qty = held.reduce((n, s) => n + s.qty, 0)
  const cost = held.reduce((n, s) => n + s.cost, 0n)
  const q = BigInt(qty)
  const unit = roundHalfAway(q < 0n ? -cost : cost, q < 0n ? -q : q)
  return priceCell(unit, market)
}

/** The established cost of one track: its `avg_cost`, 0 without one. */
function trackAvg(s: SymbolRead, market: string): PriceCell {
  const unit = perUnitOf(s.avgCost)
  return unit === null ? ZERO_PRICE(market) : priceCell(unit, market)
}

type Track = { row: PnlRow; s: SymbolRead; day: TrackDay }

function compareTracks(a: Track, b: Track): number {
  const av = a.day.marketValue < 0n ? -a.day.marketValue : a.day.marketValue
  const bv = b.day.marketValue < 0n ? -b.day.marketValue : b.day.marketValue
  if (av !== bv) return av > bv ? -1 : 1
  return a.s.account < b.s.account ? -1 : a.s.account > b.s.account ? 1 : 0
}

/** The account line of one track. */
function accountLine(t: Track, deposits: bigint | null): TableLine {
  const track = trackOf(t.row)
  const market = track.market
  const avgCost = trackAvg(t.s, market)
  const mark = priceCell(t.s.price === null ? null : t.s.priceUnit, market)
  const dd = drawdownCells(t.row)
  return {
    id: `${lineKey(track)}|${t.s.account}`,
    kind: 'account',
    track,
    account: t.s.account,
    accounts: 1,
    ccy: t.row.ccy,
    qty: t.s.qty,
    qtyText: qtyText(t.s.qty, market),
    weight: null,
    marketValue: t.day.marketValue,
    avgCost,
    liqCost: trackLiq(t.s, market),
    mark: { ...mark, tsUs: t.s.markTsUs },
    spread:
      t.s.avgCost === null
        ? { text: NO_FIGURE, sign: 0, hover: '', bp: null }
        : spreadCell(mark.unit, avgCost.unit, t.s.qty, market),
    figures: trackFigures(t.day),
    pct: pctCell(t.day.toDate, deposits, t.row.ccy),
    drawdown: { ...dd, multi: false },
    members: [],
  }
}

/** The instrument line of the tracks `group` (one or more accounts). */
function instrumentLine(group: Track[], deposits: bigint | null): TableLine {
  const members = [...group]
    .sort(compareTracks)
    .map((t) => accountLine(t, deposits))
  if (members.length === 1) {
    return {
      ...members[0],
      id: lineKey(members[0].track),
      kind: 'symbol',
      members,
    }
  }
  const first = group[0]
  const track = trackOf(first.row)
  const market = track.market
  const tracks = group.map((t) => t.s)
  const qty = tracks.reduce((n, s) => n + s.qty, 0)
  const days = group.map((t) => t.day)
  const figures = sumFigures(days)
  const marketValue = days.reduce((n, d) => n + d.marketValue, 0n)
  const avgCost = mergedAvg(tracks, market)
  const priced = tracks.find((s) => s.price !== null)
  const mark = priceCell(priced ? priced.priceUnit : null, market)
  return {
    id: lineKey(track),
    kind: 'symbol',
    track,
    account: null,
    accounts: new Set(tracks.map((s) => s.account)).size,
    ccy: first.row.ccy,
    qty,
    qtyText: qtyText(qty, market),
    weight: null,
    marketValue,
    avgCost,
    liqCost: mergedLiq(tracks, market),
    mark: { ...mark, tsUs: priced?.markTsUs ?? null },
    spread: spreadCell(mark.unit, avgCost.unit, qty, market),
    figures,
    pct: pctCell(figures.toDate, deposits, first.row.ccy),
    drawdown: {
      mdd: NO_FIGURE,
      recovery: NO_FIGURE,
      recoverySign: 0,
      multi: true,
    },
    members,
  }
}

/** The order of the lines: absolute market value, largest first, then code, market, class. */
export function compareLines(a: TableLine, b: TableLine): number {
  const av = a.marketValue < 0n ? -a.marketValue : a.marketValue
  const bv = b.marketValue < 0n ? -b.marketValue : b.marketValue
  if (av !== bv) return av > bv ? -1 : 1
  const x = a.track
  const y = b.track
  if (x.symbol !== y.symbol) return x.symbol < y.symbol ? -1 : 1
  if (x.market !== y.market) return x.market < y.market ? -1 : 1
  return x.tradeClass - y.tradeClass
}

/**
 * The fund's symbol table from its symbol rows `symbols` of `market` and `ccy`: the listed
 * tracks (every one with `all`) merged per instrument, sorted, with their total line and the
 * summary's PnL to date (`toDate`) less the listed lines'. `deposits` is the fund's `初始资金`,
 * the denominator of every line's `%`.
 */
export function symbolTable(args: {
  symbols: PnlRow[]
  market: string
  ccy: string
  deposits: bigint | null
  toDate: bigint
  all: boolean
}): SymbolTable {
  const { market, ccy, deposits } = args
  const groups = new Map<string, Track[]>()
  for (const row of args.symbols) {
    if (row.market !== market || row.ccy !== ccy) continue
    if (!args.all && !isActiveTrack(row)) continue
    const key = lineKey(trackOf(row))
    const t: Track = { row, s: symbolOf(row), day: trackDay(row) }
    const g = groups.get(key)
    if (g) g.push(t)
    else groups.set(key, [t])
  }
  const lines = [...groups.values()].map((g) => instrumentLine(g, deposits))
  lines.sort(compareLines)
  const absTotal = lines.reduce(
    (n, l) => n + (l.marketValue < 0n ? -l.marketValue : l.marketValue),
    0n
  )
  for (const l of lines) {
    l.weight = l.qty === 0 ? 0 : weightPct(l.marketValue, absTotal)
  }
  const figures = addFigures(lines.map((l) => l.figures))
  const marketValue = lines.reduce((n, l) => n + l.marketValue, 0n)
  return {
    lines,
    total: {
      marketValue,
      figures,
      pct: pctCell(figures.toDate, deposits, ccy),
    },
    unlisted: args.toDate - figures.toDate,
  }
}

/** The weight cell text: `42%`, `-3%`, or empty without a weight. */
export function weightText(w: number | null): string {
  return w === null ? '' : `${w}%`
}

/**
 * The hover lines of a liquidation cost cell in `lang` (the PnL page's): the closed quantity and
 * the start day of the running round(s), or `各账户本轮起算日不同`; the round that ended today on
 * a flat line; the round that ended earlier today.
 */
export function liqHover(c: LiqCell, lang: Lang): string[] {
  const lines: string[] = []
  const qty = formatQty(c.closedQty ?? 0)
  if (c.ended) {
    lines.push(translate(lang, 'pnl.liqEnded', { qty }))
  } else if (c.closedQty !== null && c.closedQty !== 0) {
    lines.push(translate(lang, 'pnl.liqClosedQty', { qty }))
  }
  if (!c.ended && c.sinceDay !== null && c.closedQty) {
    const day =
      c.sinceDay === 0
        ? translate(lang, 'pnl.heldBeforeTracking')
        : formatDay(c.sinceDay)
    lines.push(translate(lang, 'pnl.liqSince', { day }))
  }
  if (c.mixedSince) lines.push(translate(lang, 'board.lcMixedSince'))
  if (c.endedPrev !== null) {
    lines.push(translate(lang, 'pnl.liqEndedPrev', { lc: c.endedPrev }))
  }
  return lines
}
