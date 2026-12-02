/**
 * Tasks (任务) as the task pages show and edit them: goals and their differences, the daily
 * judgement, the deadline and its last trading day, the edit preview of a revision, the
 * differences between two revisions, and the daily progress series.
 *
 * The rules are those of kunlun-common's `task` module, which kunlun-system applies to every
 * write and every daily evaluation; the page uses them for live differences and immediate hints.
 *
 * | Figure | Rule |
 * |---|---|
 * | difference | `goal − current`, exact and signed |
 * | met | `gte`: difference ≤ 0; `lte`: difference ≥ 0; no current value: not met, no difference |
 * | market value | `qty × price`; 0 when flat (no price needed); none for a position without a price |
 * | average cost | none when flat; the daily one is `carry_cost ÷ carry_qty` truncated toward zero to the price scale + 4 |
 * | judgement | every goal met: `achieved`; else after the deadline: `missed`; else `in_progress` |
 * | substantive change | market, symbol, goals or deadline changed: every account starts over under the new revision |
 *
 * A-share quantities are shares on the wire and lots of 100 shares in the page; a quantity goal is
 * a whole number of lots. Market values travel as decimal strings in the market's currency,
 * prices as decimal strings that keep their scale. All arithmetic is on `bigint`.
 */
import { CALENDAR_TZ } from './calendar'
import { formatDecimal, minorDp } from './money'
import { isLevelSymbol, parseAmountMinor, scaledToDecimal } from './risk'
import type {
  GoalCheck,
  GoalChecks,
  GoalCmp,
  GoalKind,
  Market,
  TaskAssignmentView,
  TaskContent,
  TaskCounts,
  TaskEvalFigures,
  TaskEvalRow,
  TaskField,
  TaskGoals,
  TaskRevisionContent,
  TaskStatus,
  TaskView,
} from './types'

/** Shares of one A-share lot. */
export const CNA_LOT_SHARES = 100
/** Longest symbol name, in characters. */
export const MAX_SYMBOL_NAME_CHARS = 32
/** Longest note, in characters. */
export const MAX_NOTE_CHARS = 200
/** Most accounts of one task. */
export const MAX_TASK_ACCOUNTS = 64
/** Decimal places an average cost carries beyond the price scale. */
export const COST_EXTRA_SCALE = 4
/** Markets tasks are created in. */
export const TASK_MARKETS: Market[] = ['cna']
/** Refresh of the live figures of a task page. */
export const TASK_LIVE_REFRESH_MS = 30_000
/** Minute of the day (Asia/Shanghai) the A-share market closes. */
export const CNA_CLOSE_MINUTE = 15 * 60

/** The goal kinds in display order. */
export const GOAL_KINDS: GoalKind[] = ['qty', 'value', 'avg_cost']

/** Every field of a task's content in display order. */
export const TASK_FIELDS: TaskField[] = [
  'market',
  'symbol',
  'symbol_name',
  'goals',
  'deadline',
  'note',
  'accounts',
]

/** The `reason` values of E4106 `task_invalid`. */
export const TASK_INVALID_REASONS = [
  'deadline_past',
  'account_not_in_fund',
  'account_not_active',
  'market_not_allowed',
  'qty_lot',
  'overlap',
  'too_many',
  'no_goal',
  'fund_closed',
] as const

/** The direction a new goal of a kind starts with. */
export function defaultCmp(kind: GoalKind): GoalCmp {
  return kind === 'avg_cost' ? 'lte' : 'gte'
}

/** The sign of a direction: `≥`, `≤`. */
export function cmpSymbol(cmp: GoalCmp): string {
  return cmp === 'gte' ? '≥' : '≤'
}

/** Decimal places of a price of the market: A-shares 2, FX 5. */
export function priceDp(market: Market): number {
  return market === 'cna' ? 2 : 5
}

/** Decimal places of an average cost of the market (the price scale + 4). */
export function costScale(market: Market): number {
  return priceDp(market) + COST_EXTRA_SCALE
}

// ========== Exact decimals ==========

/** A decimal: `m × 10^-s`. */
export type Dec = { m: bigint; s: number }

const DECIMAL = /^([+-])?(\d+)(?:\.(\d*))?$/

/** A decimal string or integer as a {@link Dec} keeping its scale; `null` for anything else. */
export function parseDec(
  value: string | number | null | undefined
): Dec | null {
  if (value === null || value === undefined) return null
  if (typeof value === 'number') {
    if (!Number.isFinite(value)) return null
    if (Number.isInteger(value)) return { m: BigInt(value), s: 0 }
  }
  const match = DECIMAL.exec(String(value).trim())
  if (!match) return null
  const frac = match[3] ?? ''
  const m = BigInt(match[2] + frac)
  return { m: match[1] === '-' ? -m : m, s: frac.length }
}

function rescale(d: Dec, s: number): bigint {
  return d.m * 10n ** BigInt(s - d.s)
}

/** `a − b`, exact, at the larger scale of the two. */
export function decSub(a: Dec, b: Dec): Dec {
  const s = Math.max(a.s, b.s)
  return { m: rescale(a, s) - rescale(b, s), s }
}

/** Numeric order of two decimals: -1, 0, 1. */
export function decCmp(a: Dec, b: Dec): number {
  const s = Math.max(a.s, b.s)
  const x = rescale(a, s)
  const y = rescale(b, s)
  return x < y ? -1 : x > y ? 1 : 0
}

/** A decimal with exactly its scale (`1650.00`, `-0.000001`). */
export function decToString(d: Dec): string {
  return scaledToDecimal(d.m, d.s)
}

/** A decimal in its shortest exact form (`-4200000`, `54.5`), as kunlun sends amounts. */
export function decToShortest(d: Dec): string {
  const text = decToString(d)
  if (!text.includes('.')) return text
  const trimmed = text.replace(/0+$/, '').replace(/\.$/, '')
  return trimmed === '-0' ? '0' : trimmed
}

/** `cost ÷ qty` truncated toward zero to `scale` places; `null` for a zero quantity. */
export function perQtyTrunc(cost: Dec, qty: bigint, scale: number): Dec | null {
  if (qty === 0n) return null
  const num = cost.m * 10n ** BigInt(scale)
  const den = qty * 10n ** BigInt(cost.s)
  return { m: num / den, s: scale }
}

// ========== Figures and goals ==========

/** The three figures goals are measured on; decimals as strings. */
export type Holding = {
  qty: number
  /** Market value; `null` for a position without a price. */
  value: string | null
  /** Average cost; `null` without a position. */
  avg_cost: string | null
}

/** Market value of `qty` at `price`: `0` when flat, `null` for a position without a price. */
export function marketValue(
  qty: number,
  price: string | null | undefined
): string | null {
  if (qty === 0) return '0'
  const p = parseDec(price)
  if (!p) return null
  return decToShortest({ m: p.m * BigInt(qty), s: p.s })
}

/** Live figures: the quantity now valued at `mark`, with the average cost (ignored when flat). */
export function liveHolding(
  qty: number,
  mark: string | null | undefined,
  avgCost: string | null | undefined
): Holding {
  return {
    qty,
    value: marketValue(qty, mark),
    avg_cost: qty === 0 ? null : (avgCost ?? null),
  }
}

/**
 * Figures of a position whose value is already known (kunlun-system's live read): flat means a
 * value of 0 and no average cost.
 */
export function holdingOf(p: {
  qty: number
  value?: string | null
  avg_cost?: string | null
  mark?: string | null
}): Holding {
  if (p.qty === 0) return { qty: 0, value: '0', avg_cost: null }
  return {
    qty: p.qty,
    value: p.value ?? marketValue(p.qty, p.mark),
    avg_cost: p.avg_cost ?? null,
  }
}

/** The start-of-day figures of a daily evaluation: `q_open`, `q_open × prev_close`, the carried cost. */
export function dayOpenHolding(f: TaskEvalFigures, market: Market): Holding {
  const q = BigInt(f.q_open)
  const carry = BigInt(f.carry_qty)
  const cost = parseDec(f.carry_cost)
  const avg =
    q === 0n || carry === 0n || !cost
      ? null
      : perQtyTrunc(cost, carry, costScale(market))
  return {
    qty: f.q_open,
    value: marketValue(f.q_open, f.prev_close),
    avg_cost: avg ? decToString(avg) : null,
  }
}

/** Whether the daily average cost is that of every opening lot. */
export function costExact(
  f: Pick<TaskEvalFigures, 'q_open' | 'carry_qty'>
): boolean {
  return f.carry_qty === f.q_open
}

function checkDec(
  cmp: GoalCmp,
  goal: Dec,
  current: Dec | null
): { diff: Dec | null; met: boolean } {
  if (!current) return { diff: null, met: false }
  const c = decCmp(current, goal)
  return {
    diff: decSub(goal, current),
    met: cmp === 'gte' ? c >= 0 : c <= 0,
  }
}

/** How a quantity goal stands against `qty`. */
export function checkQty(
  goal: { cmp: GoalCmp; value: number },
  qty: number
): GoalCheck<number> {
  const r = checkDec(
    goal.cmp,
    { m: BigInt(goal.value), s: 0 },
    { m: BigInt(qty), s: 0 }
  )
  return { diff: r.diff === null ? null : Number(r.diff.m), met: r.met }
}

/** How a market value goal stands; the difference in shortest form. */
export function checkValue(
  goal: { cmp: GoalCmp; value: string },
  value: string | null
): GoalCheck<string> {
  const g = parseDec(goal.value)
  if (!g) return { diff: null, met: false }
  const r = checkDec(goal.cmp, g, parseDec(value))
  return { diff: r.diff === null ? null : decToShortest(r.diff), met: r.met }
}

/** How an average cost goal stands; the difference at the larger scale of goal and cost. */
export function checkCost(
  goal: { cmp: GoalCmp; value: string },
  cost: string | null
): GoalCheck<string> {
  const g = parseDec(goal.value)
  if (!g) return { diff: null, met: false }
  const r = checkDec(goal.cmp, g, parseDec(cost))
  return { diff: r.diff === null ? null : decToString(r.diff), met: r.met }
}

/** How every goal stands against a holding. */
export function checkGoals(goals: TaskGoals, h: Holding): GoalChecks {
  const out: GoalChecks = {}
  if (goals.qty) out.qty = checkQty(goals.qty, h.qty)
  if (goals.value) out.value = checkValue(goals.value, h.value)
  if (goals.avg_cost) out.avg_cost = checkCost(goals.avg_cost, h.avg_cost)
  return out
}

/** Whether at least one goal is checked and every checked goal is met. */
export function allMet(checks: GoalChecks | null | undefined): boolean {
  if (!checks) return false
  const flags = GOAL_KINDS.map((k) => checks[k]?.met).filter(
    (m): m is boolean => m !== undefined
  )
  return flags.length > 0 && flags.every(Boolean)
}

/** Number of goals checked and not met. */
export function unmetCount(checks: GoalChecks | null | undefined): number {
  if (!checks) return 0
  return GOAL_KINDS.filter((k) => checks[k] && !checks[k]?.met).length
}

/**
 * The checks of goals for the page: the server's when it checked every goal set, otherwise
 * computed from the holding.
 */
export function goalChecksFor(
  goals: TaskGoals,
  holding: Holding,
  server?: GoalChecks | null
): GoalChecks {
  const kinds = GOAL_KINDS.filter((k) => goals[k])
  if (server && kinds.every((k) => server[k])) return server
  return checkGoals(goals, holding)
}

/** The judgement of a day: every goal met, achieved; after the deadline, missed; else in progress. */
export function judge(
  goals: TaskGoals,
  deadline: string,
  day: string,
  holding: Holding
): TaskStatus {
  if (allMet(checkGoals(goals, holding))) return 'achieved'
  return day > deadline ? 'missed' : 'in_progress'
}

/** Whether a status is final. */
export function isFinal(status: TaskStatus): boolean {
  return status !== 'in_progress'
}

/**
 * Whether a daily evaluation of `day` judges an account: still in progress, not judged on the
 * day yet, and the day after the day it is judged from.
 */
export function isDue(
  a: { status: TaskStatus; removed?: boolean; judged_from: string },
  lastEvalDay: string | null | undefined,
  day: string
): boolean {
  return (
    !a.removed &&
    a.status === 'in_progress' &&
    (!lastEvalDay || lastEvalDay < day) &&
    day > a.judged_from
  )
}

/** Tone of a status badge. */
export function statusTone(status: TaskStatus): 'info' | 'ok' | 'bad' {
  return status === 'achieved' ? 'ok' : status === 'missed' ? 'bad' : 'info'
}

/** Progress of a task: accounts achieved of the accounts on it (removed ones not counted). */
export function progressOf(counts: TaskCounts | null | undefined): {
  achieved: number
  missed: number
  total: number
  pct: number
} {
  const c = counts ?? { in_progress: 0, achieved: 0, missed: 0 }
  const total = c.in_progress + c.achieved + c.missed
  return {
    achieved: c.achieved,
    missed: c.missed,
    total,
    pct: total === 0 ? 0 : Math.round((c.achieved * 100) / total),
  }
}

/** Counts of the accounts still on a task (removed ones are not counted). */
export function countsOf(
  accounts: Pick<TaskAssignmentView, 'status' | 'removed'>[]
): TaskCounts {
  const c: TaskCounts = { in_progress: 0, achieved: 0, missed: 0 }
  for (const a of accounts) if (!a.removed) c[a.status] += 1
  return c
}

// ========== Display ==========

/** An A-share quantity in lots: whole lots grouped, otherwise two decimals (`200`, `0.50`). */
export function formatLots(shares: number | bigint | null | undefined): string {
  if (shares === null || shares === undefined) return '—'
  const v = BigInt(shares)
  const lot = BigInt(CNA_LOT_SHARES)
  if (v % lot === 0n) return formatDecimal(String(v / lot), 0)
  return formatDecimal(scaledToDecimal(v, 2), 2)
}

/** A quantity in the market's display unit (A-shares in lots, FX in units). */
export function formatTaskQty(
  qty: number | bigint | null | undefined,
  market: Market
): string {
  if (qty === null || qty === undefined) return '—'
  return market === 'cna' ? formatLots(qty) : formatDecimal(String(qty), 0)
}

/** A market value with the currency's places, grouped. */
export function formatTaskValue(
  value: string | null | undefined,
  ccy: string
): string {
  return formatDecimal(value, minorDp(ccy))
}

/** A price or average cost with the market's price places, grouped. */
export function formatTaskPrice(
  value: string | null | undefined,
  market: Market
): string {
  return formatDecimal(value, priceDp(market))
}

/** A figure of a goal kind as shown. */
export function formatFigure(
  kind: GoalKind,
  value: number | string | null | undefined,
  market: Market,
  ccy: string
): string {
  if (value === null || value === undefined) return '—'
  if (kind === 'qty') return formatTaskQty(Number(value), market)
  if (kind === 'value') return formatTaskValue(String(value), ccy)
  return formatTaskPrice(String(value), market)
}

/**
 * A difference as shown: the sign of the exact difference (`+` short of a `gte` goal, `-` over an
 * `lte` one) and the rounded size; `—` without one. `-0.000001` shows as `-0.00`.
 */
export function formatDiff(
  kind: GoalKind,
  diff: number | string | null | undefined,
  market: Market,
  ccy: string
): string {
  if (diff === null || diff === undefined) return '—'
  const d = parseDec(diff)
  if (!d) return String(diff)
  if (d.m === 0n)
    return formatFigure(kind, kind === 'qty' ? 0 : '0', market, ccy)
  const abs: Dec = { m: d.m < 0n ? -d.m : d.m, s: d.s }
  const text =
    kind === 'qty'
      ? formatTaskQty(abs.m, market)
      : formatFigure(kind, decToString(abs), market, ccy)
  return `${d.m < 0n ? '-' : '+'}${text}`
}

/** A difference in full precision (shares for A-share quantities). */
export function diffExact(diff: number | string | null | undefined): string {
  if (diff === null || diff === undefined) return '—'
  const d = parseDec(diff)
  if (!d) return String(diff)
  const text = decToString(d)
  return d.m > 0n ? `+${text}` : text
}

/** A goal value as shown (without the unit). */
export function formatGoalValue(
  kind: GoalKind,
  value: number | string,
  market: Market,
  ccy: string
): string {
  return formatFigure(kind, value, market, ccy)
}

// ========== Form ==========

/** One goal row of the form: checked or not, its direction and the text typed. */
export type GoalDraft = { on: boolean; cmp: GoalCmp; text: string }

export type GoalDrafts = Record<GoalKind, GoalDraft>

/** What a goal field says. */
export type GoalError = 'invalid' | 'lot' | 'negative' | 'zeroCost' | 'places'

/** Empty goal rows: none checked, default directions. */
export function emptyGoalDrafts(): GoalDrafts {
  return {
    qty: { on: false, cmp: 'gte', text: '' },
    value: { on: false, cmp: 'gte', text: '' },
    avg_cost: { on: false, cmp: 'lte', text: '' },
  }
}

/** The goal rows of existing goals (an A-share quantity in lots). */
export function goalDraftsOf(
  goals: TaskGoals,
  market: Market,
  ccy: string
): GoalDrafts {
  const d = emptyGoalDrafts()
  if (goals.qty) {
    const shares = BigInt(goals.qty.value)
    d.qty = {
      on: true,
      cmp: goals.qty.cmp,
      text:
        market === 'cna'
          ? shares % BigInt(CNA_LOT_SHARES) === 0n
            ? String(shares / BigInt(CNA_LOT_SHARES))
            : scaledToDecimal(shares, 2)
          : String(shares),
    }
  }
  if (goals.value) {
    d.value = {
      on: true,
      cmp: goals.value.cmp,
      text: formatDecimal(goals.value.value, minorDp(ccy), false),
    }
  }
  if (goals.avg_cost) {
    d.avg_cost = {
      on: true,
      cmp: goals.avg_cost.cmp,
      text: goals.avg_cost.value,
    }
  }
  return d
}

/**
 * A quantity typed in the market's display unit: A-shares in whole lots (0 allowed), FX in signed
 * whole units. `lot` for a fraction of a lot.
 */
export function parseGoalQty(
  text: string,
  market: Market
): { shares: number } | { error: GoalError } {
  const t = text.trim().replace(/[,\s_]/g, '')
  const m = DECIMAL.exec(t)
  if (!m) return { error: 'invalid' }
  if (market === 'cna') {
    if (m[1] === '-') return { error: 'negative' }
    if (m[3] !== undefined && !/^0*$/.test(m[3])) return { error: 'lot' }
    const shares = BigInt(m[2]) * BigInt(CNA_LOT_SHARES)
    if (shares > BigInt(Number.MAX_SAFE_INTEGER)) return { error: 'invalid' }
    return { shares: Number(shares) }
  }
  if (m[3] !== undefined && !/^0*$/.test(m[3])) return { error: 'places' }
  const v = BigInt(m[2])
  if (v > BigInt(Number.MAX_SAFE_INTEGER)) return { error: 'invalid' }
  return { shares: Number(m[1] === '-' ? -v : v) }
}

/** A market value typed in currency units (0 allowed), as the decimal string of a call. */
export function parseGoalValue(
  text: string,
  ccy: string
): { value: string } | { error: GoalError } {
  const t = text.trim()
  if (t.startsWith('-')) return { error: 'negative' }
  const minor = parseAmountMinor(t, ccy)
  if (minor === null) {
    const m = DECIMAL.exec(t.replace(/[,\s_]/g, ''))
    return {
      error: m && (m[3] ?? '').length > minorDp(ccy) ? 'places' : 'invalid',
    }
  }
  return { value: scaledToDecimal(minor, minorDp(ccy)) }
}

/** An average cost typed as a price above 0 with at most the market's price places. */
export function parseGoalCost(
  text: string,
  market: Market
): { value: string } | { error: GoalError } {
  const t = text.trim().replace(/[,\s_]/g, '')
  const m = DECIMAL.exec(t)
  if (!m) return { error: 'invalid' }
  if (m[1] === '-') return { error: 'negative' }
  const dp = priceDp(market)
  const frac = (m[3] ?? '').replace(/0+$/, '')
  if (frac.length > dp) return { error: 'places' }
  const v = BigInt(m[2] + frac.padEnd(dp, '0'))
  if (v === 0n) return { error: 'zeroCost' }
  return { value: scaledToDecimal(v, dp) }
}

/** The goals the form gives, the error of each checked row, and whether no row is checked. */
export function goalsFromDrafts(
  drafts: GoalDrafts,
  market: Market,
  ccy: string
): {
  goals: TaskGoals | null
  errors: Partial<Record<GoalKind, GoalError>>
  none: boolean
} {
  const goals: TaskGoals = {}
  const errors: Partial<Record<GoalKind, GoalError>> = {}
  if (drafts.qty.on) {
    const r = parseGoalQty(drafts.qty.text, market)
    if ('error' in r) errors.qty = r.error
    else goals.qty = { cmp: drafts.qty.cmp, value: r.shares }
  }
  if (drafts.value.on) {
    const r = parseGoalValue(drafts.value.text, ccy)
    if ('error' in r) errors.value = r.error
    else goals.value = { cmp: drafts.value.cmp, value: r.value }
  }
  if (drafts.avg_cost.on) {
    const r = parseGoalCost(drafts.avg_cost.text, market)
    if ('error' in r) errors.avg_cost = r.error
    else goals.avg_cost = { cmp: drafts.avg_cost.cmp, value: r.value }
  }
  const none = !GOAL_KINDS.some((k) => drafts[k].on)
  const ok = !none && Object.keys(errors).length === 0
  return { goals: ok ? goals : null, errors, none }
}

/** Whether the goals hold an average cost goal only (one lot may reach it). */
export function onlyCostGoal(goals: TaskGoals | null | undefined): boolean {
  return !!goals?.avg_cost && !goals.qty && !goals.value
}

/** Whether a symbol fits the market (A-shares: six digits). */
export function isTaskSymbol(market: Market, symbol: string): boolean {
  return isLevelSymbol(market, symbol)
}

/** The currency of a market's values. */
export function taskCcy(market: Market, symbol: string): string {
  return market === 'cna' ? 'CNY' : symbol.slice(3, 6)
}

/** Number of characters (code points) of a text. */
export function charCount(text: string): number {
  return [...text].length
}

let gb2312: Set<string> | null | undefined

function gb2312Set(): Set<string> | null {
  if (gb2312 !== undefined) return gb2312
  try {
    const dec = new TextDecoder('gb2312')
    const set = new Set<string>()
    const rows = [
      ...Array.from({ length: 9 }, (_, i) => 0xa1 + i),
      ...Array.from({ length: 0xf7 - 0xb0 + 1 }, (_, i) => 0xb0 + i),
    ]
    for (const r of rows) {
      for (let c = 0xa1; c <= 0xfe; c++) {
        const ch = dec.decode(new Uint8Array([r, c]))
        const cp = ch.codePointAt(0) ?? 0
        if (ch.length === 1 && cp !== 0xfffd && (cp < 0xe000 || cp > 0xf8ff))
          set.add(ch)
      }
    }
    gb2312 = set
  } catch {
    gb2312 = null
  }
  return gb2312
}

/**
 * The characters of `text` outside ASCII and GB2312 (the trading app may not show them); empty
 * when the platform cannot tell.
 */
export function outsideGb2312(text: string): string[] {
  const set = gb2312Set()
  if (!set) return []
  const out: string[] = []
  for (const ch of text) {
    if ((ch.codePointAt(0) ?? 0) < 0x80 || set.has(ch) || out.includes(ch))
      continue
    out.push(ch)
  }
  return out
}

// ========== Days ==========

/** Today in Asia/Shanghai (`YYYY-MM-DD`) and the minute of the day there. */
export function shanghaiNow(nowMs: number): { day: string; minute: number } {
  const parts = new Intl.DateTimeFormat('en-US', {
    timeZone: CALENDAR_TZ,
    hourCycle: 'h23',
    year: 'numeric',
    month: '2-digit',
    day: '2-digit',
    hour: '2-digit',
    minute: '2-digit',
  }).formatToParts(new Date(nowMs))
  const get = (t: string) => parts.find((p) => p.type === t)?.value ?? '00'
  return {
    day: `${get('year')}-${get('month')}-${get('day')}`,
    minute: Number(get('hour')) * 60 + Number(get('minute')),
  }
}

function dayUtc(day: string): number | null {
  const m = /^(\d{4})-(\d{2})-(\d{2})$/.exec(day)
  if (!m) return null
  const ms = Date.UTC(Number(m[1]), Number(m[2]) - 1, Number(m[3]))
  const d = new Date(ms)
  return d.getUTCDate() === Number(m[3]) ? ms : null
}

/** Whether a text is a valid date `YYYY-MM-DD`. */
export function isDay(day: string): boolean {
  return dayUtc(day) !== null
}

/** The day `n` calendar days after `day` (before it for a negative `n`). */
export function addDays(day: string, n: number): string {
  const ms = dayUtc(day)
  if (ms === null) return day
  return new Date(ms + n * 86_400_000).toISOString().slice(0, 10)
}

/** Calendar days from `from` to `to` (negative when `to` is earlier). */
export function daysBetween(from: string, to: string): number {
  const a = dayUtc(from)
  const b = dayUtc(to)
  if (a === null || b === null) return 0
  return Math.round((b - a) / 86_400_000)
}

/** Day of the week of a date: 0 Sunday … 6 Saturday. */
export function weekdayIndex(day: string): number {
  const ms = dayUtc(day)
  return ms === null ? -1 : new Date(ms).getUTCDay()
}

/**
 * The last trading day on or before a deadline: weekends are skipped, and the closures of the
 * trading calendar when it is known (`confirmed`); without it only weekends are skipped.
 */
export function lastTradingDay(
  deadline: string,
  holidays: string[] | null | undefined
): { day: string; confirmed: boolean } {
  const closed = new Set(holidays ?? [])
  let day = deadline
  for (let i = 0; i < 40; i++) {
    const w = weekdayIndex(day)
    if (w !== 0 && w !== 6 && !closed.has(day)) break
    day = addDays(day, -1)
  }
  return { day, confirmed: !!holidays }
}

/** What the form says about a deadline. */
export type DeadlineHints = {
  /** Before today: refused. */
  past: boolean
  /** The deadline is not a trading day: the last trading day before it. */
  nonTrading: { day: string; confirmed: boolean } | null
  /** The deadline is today after the close: the close of today is judged. */
  closedToday: boolean
}

/** The hints of a deadline against today (Asia/Shanghai) and the trading calendar. */
export function deadlineHints(
  deadline: string,
  today: { day: string; minute: number },
  holidays: string[] | null | undefined
): DeadlineHints {
  if (!isDay(deadline))
    return { past: false, nonTrading: null, closedToday: false }
  const last = lastTradingDay(deadline, holidays)
  return {
    past: deadline < today.day,
    nonTrading: last.day !== deadline ? last : null,
    closedToday: deadline === today.day && today.minute >= CNA_CLOSE_MINUTE,
  }
}

// ========== Revisions ==========

function sameText(
  a: string | null | undefined,
  b: string | null | undefined
): boolean {
  return (a || null) === (b || null)
}

function sameGoal<V extends number | string>(
  a: { cmp: GoalCmp; value: V } | undefined,
  b: { cmp: GoalCmp; value: V } | undefined
): boolean {
  if (!a || !b) return !a && !b
  if (a.cmp !== b.cmp) return false
  const x = parseDec(a.value)
  const y = parseDec(b.value)
  return !!x && !!y && decCmp(x, y) === 0
}

/** Whether two sets of goals have the same kinds, directions and (numeric) values. */
export function sameGoals(a: TaskGoals, b: TaskGoals): boolean {
  return (
    sameGoal(a.qty, b.qty) &&
    sameGoal(a.value, b.value) &&
    sameGoal(a.avg_cost, b.avg_cost)
  )
}

/** The fields of the content that differ (never `accounts`), in display order. */
export function changedFields(
  before: TaskContent,
  after: TaskContent
): TaskField[] {
  const out: TaskField[] = []
  if (before.market !== after.market) out.push('market')
  if (before.symbol !== after.symbol) out.push('symbol')
  if (!sameText(before.symbol_name, after.symbol_name)) out.push('symbol_name')
  if (!sameGoals(before.goals, after.goals)) out.push('goals')
  if (before.deadline !== after.deadline) out.push('deadline')
  if (!sameText(before.note, after.note)) out.push('note')
  return out
}

/** Whether a change of `fields` is substantive: market, symbol, goals or deadline. */
export function isSubstantive(fields: TaskField[]): boolean {
  return fields.some(
    (f) => f === 'market' || f === 'symbol' || f === 'goals' || f === 'deadline'
  )
}

/** One difference between two revisions. */
export type ContentChange =
  | {
      field: 'market' | 'symbol' | 'symbol_name' | 'deadline' | 'note'
      from: string | null
      to: string | null
    }
  | {
      field: 'goals'
      kind: GoalKind
      from: { cmp: GoalCmp; value: number | string } | null
      to: { cmp: GoalCmp; value: number | string } | null
    }
  | { field: 'accounts'; added: string[]; removed: string[] }

/**
 * The differences of a revision's content from the one before (`null` for the first): each
 * changed field, each changed goal, and the accounts added and removed.
 */
export function revisionDiff(
  before: TaskRevisionContent | null,
  after: TaskRevisionContent
): ContentChange[] {
  if (!before) return []
  const out: ContentChange[] = []
  const text = (
    field: 'market' | 'symbol' | 'symbol_name' | 'deadline' | 'note',
    a: string | null | undefined,
    b: string | null | undefined
  ) => {
    if (!sameText(a, b)) out.push({ field, from: a || null, to: b || null })
  }
  text('market', before.market, after.market)
  text('symbol', before.symbol, after.symbol)
  text('symbol_name', before.symbol_name, after.symbol_name)
  for (const kind of GOAL_KINDS) {
    const a = before.goals[kind]
    const b = after.goals[kind]
    if (!sameGoal<number | string>(a, b))
      out.push({ field: 'goals', kind, from: a ?? null, to: b ?? null })
  }
  text('deadline', before.deadline, after.deadline)
  text('note', before.note, after.note)
  const was = new Set(before.accounts)
  const now = new Set(after.accounts)
  const added = after.accounts.filter((a) => !was.has(a))
  const removed = before.accounts.filter((a) => !now.has(a))
  if (added.length > 0 || removed.length > 0)
    out.push({ field: 'accounts', added, removed })
  return out
}

/** The parameters of `task.update`. */
export type TaskUpdateParams = {
  task_id: number
  rev: number
  market?: Market
  symbol?: string
  symbol_name?: string
  goals?: TaskGoals
  deadline?: string
  note?: string
  add_accounts?: string[]
  remove_accounts?: string[]
  reason?: string
}

/** What saving an edit does. */
export type EditPlan = {
  /** Fields that change, `accounts` included. */
  fields: TaskField[]
  substantive: boolean
  added: string[]
  removed: string[]
  /** Accounts staying on the task that are judged anew under the new revision. */
  restarted: string[]
  /** Of those, the ones with a final status that go back to `in_progress`. */
  reopened: string[]
  /** A substantive change needs a deadline from today on. */
  deadlinePast: boolean
  /** The write; `null` when nothing changes (no revision). */
  update: TaskUpdateParams | null
}

/**
 * The plan of an edit of `view` to `after` with the accounts `selected` checked: what changes,
 * whether it is substantive, which accounts start over, and the `task.update` to send (only the
 * changed fields; an empty name or note clears it).
 */
export function planEdit(
  view: Pick<TaskView, 'task_id' | 'rev' | 'accounts'> & TaskContent,
  after: TaskContent,
  selected: string[],
  today: string,
  reason = ''
): EditPlan {
  const fields = changedFields(view, after)
  const current = view.accounts.filter((a) => !a.removed)
  const was = new Set(current.map((a) => a.full_account))
  const now = new Set(selected)
  const added = selected.filter((a) => !was.has(a))
  const removed = current.map((a) => a.full_account).filter((a) => !now.has(a))
  const all =
    added.length > 0 || removed.length > 0
      ? [...fields, 'accounts' as const]
      : fields
  const substantive = isSubstantive(fields)
  const staying = current.filter((a) => now.has(a.full_account))
  const restarted = substantive ? staying.map((a) => a.full_account) : []
  const reopened = substantive
    ? staying.filter((a) => isFinal(a.status)).map((a) => a.full_account)
    : []
  let update: TaskUpdateParams | null = null
  if (all.length > 0) {
    update = { task_id: view.task_id, rev: view.rev }
    if (fields.includes('market')) update.market = after.market
    if (fields.includes('symbol')) update.symbol = after.symbol
    if (fields.includes('symbol_name'))
      update.symbol_name = after.symbol_name ?? ''
    if (fields.includes('goals')) update.goals = after.goals
    if (fields.includes('deadline')) update.deadline = after.deadline
    if (fields.includes('note')) update.note = after.note ?? ''
    if (added.length > 0) update.add_accounts = added
    if (removed.length > 0) update.remove_accounts = removed
    if (reason.trim()) update.reason = reason.trim()
  }
  return {
    fields: all,
    substantive,
    added,
    removed,
    restarted,
    reopened,
    deadlinePast: substantive && after.deadline < today,
    update,
  }
}

/**
 * Accounts with an assignment in progress on one of `tasks` other than `selfId`: the account and
 * the task it is on (an account may not have two of one symbol).
 */
export function openAssignments(
  tasks: Pick<TaskView, 'task_id' | 'accounts'>[],
  selfId?: number
): Map<string, number> {
  const out = new Map<string, number>()
  for (const t of tasks) {
    if (t.task_id === selfId) continue
    for (const a of t.accounts) {
      if (!a.removed && a.status === 'in_progress' && !out.has(a.full_account))
        out.set(a.full_account, t.task_id)
    }
  }
  return out
}

/** The accounts and tasks an E4106 refusal names in its message (`…; accounts A…,A…; tasks 12`). */
export function refusalLists(message: string | null | undefined): {
  accounts: string[]
  tasks: number[]
} {
  const text = message ?? ''
  const accounts = /;\s*accounts\s+([A-Za-z0-9,\s]+?)(?:;|$)/.exec(text)
  const tasks = /;\s*tasks\s+([\d,\s]+?)(?:;|$)/.exec(text)
  return {
    accounts: accounts
      ? accounts[1]
          .split(',')
          .map((s) => s.trim())
          .filter(Boolean)
      : [],
    tasks: tasks
      ? tasks[1]
          .split(',')
          .map((s) => Number(s.trim()))
          .filter((n) => Number.isInteger(n) && n > 0)
      : [],
  }
}

// ========== Daily progress ==========

/** One day of an account's progress on a goal kind. */
export type EvalPoint = {
  day: string
  /** Day whose close was judged. */
  closeDay: string
  rev: number
  /** The figure in the display unit (A-share quantities in lots); `null` without one. */
  current: number | null
  /** The goal of the revision applied; `null` when that revision had no goal of the kind. */
  goal: number | null
  cmp: GoalCmp | null
  met: boolean | null
  status: TaskStatus
  late: boolean
  costExact: boolean
}

function displayNumber(
  kind: GoalKind,
  value: number | string | null | undefined,
  market: Market
): number | null {
  if (value === null || value === undefined) return null
  const d = parseDec(value)
  if (!d) return null
  const n = Number(decToString(d))
  if (!Number.isFinite(n)) return null
  return kind === 'qty' && market === 'cna' ? n / CNA_LOT_SHARES : n
}

/**
 * The daily judgements of one account on one goal kind, oldest first: the figure judged and the
 * goal of the revision each day applied.
 */
export function evalPoints(
  rows: TaskEvalRow[],
  account: string,
  kind: GoalKind,
  market: Market
): EvalPoint[] {
  return rows
    .filter((r) => r.full_account === account)
    .sort((a, b) =>
      a.eval_day < b.eval_day ? -1 : a.eval_day > b.eval_day ? 1 : 0
    )
    .map((r) => {
      const goal = r.goals[kind]
      const figure =
        kind === 'qty'
          ? r.figures.qty
          : kind === 'value'
            ? r.figures.value
            : r.figures.avg_cost
      return {
        day: r.eval_day,
        closeDay: r.close_day,
        rev: r.rev,
        current: displayNumber(kind, figure, market),
        goal: goal ? displayNumber(kind, goal.value, market) : null,
        cmp: goal?.cmp ?? null,
        met: r.figures.goals[kind]?.met ?? null,
        status: r.status_after,
        late: !!r.late,
        costExact: r.cost_exact,
      }
    })
}

/** The days a new revision starts to apply (the revision differs from the day before). */
export function revisionSwitches(points: Pick<EvalPoint, 'day' | 'rev'>[]): {
  day: string
  rev: number
}[] {
  const out: { day: string; rev: number }[] = []
  for (let i = 1; i < points.length; i++) {
    if (points[i].rev !== points[i - 1].rev)
      out.push({ day: points[i].day, rev: points[i].rev })
  }
  return out
}

/** The accounts of the daily judgements, in order of first appearance. */
export function evalAccounts(
  rows: Pick<TaskEvalRow, 'full_account'>[]
): string[] {
  return [...new Set(rows.map((r) => r.full_account))]
}
