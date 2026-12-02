/**
 * The daily trend of a fund or of one account: the summary's figures ({@link SUMMARY_KEYS}) on
 * each ended trading day (`pnl.fund_days`, `pnl.account_days`), and today's (`pnl.fund_board`,
 * `pnl.account_detail`) as the last point (`盘中`). An account's trend has no bank transfer PnL
 * ({@link BANK_METRICS}): that PnL is the fund's.
 *
 * | Rule | Behaviour |
 * |---|---|
 * | trading days | a day is drawn when its `session` says it was a trading day; a day without one counts Monday to Friday |
 * | other days | not drawn; their flows (the figures of a day: `基准损益`, `当日未实现`, `当日已实现`, `费税`, `交易损益`, `当日盈亏`, `当日银行转移损益`) are added to the next trading day drawn, today's included, and named on its hover (`含 11/28（六） 的 5,000.00`); the balances are those of the trading day |
 * | dates | every date of the trend (axis, hovers, notes) as month and day, `11/13` |
 * | charts | large: `当日盈亏` with `交易损益` under it ({@link UNDER_DAY_PNL}), and `至今盈亏` as its two parts stacked ({@link TO_DATE_PARTS}); the other figures small, but those of {@link HIDDEN_METRICS}, whose series are worked out all the same |
 * | `至今盈亏` | `累计已实现` (`cum_realized`) + `未实现` (`unrealized`) of the day's row, both balances like the total; a figure the row leaves out reads 0, as for the total |
 * | today | drawn after the ended days when today is a trading day, from today's figures |
 * | range | the last 20, 60 or 120 trading days drawn, today's included, or all of them; fewer when fewer were recorded |
 * | `%`, `最大回撤` | each day over its own denominator: that day's `初始资金` (`cash.transfers`) and that day's `mdd_capital` (`drawdown.capital`) |
 * | amounts drawn | every amount as a percentage of that day's `初始资金` (`cash.transfers`), to the hundredth of a basis point, so the two parts of `至今盈亏` still add up to it; the hover gives the percentage to the basis point with the amount, then the denominator; a day without `初始资金` leaves the amount out of the chart (`没有初始资金，不画百分比`) |
 * | a part not known | the figure is empty that day, with its reason: `部署前未记录` (no cash, no market value, no bank transfer PnL), `尚未获取当日成交数据` (no matched fills), `回撤自 {day} 起记录` (no drawdown window) |
 * | cash that did not reconcile | a day stored without its day summary whose worked-out cash did not match kunlun-position's cash of today (`cash_mismatch`, `transfers_mismatch`, the answer's `check`): flows that did not match leave `资金`, `总资产` and `持仓占比` empty (`部署前未记录`) on every such day of the fund, `%` stays while the transfers matched; transfers that did not match leave `%` empty as well |
 * | worked out | a figure the data and system services worked out for a day stored without its day summary (`derived`) is drawn and says so on hover |
 *
 * The figures of a day are those of {@link summaryCells}: amounts are scaled integers, the
 * percentages basis points, the recovery factor hundredths, every computation exact on
 * `bigint`.
 */
import { translate } from '@/i18n/translate'
import { centiText, drawdownShown, bpPctText, NO_FIGURE } from './drawdown'
import {
  grouped,
  ratioBp,
  SUMMARY_KEYS,
  type BoardFigures,
  type BoardToday,
  type SummaryKey,
} from './fund-board'
import { accountDaysOf, daysOf, type DayRead } from './fund-wire'
import { formatMonthDay, weekdayName } from './time'
import type { Lang, PnlAccountDaysAnswer, PnlFundDaysAnswer } from './types'

/** A figure of the trend: one of the summary's. */
export type Metric = SummaryKey

/** The trend's figures in the order of the summary. */
export const METRICS: readonly Metric[] = SUMMARY_KEYS

/** The two figures drawn large, above the others. */
export const LARGE_METRICS: readonly Metric[] = ['dayPnl', 'toDate']

/**
 * The figure drawn large right under `当日盈亏`, on the same days: the trading PnL of each day
 * (it stays among {@link HIDDEN_METRICS} for the small charts).
 */
export const UNDER_DAY_PNL: Metric = 'trading'

/** The two parts `至今盈亏` is drawn as, stacked: `累计已实现` and `未实现`. */
export const TO_DATE_PARTS = ['cumRealized', 'unrealized'] as const
export type ToDatePart = (typeof TO_DATE_PARTS)[number]

/** The figures drawn small, in the order of the summary. */
export const SMALL_METRICS: readonly Metric[] = METRICS.filter(
  (m) => !LARGE_METRICS.includes(m)
)

/**
 * The small charts left out of the trend. Their series are worked out with the others
 * ({@link chartRows}); a figure taken out of this list is drawn again in its place.
 */
export const HIDDEN_METRICS: readonly Metric[] = [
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
  'pct',
  'mdd',
  'recovery',
  'transferDay',
  'transferCum',
]

/** The fund's bank transfer PnL of the day and in total: no account's figures. */
export const BANK_METRICS: readonly Metric[] = ['transferDay', 'transferCum']

/**
 * The small charts drawn, in the order of the summary: {@link SMALL_METRICS} without
 * {@link HIDDEN_METRICS} and without `omit`.
 */
export function shownSmallMetrics(omit: readonly Metric[] = []): Metric[] {
  return SMALL_METRICS.filter(
    (m) => !HIDDEN_METRICS.includes(m) && !omit.includes(m)
  )
}

/** The figures of a day (flows): drawn as bars and added up over the days not drawn. */
export const FLOW_METRICS: readonly Metric[] = [
  'baseline',
  'unrealizedDay',
  'realizedDay',
  'charges',
  'trading',
  'dayPnl',
  'transferDay',
]

/**
 * How a figure is drawn: bars for the flows, `至今盈亏` as the stacked bars of its two parts
 * ({@link TO_DATE_PARTS}) with its total marked, a line for the other balances and the ratios.
 */
export function chartKind(m: Metric): 'bar' | 'stack' | 'line' {
  if (m === 'toDate') return 'stack'
  return FLOW_METRICS.includes(m) ? 'bar' : 'line'
}

/** The unit of a figure: an amount, basis points or hundredths (the recovery factor). */
export function metricUnit(m: Metric): 'amount' | 'bp' | 'centi' {
  if (m === 'exposure' || m === 'pct' || m === 'mdd') return 'bp'
  if (m === 'recovery') return 'centi'
  return 'amount'
}

/** The ranges of the trend; `all` draws every recorded trading day. */
export const RANGES = ['20', '60', '120', 'all'] as const
export type TrendRange = (typeof RANGES)[number]
export const DEFAULT_RANGE: TrendRange = '60'

/** A range from a stored choice; the default for anything else. */
export function rangeOf(v: string | null | undefined): TrendRange {
  return (RANGES as readonly string[]).includes(v ?? '')
    ? (v as TrendRange)
    : DEFAULT_RANGE
}

/** Why a figure is empty on a day. */
export type MissingReason = 'notRecorded' | 'fillsUnknown' | 'ddFrom'

/** A flow of a day not drawn, added to a later one. */
export type Folded = { day: number; amount: bigint }

/** The figures of a day; `null` for one not known. */
export type DayValues = Record<Metric, bigint | null>

/** One drawn day of the trend. */
export type TrendPoint = {
  day: number
  /** Today's point, from today's figures (`盘中`). */
  live: boolean
  /** Revision of the day's end-of-day rows (0 for the first). */
  revision: number
  accounts: number | null
  /** The figures, the flows of the days not drawn before it included. */
  values: DayValues
  reasons: Partial<Record<Metric, MissingReason>>
  /** Figures that leave out tracks whose figure was not known. */
  partial: Metric[]
  /** Figures worked out for a day stored without its day summary. */
  derived: Metric[]
  /** The flows of the days not drawn added to this one. */
  folded: Partial<Record<Metric, Folded[]>>
  /** `至今盈亏` and its denominator `初始资金` (`%`). */
  toDate: bigint
  /** The two parts of `至今盈亏` (`cum_realized`, `unrealized`); `null` for a part not known. */
  parts: Record<ToDatePart, bigint | null>
  deposits: bigint | null
  /** `总市值` and `总资产` (`持仓占比`). */
  marketValue: bigint | null
  equity: bigint | null
  /** The max drawdown amount and its denominator (`最大回撤`). */
  ddAmount: bigint | null
  ddCapital: bigint | null
}

// ========== Days ==========

/** The date of a `YYYYMMDD` day at UTC midnight; `null` for one that is not a date. */
function dateOf(day: number): Date | null {
  const y = Math.floor(day / 10_000)
  const m = Math.floor(day / 100) % 100
  const d = day % 100
  const date = new Date(Date.UTC(y, m - 1, d))
  return date.getUTCFullYear() === y &&
    date.getUTCMonth() === m - 1 &&
    date.getUTCDate() === d
    ? date
    : null
}

/** The day `n` calendar days after `day` (before it for a negative `n`). */
export function addCalendarDays(day: number, n: number): number {
  const d = dateOf(day)
  if (!d) return day
  d.setUTCDate(d.getUTCDate() + n)
  return (
    d.getUTCFullYear() * 10_000 + (d.getUTCMonth() + 1) * 100 + d.getUTCDate()
  )
}

/** Whether `day` is a Monday to Friday. */
export function isWeekday(day: number): boolean {
  const d = dateOf(day)
  if (!d) return false
  const w = d.getUTCDay()
  return w >= 1 && w <= 5
}

/** Whether a day is drawn: its `session`, else Monday to Friday. */
export function isTradingDay(day: number, session: boolean | null): boolean {
  return session ?? isWeekday(day)
}

/**
 * The days of `pnl.fund_days` to ask for today `today` in `range`: up to yesterday, from enough
 * calendar days back for the range's trading days (every recorded day for `all`).
 */
export function fetchRange(
  today: number,
  range: TrendRange
): { from_day?: number; to_day: number } {
  const to = addCalendarDays(today, -1)
  if (range === 'all') return { to_day: to }
  const n = Number(range)
  return {
    from_day: addCalendarDays(today, -(Math.ceil((n * 7) / 5) + 14)),
    to_day: to,
  }
}

/** `11/24`: a day as the trend names it, on the axis, in the hovers and in the notes. */
export function axisLabel(day: number): string {
  return formatMonthDay(day)
}

/** A day not drawn as its hover names it: `11/28（六）`, `11/28 (Sat)`. */
export function foldedDayText(day: number, lang: Lang): string {
  const label = axisLabel(day)
  const w = weekdayName(day, lang)
  if (w === null) return label
  return lang === 'zh-CN' ? `${label}（${w}）` : `${label} (${w})`
}

// ========== Figures of a day ==========

const EMPTY: DayValues = Object.fromEntries(
  METRICS.map((m) => [m, null])
) as DayValues

/** The figures that the `derived` parts of a day make. */
function derivedMetrics(derived: string[]): Metric[] {
  const out = new Set<Metric>()
  for (const d of derived) {
    if (d === 'market_value') {
      out.add('marketValue').add('equity').add('exposure')
    } else if (d === 'intraday') {
      out.add('unrealizedDay').add('realizedDay')
    } else if (d === 'flows') {
      out.add('cash').add('equity').add('exposure')
    } else if (d === 'transfers') {
      out.add('cash').add('equity').add('exposure').add('pct')
    }
  }
  return METRICS.filter((m) => out.has(m))
}

/** The point of an ended day, before the flows of other days are added. */
export function dayPoint(d: DayRead): TrendPoint {
  const f = d.figures
  const charges = f.fee + f.tax
  const toDate = f.cum_realized + f.unrealized
  const v: DayValues = { ...EMPTY }
  const reasons: Partial<Record<Metric, MissingReason>> = {}
  const missing = (m: Metric, r: MissingReason) => {
    v[m] = null
    reasons[m] = r
  }
  const cash = d.cash?.cash ?? null
  const deposits = d.cash?.transfers ?? null
  const marketValue = d.hasMarketValue ? f.market_value : null
  const equity =
    cash !== null && marketValue !== null ? cash + marketValue : null
  v.cash = cash
  v.marketValue = marketValue
  v.equity = equity
  v.exposure = marketValue !== null ? ratioBp(marketValue, equity) : null
  v.unrealizedPrior = f.unrealized + f.realized - f.day_net
  v.realizedPrior = f.cum_realized - f.realized
  v.baseline = f.carry
  v.unrealizedDay = d.intraday?.unrealized ?? null
  v.realizedDay = d.intraday?.realized ?? null
  v.charges = -charges
  v.trading = f.trading - charges
  v.dayPnl = f.day_net
  v.toDate = toDate
  v.pct = ratioBp(toDate, deposits)
  v.transferDay = d.transferDay
  v.transferCum = d.transferCum
  if (cash === null) {
    missing('cash', 'notRecorded')
    missing('equity', 'notRecorded')
    missing('exposure', 'notRecorded')
  }
  if (marketValue === null) {
    missing('marketValue', 'notRecorded')
    missing('equity', 'notRecorded')
    missing('exposure', 'notRecorded')
  }
  if (v.exposure === null && !reasons.exposure)
    missing('exposure', 'notRecorded')
  if (deposits === null) missing('pct', 'notRecorded')
  if (!d.intraday) {
    missing('unrealizedDay', 'fillsUnknown')
    missing('realizedDay', 'fillsUnknown')
  }
  if (d.transferDay === null) missing('transferDay', 'notRecorded')
  if (d.transferCum === null) missing('transferCum', 'notRecorded')
  const dd = d.drawdown
  let ddAmount: bigint | null = null
  let ddCapital: bigint | null = null
  if (dd && dd.sinceDay !== null && dd.base !== null && dd.mdd !== null) {
    const shown = drawdownShown(toDate - dd.base, dd.mdd, dd.capital)
    v.mdd = shown.mddBp
    v.recovery = shown.recoveryCenti
    ddAmount = dd.mdd
    ddCapital = dd.capital
    if (shown.mddBp === null) reasons.mdd = 'notRecorded'
  } else {
    missing('mdd', 'ddFrom')
    missing('recovery', 'ddFrom')
  }
  return {
    day: d.day,
    live: false,
    revision: d.revision,
    accounts: d.accounts,
    values: v,
    reasons,
    partial: d.intraday?.partial ? ['unrealizedDay', 'realizedDay'] : [],
    derived: derivedMetrics(d.derived),
    folded: {},
    toDate,
    parts: { cumRealized: f.cum_realized, unrealized: f.unrealized },
    deposits,
    marketValue,
    equity,
    ddAmount,
    ddCapital,
  }
}

/** Today's point from today's figures `fig` on trading day `day`. */
export function todayPoint(day: number, fig: BoardFigures): TrendPoint {
  const v: DayValues = { ...EMPTY }
  const reasons: Partial<Record<Metric, MissingReason>> = {}
  v.cash = fig.cash
  v.marketValue = fig.marketValue
  v.equity = fig.equity
  v.exposure = ratioBp(fig.marketValue, fig.equity)
  v.unrealizedPrior = fig.toYesterday
  v.realizedPrior = fig.priorRealized
  v.baseline = fig.baseline
  v.unrealizedDay = fig.unrealizedDay
  v.realizedDay = fig.realizedDay
  v.charges = fig.charges
  v.trading = fig.trading
  v.dayPnl = fig.dayPnl
  v.toDate = fig.toDate
  v.pct = ratioBp(fig.toDate, fig.deposits)
  v.mdd = fig.drawdown?.mddBp ?? null
  v.recovery = fig.drawdown?.recoveryCenti ?? null
  v.transferDay = fig.transfer?.day ?? null
  v.transferCum = fig.transfer?.cum ?? null
  for (const m of METRICS) {
    if (v[m] === null) {
      reasons[m] = m === 'mdd' || m === 'recovery' ? 'ddFrom' : 'notRecorded'
    }
  }
  const partial: Metric[] = []
  if (fig.baselinePartial) partial.push('baseline', 'dayPnl')
  if (fig.splitPartial) partial.push('unrealizedDay', 'realizedDay')
  return {
    day,
    live: true,
    revision: 0,
    accounts: fig.accounts,
    values: v,
    reasons,
    partial,
    derived: [],
    folded: {},
    toDate: fig.toDate,
    parts: { cumRealized: fig.cumRealized, unrealized: fig.unrealized },
    deposits: fig.deposits,
    marketValue: fig.marketValue,
    equity: fig.equity,
    ddAmount: fig.window?.mdd ?? null,
    ddCapital: fig.window?.capital ?? null,
  }
}

/** Today's figures for the trend: its trading day, whether it is a trading day, its figures. */
export type TodayInput = {
  day: number
  session: boolean | null
  figures: BoardFigures
}

/** Today's input of a board for the trend; `null` without a trading day or without PnL yet. */
export function liveDay(
  today: BoardToday | null | undefined
): TodayInput | null {
  if (!today || today.tradingDay === null || today.empty) return null
  return {
    day: today.tradingDay,
    session: today.session,
    figures: today.figures,
  }
}

/**
 * The drawn points of the days of `answer` (`pnl.fund_days`, every calendar day, each read with
 * the answer's `check`) and `today`, oldest first: the trading days only, the flows of the other
 * days added to the next trading day drawn. Today is drawn when it is a trading day after the
 * last ended day.
 */
export function trendPoints(
  answer: Pick<PnlFundDaysAnswer, 'days' | 'check'> | null | undefined,
  today?: TodayInput | null
): TrendPoint[] {
  return drawnPoints(daysOf(answer), today)
}

/**
 * The drawn points of an account's days (`pnl.account_days`, read by {@link accountDaysOf}: no
 * bank transfer PnL) and `today`, by the rules of {@link trendPoints}.
 */
export function accountTrendPoints(
  answer: Pick<PnlAccountDaysAnswer, 'days' | 'check'> | null | undefined,
  today?: TodayInput | null
): TrendPoint[] {
  return drawnPoints(accountDaysOf(answer), today)
}

/** The drawn points of the days `read` and `today` ({@link trendPoints}). */
function drawnPoints(
  read: DayRead[],
  today: TodayInput | null | undefined
): TrendPoint[] {
  const byDay = new Map<number, DayRead>()
  for (const d of read) {
    const held = byDay.get(d.day)
    if (!held || d.revision >= held.revision) byDay.set(d.day, d)
  }
  const ordered = [...byDay.values()].sort((a, b) => a.day - b.day)
  const out: TrendPoint[] = []
  let pending: Partial<Record<Metric, Folded[]>> = {}
  const take = (p: TrendPoint) => {
    for (const m of FLOW_METRICS) {
      const add = pending[m]
      if (!add || add.length === 0) continue
      p.folded[m] = add
      const v = p.values[m]
      if (v !== null) {
        p.values[m] = add.reduce((n, f) => n + f.amount, v)
      }
    }
    pending = {}
    out.push(p)
  }
  for (const d of ordered) {
    const p = dayPoint(d)
    if (isTradingDay(d.day, d.session)) {
      take(p)
      continue
    }
    for (const m of FLOW_METRICS) {
      const v = p.values[m]
      if (v !== null && v !== 0n) {
        pending[m] = [...(pending[m] ?? []), { day: d.day, amount: v }]
      }
    }
  }
  const last = ordered.length > 0 ? ordered[ordered.length - 1].day : 0
  if (today && today.day > last && isTradingDay(today.day, today.session)) {
    take(todayPoint(today.day, today.figures))
  }
  return out
}

/** The points of `range`: the last ones, today's included. */
export function inRange(points: TrendPoint[], range: TrendRange): TrendPoint[] {
  if (range === 'all') return points
  const n = Number(range)
  return points.length > n ? points.slice(points.length - n) : points
}

/** The first drawn day whose figures were all stored (none worked out); `null` without one. */
export function recordedFrom(points: TrendPoint[]): number | null {
  return points.find((p) => p.live || p.derived.length === 0)?.day ?? null
}

/** The first drawn day with a drawdown window; `null` without one. */
export function drawdownFrom(points: TrendPoint[]): number | null {
  return (
    points.find((p) => p.values.mdd !== null || p.values.recovery !== null)
      ?.day ?? null
  )
}

// ========== Texts ==========

/** A figure as the summary shows it (`1,200,000.00`, `1.43%`, `12.57`). */
export function valueText(m: Metric, v: bigint, ccy = 'CNY'): string {
  const unit = metricUnit(m)
  if (unit === 'bp') return bpPctText(v)
  if (unit === 'centi') return centiText(v)
  return grouped(v, ccy)
}

/** An amount drawn in hundredths of a basis point of its denominator. */
const PCT_STEPS = 1_000_000n

/**
 * Amount `v` as a percentage of `deposits` (`初始资金`), to the hundredth of a basis point;
 * `null` without deposits.
 */
export function percentOf(v: bigint, deposits: bigint | null): number | null {
  if (deposits === null || deposits <= 0n) return null
  return Number((v * PCT_STEPS) / deposits) / 10_000
}

/**
 * A figure as a number for the chart: an amount as a percentage of `deposits` (that day's
 * `初始资金`), a ratio in percent, the recovery factor as it is.
 */
export function chartNumber(
  m: Metric,
  v: bigint | null,
  deposits: bigint | null
): number | null {
  if (v === null) return null
  if (metricUnit(m) === 'amount') return percentOf(v, deposits)
  return Number(v) / 100
}

/**
 * One drawn day as the charts take it: the day, its axis label, today's mark, every figure and
 * the two parts of `至今盈亏`, the amounts as percentages of that day's `初始资金`.
 */
export type ChartRow = {
  day: number
  label: string
  live: boolean
} & Partial<Record<Metric | ToDatePart, number | null>>

/** The rows of the charts, one per point; every chart takes the same rows, so they hover alike. */
export function chartRows(points: TrendPoint[]): ChartRow[] {
  return points.map((p) => {
    const row: ChartRow = { day: p.day, label: axisLabel(p.day), live: p.live }
    for (const m of METRICS) row[m] = chartNumber(m, p.values[m], p.deposits)
    for (const part of TO_DATE_PARTS) {
      row[part] = chartNumber('toDate', p.parts[part], p.deposits)
    }
    return row
  })
}

/** The label of a part of `至今盈亏`. */
export const PART_TEXT: Record<
  ToDatePart,
  'trend.partRealized' | 'trend.partUnrealized'
> = {
  cumRealized: 'trend.partRealized',
  unrealized: 'trend.partUnrealized',
}

/** The reason a figure is empty, in `lang`. */
export function reasonText(
  r: MissingReason,
  lang: Lang,
  days: { ddFrom: number | null }
): string {
  if (r === 'fillsUnknown') return translate(lang, 'board.legsUnknown')
  if (r === 'ddFrom') {
    return days.ddFrom !== null
      ? translate(lang, 'trend.ddFrom', { day: axisLabel(days.ddFrom) })
      : translate(lang, 'trend.notRecorded')
  }
  return translate(lang, 'trend.notRecorded')
}

/**
 * The hover lines of figure `m` on point `p`: the day (`盘中` for today, the revision when not the
 * first), the figure or why it is empty (`至今盈亏` named, then its two parts, `累计已实现 …` and
 * `未实现 …`), an amount as its percentage of that day's `初始资金` with the amount
 * (`1.43% (112,600.00)`) and then that `初始资金`, the figures of a ratio over that day's
 * denominator, the flows of the days not drawn it includes, and notes on partial and worked-out
 * figures.
 */
export function pointHover(
  p: TrendPoint,
  m: Metric,
  lang: Lang,
  ccy = 'CNY',
  days: { ddFrom: number | null } = { ddFrom: null }
): string[] {
  const t = (
    k: Parameters<typeof translate>[1],
    v?: Record<string, string | number>
  ) => translate(lang, k, v)
  const head = [axisLabel(p.day)]
  if (p.live) head.push(t('trend.live'))
  if (p.revision > 0) head.push(t('trend.revision', { n: p.revision }))
  const lines = [head.join(' · ')]
  const v = p.values[m]
  const amountText = (a: bigint) => {
    const bp = ratioBp(a, p.deposits)
    return bp === null
      ? grouped(a, ccy)
      : `${bpPctText(bp)} (${grouped(a, ccy)})`
  }
  const depositsLine = () =>
    p.deposits !== null && p.deposits > 0n
      ? t('trend.deposits', { amount: grouped(p.deposits, ccy) })
      : t('trend.noDeposits')
  if (v === null) {
    lines.push(reasonText(p.reasons[m] ?? 'notRecorded', lang, days))
  } else if (m === 'toDate') {
    lines.push(`${t('board.toDate')} ${amountText(v)}`)
    for (const part of TO_DATE_PARTS) {
      const pv = p.parts[part]
      lines.push(
        `${t(PART_TEXT[part])} ${pv === null ? NO_FIGURE : amountText(pv)}`
      )
    }
    lines.push(depositsLine())
  } else if (metricUnit(m) === 'amount') {
    lines.push(amountText(v), depositsLine())
  } else {
    lines.push(valueText(m, v, ccy))
    if (m === 'pct' && p.deposits !== null) {
      lines.push(
        `${grouped(p.toDate, ccy)} ÷ ${grouped(p.deposits, ccy)} = ${bpPctText(v)}`
      )
    } else if (m === 'mdd' && p.ddAmount !== null && p.ddCapital !== null) {
      lines.push(
        `${t('board.ddFall')} ${grouped(p.ddAmount, ccy)} ÷ ${grouped(p.ddCapital, ccy)} = ${bpPctText(v)}`
      )
    } else if (
      m === 'exposure' &&
      p.marketValue !== null &&
      p.equity !== null
    ) {
      lines.push(
        `${grouped(p.marketValue, ccy)} ÷ ${grouped(p.equity, ccy)} = ${bpPctText(v)}`
      )
    }
  }
  for (const f of p.folded[m] ?? []) {
    lines.push(
      t('trend.folded', {
        day: foldedDayText(f.day, lang),
        amount: grouped(f.amount, ccy),
      })
    )
  }
  if (p.partial.includes(m)) lines.push(t('board.partial'))
  if (p.derived.includes(m) && v !== null) lines.push(t('trend.derived'))
  return lines
}
