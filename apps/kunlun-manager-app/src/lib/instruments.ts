/**
 * The A-share instrument master (商品档) as the window uses it: kunlun-quote fetches it every
 * trading day before the open and kunlun-system reads it from kunlun-data (`instrument.days`,
 * `instrument.list`). The window only reads it; a fetch is started on the quote host.
 *
 * | Need | Rule |
 * |---|---|
 * | label | `名称 (代码)` (`贵州茅台 (600519)`), the name exactly as the exchange gives it; the code alone without a name (not in the master, the master not loaded, FX) |
 * | today | the newest stored day and its state against today in Asia/Shanghai: ready, not started, pending, failed, not a trading day |
 * | schedule | read at sign-in; again at 08:10 (Asia/Shanghai) every day the window stays open; every 2 minutes from 08:10 to 15:00 while today's master is not started or pending; a failed day or a day without trading is not asked again by itself |
 * | master | the newest ready day, read whole: pages of 2,000 rows held to the first page's day and revision; a changed revision or a row count other than the total starts over once |
 * | search | a code prefix when the text is digits, otherwise a substring of the name (full-width letters and spaces folded); no pinyin |
 *
 * Asia/Shanghai has no daylight saving time, so its days are 1,440 minutes long and 08:10 is
 * always 490 minutes after local midnight.
 */
import {
  isMessageKey,
  translate,
  type MessageKey,
  type Vars,
} from '@/i18n/translate'
import { formatDecimal } from './money'
import { shanghaiNow } from './tasks'
import type {
  InstrumentDay,
  InstrumentDayStatus,
  InstrumentListView,
  InstrumentPhase,
  InstrumentsResult,
  InstrumentView,
  Lang,
} from './types'

/** Rows per `instrument.list` page (the largest the operation takes). */
export const INSTRUMENT_PAGE_LIMIT = 2000
/** Most pages one reading of a day asks for. */
export const INSTRUMENT_MAX_PAGES = 64
/** Minute of the day (Asia/Shanghai) the window reads the master again: 08:10. */
export const INSTRUMENT_READ_MINUTE = 8 * 60 + 10
/** Minute of the day (Asia/Shanghai) after which today's master is not asked for again: 15:00. */
export const INSTRUMENT_RETRY_UNTIL_MINUTE = 15 * 60
/** Interval of the reads while today's master is not ready. */
export const INSTRUMENT_RETRY_MS = 2 * 60 * 1000
/** The market of the instrument master. */
export const INSTRUMENT_MARKET = 'cna'

const MINUTE_MS = 60_000
const DAY_MINUTES = 24 * 60

// ========== Codes ==========

/** Board names in code order (1–5). */
export const BOARD_NAMES = [
  'sse_main',
  'star',
  'szse_main',
  'chinext',
  'bse',
] as const
export type BoardName = (typeof BOARD_NAMES)[number]

/** Instrument states in code order (1–3). */
export const STATUS_NAMES = ['normal', 'suspended', 'pending'] as const
export type InstrumentStatusName = (typeof STATUS_NAMES)[number]

/** Limit sources in code order (1–2). */
export const LIMIT_SOURCE_NAMES = ['computed', 'source'] as const
export type LimitSourceName = (typeof LIMIT_SOURCE_NAMES)[number]

/** Flags in bit order (bit 0–8). */
export const FLAG_NAMES = [
  'risk_warning',
  'delisting_risk',
  'delisting_period',
  'new_listing',
  'ex_dividend',
  'ex_rights',
  'unprofitable',
  'weighted_voting',
  'no_limit',
] as const
export type FlagName = (typeof FLAG_NAMES)[number]

function byCode<T>(
  names: readonly T[],
  code: number | null | undefined
): T | null {
  if (code === null || code === undefined || !Number.isInteger(code))
    return null
  return names[code - 1] ?? null
}

/** The board of a board code; `null` for an unknown code. */
export function boardName(code: number | null | undefined): BoardName | null {
  return byCode(BOARD_NAMES, code)
}

/** The state of a status code; `null` for an unknown code. */
export function statusName(
  code: number | null | undefined
): InstrumentStatusName | null {
  return byCode(STATUS_NAMES, code)
}

/** The source of a limit source code; `null` for an unknown code. */
export function limitSourceName(
  code: number | null | undefined
): LimitSourceName | null {
  return byCode(LIMIT_SOURCE_NAMES, code)
}

/**
 * The flags set in `bits`, in bit order. ST is left out when *ST is set (the stronger warning
 * names the same risk); unknown bits are ignored.
 */
export function flagNames(bits: number | null | undefined): FlagName[] {
  const b = bits ?? 0
  const set = FLAG_NAMES.filter((_, i) => (b & (1 << i)) !== 0)
  return set.includes('delisting_risk')
    ? set.filter((f) => f !== 'risk_warning')
    : set
}

/** Whether a flag warns about the instrument (ST, *ST, delisting period). */
export function isWarningFlag(flag: FlagName): boolean {
  return (
    flag === 'risk_warning' ||
    flag === 'delisting_risk' ||
    flag === 'delisting_period'
  )
}

// ========== Texts ==========

/** Literal values with texts under `instrument.<group>.<value>`. */
export type InstrumentTextGroup =
  | 'board'
  | 'status'
  | 'limitSource'
  | 'dayStatus'
  | 'phase'
  | 'today'
  | 'flag'
  | 'source'

/** The text key of a literal; `undefined` for a value without a text. */
export function instrumentKey(
  group: InstrumentTextGroup,
  value: string | null | undefined
): MessageKey | undefined {
  if (!value) return undefined
  const key = `instrument.${group}.${value}`
  return isMessageKey(key) ? key : undefined
}

/** A literal as shown: its text, the value itself without one, `—` when absent. */
export function instrumentText(
  lang: Lang,
  group: InstrumentTextGroup,
  value: string | null | undefined,
  vars?: Vars
): string {
  if (!value) return '—'
  const key = instrumentKey(group, value)
  return key ? translate(lang, key, vars) : value
}

/** The texts of the flags set in `bits`: `*ST`, `退市整理`, `新股`, … */
export function flagTexts(
  lang: Lang,
  bits: number | null | undefined
): string[] {
  return flagNames(bits).map((f) => instrumentText(lang, 'flag', f))
}

/** The rows of each board in board order: `上证主板 1,700 · 科创板 590 · …`; `—` without any. */
export function boardCountsText(
  lang: Lang,
  counts: Record<string, number> | null | undefined
): string {
  const entries = Object.entries(counts ?? {})
  if (entries.length === 0) return '—'
  const rank = (name: string) => {
    const i = (BOARD_NAMES as readonly string[]).indexOf(name)
    return i < 0 ? BOARD_NAMES.length : i
  }
  return entries
    .sort((a, b) => rank(a[0]) - rank(b[0]) || a[0].localeCompare(b[0]))
    .map(
      ([name, n]) =>
        `${instrumentText(lang, 'board', name)} ${formatDecimal(String(n), 0)}`
    )
    .join(' · ')
}

// ========== Label ==========

/** Whether a name says something: present and not blank. */
function hasName(name: string | null | undefined): name is string {
  return !!name && name.trim() !== ''
}

/**
 * The text of `symbol` with its `name`: `名称 (代码)` (`贵州茅台 (600519)`), the name exactly as
 * given (prefixes, suffixes, full-width letters and double spaces kept, never shortened); the
 * code alone when the name is absent or blank.
 */
export function instrumentLabel(symbol: string, name?: string | null): string {
  return hasName(name) ? `${name} (${symbol})` : symbol
}

/**
 * The label of a task's symbol: the task's own name, else the instrument master's name (shown
 * only; the task keeps its blank name), else the code alone.
 */
export function taskInstrumentLabel(
  symbol: string,
  symbolName: string | null | undefined,
  masterName: string | null | undefined
): string {
  return instrumentLabel(
    symbol,
    hasName(symbolName) ? symbolName : hasName(masterName) ? masterName : null
  )
}

/**
 * The name field of the task form after the symbol changed: a blank name, or one the form
 * filled in itself, follows the master's name of the new symbol (blank for a symbol the master
 * does not know); a name the manager typed is kept (`null`: leave the field as it is).
 */
export function followName(
  current: string,
  autoFilled: string | null,
  masterName: string | null | undefined
): { name: string; autoFilled: string | null } | null {
  const typed = current.trim() !== '' && current !== autoFilled
  if (typed) return null
  const next = hasName(masterName) ? masterName : ''
  if (next === current) return null
  return { name: next, autoFilled: next === '' ? null : next }
}

// ========== Days ==========

/** How today's master stands against the newest stored day. */
export type TodayStatus =
  | 'ready'
  | 'not_started'
  | 'pending'
  | 'failed'
  | 'non_trading'
  | 'unknown'

/** `YYYYMMDD` of the Asia/Shanghai date at `nowMs`. */
export function shanghaiDayNumber(nowMs: number): number {
  return Number(shanghaiNow(nowMs).day.replace(/-/g, ''))
}

/**
 * Today's master from the newest stored day and its state: a newest day before today means the
 * quote service has not started today (its header is written at midnight); a newest day after
 * today, or one without a state, is unknown.
 */
export function todayStatus(
  latestDay: number | null | undefined,
  latestStatus: InstrumentDayStatus | null | undefined,
  today: number
): TodayStatus {
  const day = latestDay ?? 0
  if (day < today) return 'not_started'
  if (day > today) return 'unknown'
  switch (latestStatus) {
    case 'ready':
      return 'ready'
    case 'pending':
      return 'pending'
    case 'failed':
      return 'failed'
    case 'non_trading':
      return 'non_trading'
    default:
      return 'unknown'
  }
}

/** Whether the window asks for today's master again by itself: not started or pending. */
export function retriesLater(status: TodayStatus | null | undefined): boolean {
  return status === 'not_started' || status === 'pending'
}

/** The tone of today's state. */
export function todayTone(
  status: TodayStatus
): 'ok' | 'warn' | 'bad' | 'muted' {
  if (status === 'ready') return 'ok'
  if (status === 'failed') return 'bad'
  return retriesLater(status) ? 'warn' : 'muted'
}

/** The tone of a day's state. */
export function dayTone(
  status: InstrumentDayStatus
): 'ok' | 'info' | 'bad' | 'muted' {
  if (status === 'ready') return 'ok'
  if (status === 'pending') return 'info'
  if (status === 'failed') return 'bad'
  return 'muted'
}

/** The newest ready day of `days` (newest first, as `instrument.days` lists them). */
export function newestReadyDay(
  days: InstrumentDay[] | null | undefined
): InstrumentDay | null {
  let best: InstrumentDay | null = null
  for (const d of days ?? []) {
    if (d.status === 'ready' && (!best || d.trading_day > best.trading_day))
      best = d
  }
  return best
}

/** The ready days of `days`, newest first. */
export function readyDays(
  days: InstrumentDay[] | null | undefined
): InstrumentDay[] {
  return (days ?? [])
    .filter((d) => d.status === 'ready')
    .sort((a, b) => b.trading_day - a.trading_day)
}

// ========== Schedule ==========

/** The next 08:10 (Asia/Shanghai) strictly after `nowMs`, in unix milliseconds. */
export function nextReadAt(nowMs: number): number {
  const minute = shanghaiNow(nowMs).minute
  const minuteStart = nowMs - (((nowMs % MINUTE_MS) + MINUTE_MS) % MINUTE_MS)
  const ahead =
    minute < INSTRUMENT_READ_MINUTE
      ? INSTRUMENT_READ_MINUTE - minute
      : DAY_MINUTES - minute + INSTRUMENT_READ_MINUTE
  return minuteStart + ahead * MINUTE_MS
}

/** The latest 08:10 (Asia/Shanghai) at or before `nowMs`, in unix milliseconds. */
export function lastReadAt(nowMs: number): number {
  return nextReadAt(nowMs) - DAY_MINUTES * MINUTE_MS
}

/** How long a reading of the days made at `fetchedMs` stays fresh: until the next 08:10. */
export function headFreshMs(fetchedMs: number): number {
  return fetchedMs > 0 ? nextReadAt(fetchedMs) - fetchedMs : 0
}

/**
 * The interval of the next automatic reading of the days: every 2 minutes from 08:10 to 15:00
 * (Asia/Shanghai) while today's master is not started or pending; `false` otherwise (the next
 * 08:10 reads it again).
 */
export function retryIntervalMs(
  status: TodayStatus | null | undefined,
  nowMs: number
): number | false {
  if (!retriesLater(status)) return false
  const minute = shanghaiNow(nowMs).minute
  return minute >= INSTRUMENT_READ_MINUTE &&
    minute < INSTRUMENT_RETRY_UNTIL_MINUTE
    ? INSTRUMENT_RETRY_MS
    : false
}

// ========== Reading a day ==========

/** How the reading of a day ended. */
export type InstrumentsEnd =
  | 'complete'
  | 'not_found'
  | 'changed'
  | 'count_mismatch'
  | 'too_many_pages'
  | Exclude<InstrumentsResult, 'ok' | 'not_found' | 'changed'>

/** The rows of one day of the master as one reading gathered them. */
export type InstrumentSet = {
  trading_day: number
  rev: number
  phase: InstrumentPhase | null
  /** Rows of the revision */
  total: number
  px_scale: number
  published_us: number
  latest_day: number
  latest_status: InstrumentDayStatus | null
  /** Rows in code order */
  items: InstrumentView[]
  end: InstrumentsEnd
  pages: number
  restarts: number
}

/** The parameters of one `instrument.list` page. */
export type InstrumentListParams = {
  trading_day?: number
  rev?: number
  cursor?: string
  limit: number
}

/** Whether a reading gathered every row of its revision. */
export function isComplete(set: InstrumentSet | null | undefined): boolean {
  return !!set && set.end === 'complete'
}

function setOf(
  page: InstrumentListView,
  items: InstrumentView[],
  end: InstrumentsEnd,
  pages: number,
  restarts: number
): InstrumentSet {
  return {
    trading_day: page.trading_day,
    rev: page.rev,
    phase: page.phase ?? null,
    total: page.total,
    px_scale: page.px_scale,
    published_us: page.published_us,
    latest_day: page.latest_day,
    latest_status: page.latest_status ?? null,
    items,
    end,
    pages,
    restarts,
  }
}

/**
 * Reads every row of `tradingDay` (the newest ready day when absent) page by page: pages of
 * `limit` rows after the previous page's last code, held to the first page's day and revision.
 * A `changed` answer, or a last page whose row count differs from the revision's total, starts
 * over from the first page once; the second time the reading ends there (`end` says how).
 */
export async function readInstrumentDay(
  call: (params: InstrumentListParams) => Promise<InstrumentListView>,
  tradingDay?: number,
  opts?: { limit?: number; maxPages?: number }
): Promise<InstrumentSet> {
  const limit = opts?.limit ?? INSTRUMENT_PAGE_LIMIT
  const maxPages = opts?.maxPages ?? INSTRUMENT_MAX_PAGES
  const start = (): InstrumentListParams =>
    tradingDay ? { trading_day: tradingDay, limit } : { limit }
  let params = start()
  let first: InstrumentListView | null = null
  let items: InstrumentView[] = []
  let pages = 0
  let restarts = 0
  for (;;) {
    const page = await call(params)
    pages += 1
    if (page.result !== 'ok') {
      if (page.result === 'changed' && restarts === 0) {
        restarts += 1
        first = null
        items = []
        params = start()
        continue
      }
      return setOf(first ?? page, items, page.result, pages, restarts)
    }
    if (!first) first = page
    items = items.concat(page.items)
    if (!page.has_more || !page.next_cursor) {
      if (items.length === first.total) {
        return setOf(first, items, 'complete', pages, restarts)
      }
      if (restarts === 0) {
        restarts += 1
        first = null
        items = []
        params = start()
        continue
      }
      return setOf(first, items, 'count_mismatch', pages, restarts)
    }
    if (pages >= maxPages) {
      return setOf(first, items, 'too_many_pages', pages, restarts)
    }
    params = {
      trading_day: first.trading_day,
      rev: first.rev,
      cursor: page.next_cursor,
      limit,
    }
  }
}

// ========== Lookup and search ==========

const indexes = new WeakMap<
  readonly InstrumentView[],
  Map<string, InstrumentView>
>()

/** The rows of a reading by code (built once per reading). */
export function instrumentIndex(
  items: readonly InstrumentView[]
): Map<string, InstrumentView> {
  let index = indexes.get(items)
  if (!index) {
    index = new Map(items.map((r) => [r.symbol, r]))
    indexes.set(items, index)
  }
  return index
}

/** Text as names are compared: full-width forms folded (NFKC), spaces removed, upper case. */
export function searchKey(text: string): string {
  return text.normalize('NFKC').replace(/\s+/g, '').toUpperCase()
}

/**
 * The rows matching a search text, in code order: digits match a code prefix, anything else a
 * substring of the name (`茅台`, `ST`, `万科A` for `万  科Ａ`). An empty text matches every row.
 */
export function searchInstruments(
  items: readonly InstrumentView[],
  text: string
): InstrumentView[] {
  const q = text.trim()
  if (q === '') return [...items]
  if (/^\d+$/.test(q)) return items.filter((r) => r.symbol.startsWith(q))
  const key = searchKey(q)
  if (key === '') return [...items]
  return items.filter((r) => searchKey(r.name).includes(key))
}

/** A price of a row with the reading's places, grouped (`1,700.00`); `—` without one. */
export function formatInstrumentPrice(
  value: string | null | undefined,
  pxScale: number
): string {
  return formatDecimal(value, pxScale > 0 ? pxScale : 2)
}
