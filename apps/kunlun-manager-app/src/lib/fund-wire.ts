/**
 * Readers of the answers behind the fund dashboard (`pnl.fund_board`, `pnl.fund_days`) and the
 * account PnL page's board (`pnl.account_detail`, `pnl.account_days`): every field the boards
 * read from them is read here, as exact scaled amounts.
 *
 * Amounts are decimal strings in whole currency units (a JSON integer is taken as whole units
 * too) and are read as integers scaled by `10^AMOUNT_SCALE`, the precision of kunlun-common's
 * `Amount`. A price is read per unit at the same scale, digits beyond it cut off, as
 * kunlun-common's `Amount::per_unit` does. Text that is not a number reads as `null`.
 *
 * | Answer | Fields read |
 * |---|---|
 * | `pnl.fund_board` | `as_of_us`, `trading_days`, `session` (`{market: bool}`), `fund[]`, `cash[]` (`ccy`, `accounts`, `transfers`, `flows`, `cash`), `symbols[]` |
 * | `pnl.account_detail` | `as_of_us`, `trading_days`, `account[]`, `cash[]` (`ccy`, `transfers`, `flows`, `cash`), `symbols[]` |
 * | fund row, account row | the PnL figures (flat on the row), `market`, `ccy`, `trading_day`, `accounts`, `cash` (`transfers`, `flows`, `cash`), `intraday_sum` (`realized`, `unrealized`, `partial`), `session`, the drawdown fields (`dd_since_day`, `dd_base`, `dd_peak`, `mdd`, `mdd_capital`), `transfer_pnl` (`day`, `cum`; fund rows) |
 * | symbol row | the PnL figures, `full_account`, `market`, `ccy`, `symbol`, `trade_class`, `q_open`, `qty`, `cost`, `avg_cost`, `mark`, `prev_close`, `mark_ts_us`, `intraday` (`round_qty`, `round_buy_amt`, `round_sell_amt`, `open_qty`, `open_cost`), `lc`, `lc_qty`, `lc_amt`, `lc_fee`, `lc_tax`, `round_since_day`, `ended_lc`, `ended_qty`, the drawdown fields, `ended_mdd` |
 * | `pnl.fund_days`, `pnl.account_days` | `days[]`, `check` (`flows_match`, `transfers_match`) |
 * | day | `trading_day`, `session`, `session_source`, `revision`, `accounts`, `figures` (the twelve PnL figures), `intraday` (`realized`, `unrealized`, `partial`), `cash` (`transfers`, `flows`, `cash`), `drawdown` (`since_day`, `base`, `peak`, `mdd`, `capital`), `transfer_pnl` (`day`, `cum`; days of a fund), `derived` |
 *
 * A field the server leaves out reads as not known, as does `null`. The cash of a day worked out
 * from the fills and the ledger is used only as far as it reconciled with kunlun-position's cash
 * of today ({@link dayOf}): flows that did not reconcile leave the day's `flows` and `cash` not
 * known, transfers that did not leave its `transfers` and `cash` not known.
 */
import { errorCode } from './errors'
import { AMOUNT_SCALE, parseScaled } from './risk'
import type {
  AccountDaysParams,
  AccountDetailParams,
  FundBoardParams,
  FundDayRow,
  FundDaysCheck,
  FundDaysParams,
  IntradayFigures,
  Market,
  PnlAccountDaysAnswer,
  PnlFigures,
  PnlFundDaysAnswer,
  PnlRow,
} from './types'

/** The operation of a fund's PnL of today. */
export const FUND_BOARD_OP = 'pnl.fund_board'

/** The operation of a fund's ended days. */
export const FUND_DAYS_OP = 'pnl.fund_days'

/** The operation of an account's PnL of today: its rows, its symbol rows, its lots and its cash. */
export const ACCOUNT_DETAIL_OP = 'pnl.account_detail'

/** The operation of an account's ended days. */
export const ACCOUNT_DAYS_OP = 'pnl.account_days'

/** The currency of a market's tab: CNY for A-shares. */
export const MARKET_CCY: Record<string, string> = { cna: 'CNY' }

/**
 * The parameters of `pnl.fund_board` (kunlun-common `PnlFundBoard`): the fund, the market, the
 * tab's currency, and `all_symbols: true` for every track of the fund (left out for the active
 * tracks only).
 */
export function boardParams(
  fund: string,
  market: Market,
  allSymbols: boolean
): FundBoardParams {
  const p: FundBoardParams = { fund, market }
  const ccy = MARKET_CCY[market]
  if (ccy) p.ccy = ccy
  if (allSymbols) p.all_symbols = true
  return p
}

/**
 * The parameters of `pnl.fund_days` (kunlun-common `PnlFundDays`): the fund, the market, the tab's
 * currency and the days asked for (`from_day` left out for the longest range kunlun-system
 * reads).
 */
export function daysParams(
  fund: string,
  market: Market,
  days: { from_day?: number; to_day: number }
): FundDaysParams {
  const p: FundDaysParams = { fund, market }
  const ccy = MARKET_CCY[market]
  if (ccy) p.ccy = ccy
  if (days.from_day !== undefined) p.from_day = days.from_day
  p.to_day = days.to_day
  return p
}

/**
 * The parameters of `pnl.account_days` (kunlun-common `PnlAccountDays`): those of
 * {@link daysParams} with the account in place of the fund.
 */
export function accountDaysParams(
  fullAccount: string,
  market: Market,
  days: { from_day?: number; to_day: number }
): AccountDaysParams {
  const p: AccountDaysParams = { full_account: fullAccount, market }
  const ccy = MARKET_CCY[market]
  if (ccy) p.ccy = ccy
  if (days.from_day !== undefined) p.from_day = days.from_day
  p.to_day = days.to_day
  return p
}

/**
 * The parameters of `pnl.account_detail` (kunlun-common `PnlAccountDetail`) that read an
 * account's rows of one market tab: the account, the market and the tab's currency.
 */
export function accountDetailParams(
  fullAccount: string,
  market: Market
): AccountDetailParams {
  const p: AccountDetailParams = { full_account: fullAccount, market }
  const ccy = MARKET_CCY[market]
  if (ccy) p.ccy = ccy
  return p
}

/**
 * Whether a `pnl.account_detail` read with the filter `f` (`''` for all) holds the rows of the
 * market tab `market`: its market and its currency both let them through.
 */
export function detailHoldsTab(
  f: { market: string; ccy: string },
  market: Market
): boolean {
  const ccy = MARKET_CCY[market] ?? ''
  return (
    (f.market === '' || f.market === market) && (f.ccy === '' || f.ccy === ccy)
  )
}

/**
 * Whether a read failed because the kunlun-system answering does not know the operation: E4004
 * without the reason `not_available`. A kunlun-system that knows the operation answers E4004
 * `not_available` while it cannot serve it (`pnl.fund_board` and `pnl.account_detail` without
 * `[position_query]`, `pnl.fund_days` and `pnl.account_days` while kunlun-data cannot read the
 * days).
 */
export function isOpNotServed(error: unknown): boolean {
  if (errorCode(error) !== 4004) return false
  const e = error as { error?: { reason?: string | null } | null } | null
  return e?.error?.reason !== 'not_available'
}

/** What the fund dashboard shows for the errors of its two reads ({@link boardErrors}). */
export type BoardErrors = {
  /** The card layout under `服务器尚未提供基金每日盈亏`; the days are not asked. */
  fallback: boolean
  /** The error shown over today's summary and the symbol table. */
  today: unknown
  /** `服务器尚未提供每日走势` in place of the trend. */
  trendNotServed: boolean
  /** The error shown in the trend. */
  trend: unknown
}

/**
 * The blocks the errors of `pnl.fund_board` (`board`) and `pnl.fund_days` (`days`) reach:
 *
 * | Error | Shown |
 * |---|---|
 * | `pnl.fund_board` not known to kunlun-system (E4004 without `not_available`) | the card layout under a notice |
 * | `pnl.fund_days` not known to it | today's summary and the table; a notice in place of the trend |
 * | any other error of `pnl.fund_board` (E6102 while kunlun-position does not answer, E4004 `not_available`, E2300) | over today's summary and the table; the trend as it is |
 * | any other error of `pnl.fund_days` (E6100 while kunlun-data does not answer, E4004 `not_available` while it cannot read the days, E4005) | in the trend; today's summary and the table as they are |
 *
 * The retriable ones (E6100, E6102) are asked again by the query layer meanwhile.
 */
export function boardErrors(board: unknown, days: unknown): BoardErrors {
  if (isOpNotServed(board)) {
    return { fallback: true, today: null, trendNotServed: false, trend: null }
  }
  return { fallback: false, today: board ?? null, ...daysErrors(days) }
}

/**
 * What the trend shows for an error of its days (`pnl.fund_days`, `pnl.account_days`): a notice
 * in place of the trend when kunlun-system does not know the operation, the error in the trend
 * otherwise.
 */
export function daysErrors(
  days: unknown
): Pick<BoardErrors, 'trendNotServed' | 'trend'> {
  const trendNotServed = isOpNotServed(days)
  return { trendNotServed, trend: trendNotServed ? null : (days ?? null) }
}

/** One unit (`1`) as a scaled amount. */
export const ONE = 10n ** BigInt(AMOUNT_SCALE)

const DECIMAL = /^([+-])?(\d+)(?:\.(\d+))?$/

/** A decimal amount (a string, or a JSON integer of whole units) as a scaled integer. */
export function amountOf(v: unknown): bigint | null {
  if (typeof v === 'number') {
    return Number.isSafeInteger(v) ? BigInt(v) * ONE : null
  }
  if (typeof v !== 'string') return null
  return parseScaled(v, AMOUNT_SCALE)
}

/** A price per unit as a scaled amount; digits beyond the scale are cut off. */
export function perUnitOf(v: unknown): bigint | null {
  if (typeof v === 'number') return amountOf(v)
  if (typeof v !== 'string') return null
  const m = DECIMAL.exec(v.trim())
  if (!m) return null
  const frac = (m[3] ?? '').slice(0, AMOUNT_SCALE).padEnd(AMOUNT_SCALE, '0')
  const units = BigInt(m[2] + frac)
  return m[1] === '-' ? -units : units
}

/** A whole number (a quantity, a count, a day), or `null`. */
export function intOf(v: unknown): number | null {
  return typeof v === 'number' && Number.isSafeInteger(v) ? v : null
}

/** A text field, or `null`. */
export function textOf(v: unknown): string | null {
  return typeof v === 'string' && v !== '' ? v : null
}

/** The PnL figures of a row or a day, scaled; a figure missing reads as 0. */
export type Figures = Record<keyof PnlFigures, bigint>

const FIGURE_KEYS: (keyof PnlFigures)[] = [
  'carry',
  'trading',
  'day_pnl',
  'fee',
  'tax',
  'day_net',
  'realized',
  'unrealized',
  'market_value',
  'cum_realized',
  'cum_fee',
  'cum_tax',
]

/** The figures of `src` (a PnL row or the `figures` of a day); a missing one is 0. */
export function figuresOf(
  src: Partial<Record<keyof PnlFigures, unknown>> | null | undefined
): Figures {
  const out = {} as Figures
  for (const k of FIGURE_KEYS) out[k] = amountOf(src?.[k]) ?? 0n
  return out
}

/** Whether `src` carries the figure `key` as a number. */
export function hasFigure(
  src: Partial<Record<keyof PnlFigures, unknown>> | null | undefined,
  key: keyof PnlFigures
): boolean {
  return amountOf(src?.[key]) !== null
}

/** A cash record read: `null` for a part that is not known. */
export type CashRead = {
  transfers: bigint | null
  flows: bigint | null
  cash: bigint | null
  accounts: number | null
}

/**
 * The parts of a cash record on the wire: a fund row's `cash` (`CashSums`), a cash row of
 * `pnl.fund_board` (`FundCashRow`, with `accounts`) or a day's `cash` (`DayCash`, parts `null`
 * when not known).
 */
export type CashParts = {
  transfers?: string | null
  flows?: string | null
  cash?: string | null
  accounts?: number
}

/** A cash record; `null` without one. */
export function cashOf(c: CashParts | null | undefined): CashRead | null {
  if (!c || typeof c !== 'object') return null
  return {
    transfers: amountOf(c.transfers),
    flows: amountOf(c.flows),
    cash: amountOf(c.cash),
    accounts: intOf(c.accounts),
  }
}

/** The matched fills of a symbol row (`intraday`); `null` when the row does not carry them. */
export function intradayOf(row: PnlRow): IntradayFigures | null {
  const v = row.intraday as Partial<IntradayFigures> | null | undefined
  if (!v || typeof v !== 'object') return null
  const roundQty = intOf(v.round_qty)
  const openQty = intOf(v.open_qty)
  if (
    roundQty === null ||
    openQty === null ||
    amountOf(v.round_buy_amt) === null ||
    amountOf(v.round_sell_amt) === null ||
    amountOf(v.open_cost) === null
  ) {
    return null
  }
  return {
    round_qty: roundQty,
    round_buy_amt: String(v.round_buy_amt),
    round_sell_amt: String(v.round_sell_amt),
    open_qty: openQty,
    open_cost: String(v.open_cost),
  }
}

/** Today realized and unrealized added up, and whether a traded track left them out. */
export type IntradayRead = {
  realized: bigint
  unrealized: bigint
  partial: boolean
}

/**
 * A sum of matched fills (`intraday_sum` of a fund row, `intraday` of a day: `realized`,
 * `unrealized`, `partial`); `null` without it or without either amount.
 */
export function intradaySumOf(v: unknown): IntradayRead | null {
  if (!v || typeof v !== 'object') return null
  const s = v as Record<string, unknown>
  const realized = amountOf(s.realized)
  const unrealized = amountOf(s.unrealized)
  if (realized === null || unrealized === null) return null
  return { realized, unrealized, partial: s.partial === true }
}

/** A row's symbol fields: market, code and trade class (0 cash, 1 margin buy, 2 short sale). */
export type TrackKey = { market: string; symbol: string; tradeClass: number }

/** The track of a symbol row. */
export function trackOf(row: PnlRow): TrackKey {
  return {
    market: row.market,
    symbol: textOf(row.symbol) ?? row.node_key,
    tradeClass: intOf(row.trade_class) ?? 0,
  }
}

/** The fields of a symbol row the fund's symbol table reads, scaled. */
export type SymbolRead = {
  account: string
  qOpen: number
  qty: number
  /** Cost of the lots held (FIFO, fees and taxes included). */
  cost: bigint
  /** The established cost per unit, as the server reports it. */
  avgCost: string | null
  /** The server's price: the mark, else the previous close; `null` without either. */
  price: string | null
  /** The server's price per unit; 0 without one. */
  priceUnit: bigint
  prevClose: string | null
  markTsUs: number | null
  lcQty: number
  lcAmt: bigint | null
  lcFee: bigint
  lcTax: bigint
  lc: string | null
  roundSinceDay: number | null
  endedLc: string | null
  endedQty: number
}

/** The symbol fields of `row`. */
export function symbolOf(row: PnlRow): SymbolRead {
  const mark = textOf(row.mark)
  const prevClose = textOf(row.prev_close)
  const price = mark ?? prevClose
  return {
    account: textOf(row.full_account) ?? row.node_key,
    qOpen: intOf(row.q_open) ?? 0,
    qty: intOf(row.qty) ?? 0,
    cost: amountOf(row.cost) ?? 0n,
    avgCost: textOf(row.avg_cost),
    price,
    priceUnit: perUnitOf(price) ?? 0n,
    prevClose,
    markTsUs: intOf(row.mark_ts_us),
    lcQty: intOf(row.lc_qty) ?? 0,
    lcAmt: amountOf(row.lc_amt),
    lcFee: amountOf(row.lc_fee) ?? 0n,
    lcTax: amountOf(row.lc_tax) ?? 0n,
    lc: textOf(row.lc),
    roundSinceDay: intOf(row.round_since_day),
    endedLc: textOf(row.ended_lc),
    endedQty: intOf(row.ended_qty) ?? 0,
  }
}

/** The row of `market` and `ccy` among `rows`. */
export function rowOf(
  rows: PnlRow[] | null | undefined,
  market: string,
  ccy: string
): PnlRow | undefined {
  return (rows ?? []).find((r) => r.market === market && r.ccy === ccy)
}

/**
 * The cash of a fund or an account in `ccy`: its row's own (`cash`), else the answer's cash row
 * of that currency (`cash[]` of `pnl.fund_board`, of `pnl.account_detail`); `null` without
 * either.
 */
export function boardCash(
  a: { cash?: readonly (CashParts & { ccy: string })[] } | null | undefined,
  row: PnlRow | undefined,
  ccy: string
): CashRead | null {
  const own = cashOf(row?.cash)
  if (own) return own
  return cashOf((a?.cash ?? []).find((c) => c.ccy === ccy))
}

/**
 * Whether today is a trading day of `market`: the answer's `session` (`pnl.fund_board`), else
 * the row's (a fund row, an account row); `null` when neither says.
 */
export function boardSession(
  a: { session?: Record<string, boolean> } | null | undefined,
  fundRow: PnlRow | undefined,
  market: string
): boolean | null {
  const s = a?.session?.[market]
  if (typeof s === 'boolean') return s
  return typeof fundRow?.session === 'boolean' ? fundRow.session : null
}

/** The trading day of `market` on an answer, or `null`. */
export function tradingDayOf(
  a: { trading_days?: Record<string, number | null> } | null | undefined,
  market: string
): number | null {
  return intOf(a?.trading_days?.[market])
}

/** The parts of a day of `pnl.fund_days` the trend reads. */
export type DayRead = {
  day: number
  session: boolean | null
  sessionSource: string | null
  revision: number
  accounts: number | null
  figures: Figures
  /** Whether `figures` carries `market_value`; without it the day's market value is not known. */
  hasMarketValue: boolean
  intraday: IntradayRead | null
  cash: CashRead | null
  drawdown: {
    sinceDay: number | null
    base: bigint | null
    peak: bigint | null
    mdd: bigint | null
    capital: bigint | null
  } | null
  transferDay: bigint | null
  transferCum: bigint | null
  derived: string[]
}

/** The drawdown window of a day (`drawdown`); `null` without one. */
function dayDrawdown(d: FundDayRow): DayRead['drawdown'] {
  const dd = d.drawdown
  if (!dd || typeof dd !== 'object') return null
  return {
    sinceDay: intOf(dd.since_day),
    base: amountOf(dd.base),
    peak: amountOf(dd.peak),
    mdd: amountOf(dd.mdd),
    capital: amountOf(dd.capital),
  }
}

/** The answer's reconciliation of the worked-out cash, as far as it says something. */
export type CashCheck = Pick<FundDaysCheck, 'flows_match' | 'transfers_match'>

/**
 * The cash of a day as far as it may be shown: a day's `cash_mismatch` and worked-out `flows`
 * under a `check` whose flows did not match leave `flows` and `cash` not known; a day's
 * `transfers_mismatch` and worked-out `transfers` under a `check` whose transfers did not match
 * leave `transfers` and `cash` not known. One account that did not reconcile so empties the cash
 * of every worked-out day of the fund, while the percentage over the transfers stays as long as
 * the transfers reconciled.
 */
function dayCash(
  d: FundDayRow,
  derived: string[],
  check: CashCheck | null | undefined
): CashRead | null {
  const read = cashOf(d.cash)
  if (!read) return null
  const flowsOff =
    derived.includes('cash_mismatch') ||
    (derived.includes('flows') && check?.flows_match === false)
  const transfersOff =
    derived.includes('transfers_mismatch') ||
    (derived.includes('transfers') && check?.transfers_match === false)
  return {
    ...read,
    flows: flowsOff ? null : read.flows,
    transfers: transfersOff ? null : read.transfers,
    cash: flowsOff || transfersOff ? null : read.cash,
  }
}

/** A day of `pnl.fund_days`, its cash as far as it reconciled under the answer's `check`. */
export function dayOf(d: FundDayRow, check?: CashCheck | null): DayRead {
  const tp = d.transfer_pnl
  const figures = d.figures && typeof d.figures === 'object' ? d.figures : null
  const derived = Array.isArray(d.derived)
    ? d.derived.filter((x) => typeof x === 'string')
    : []
  return {
    day: d.trading_day,
    session: typeof d.session === 'boolean' ? d.session : null,
    sessionSource: textOf(d.session_source),
    revision: intOf(d.revision) ?? 0,
    accounts: intOf(d.accounts),
    figures: figuresOf(figures),
    hasMarketValue: hasFigure(figures, 'market_value'),
    intraday: intradaySumOf(d.intraday),
    cash: dayCash(d, derived, check),
    drawdown: dayDrawdown(d),
    transferDay: tp ? amountOf(tp.day) : null,
    transferCum: tp ? amountOf(tp.cum) : null,
    derived,
  }
}

/** The days of a `pnl.fund_days` answer, each read with the answer's `check` ({@link dayOf}). */
export function daysOf(
  a: Pick<PnlFundDaysAnswer, 'days' | 'check'> | null | undefined
): DayRead[] {
  return (a?.days ?? [])
    .filter((d) => d && typeof d.trading_day === 'number')
    .map((d) => dayOf(d, a?.check))
}

/**
 * The days of a `pnl.account_days` answer, read as {@link daysOf} reads a fund's, each with the
 * answer's `check` of the account; an account has no bank transfer PnL, so none is read.
 */
export function accountDaysOf(
  a: Pick<PnlAccountDaysAnswer, 'days' | 'check'> | null | undefined
): DayRead[] {
  return daysOf(a).map((d) => ({ ...d, transferDay: null, transferCum: null }))
}
