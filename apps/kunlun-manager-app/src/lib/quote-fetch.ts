/**
 * kunlun-quote's A-share bar fetching as the quote subscriptions page (行情订阅) shows it: the
 * status `quote.fetch_status` (kunlun-system reads it from kunlun-quote's memory over K31; admins
 * only) and everything the page computes from it.
 *
 * Capacity. A cycle of `C` seconds leaves the round budget `B(C) = C × (100 − r) / 100` (r =
 * `reserve_pct`) for the regular fetches, made one at a time and at least `m` = `min_interval_ms`
 * apart. Two loads are measured against it:
 * - the count use `U_n = N × m ÷ B(C)` of the `N` active symbols (above 100 % the cycle stretches);
 * - the time use `U_t = need ÷ B(C)`, where `need` is the time a round's requests took (each at
 *   least `m`); for another cycle it is projected as `N × ē ÷ B(C)` with `ē = max(m, P95)` of the
 *   primary source's request durations today.
 *
 * Below 60 % is green, 60–85 % yellow, above 85 % red; an overrun or a stretched cycle is red. A
 * source failing more than 5 % of its requests, or a fallback taking more than 20 % of all
 * requests, is a source problem rather than a capacity problem.
 *
 * Reasons. Why a symbol is fetched comes from its subscribers: `order-cna` 委托 (tier 1),
 * `position` 持仓 (2), `gateway` and `gateway-*` 看盘 (3), the quote's watchlist 固定关注 (4), a
 * symbol lingering after its last subscriber left 延迟停抓 (5); another subscriber name is shown as
 * it is and ranks as tier 3. A symbol's tier is that of its highest reason, as kunlun-quote reports
 * it (`tier`); the round fetches the tiers in that order. When capacity runs short, load is shed
 * from the lowest tier up, so 委托 slows down last.
 *
 * Text values of the status travel as text: a value with a text under `quote.<group>.<value>` is
 * translated, any other value (from a newer kunlun-quote) is shown as it is.
 */
import { isMessageKey, translate } from '@/i18n/translate'
import { errorCode } from './errors'
import { formatUs, getDisplayTz } from './time'
import type {
  Lang,
  QuoteFetchRecent,
  QuoteFetchRevise,
  QuoteFetchRound,
  QuoteFetchSource,
  QuoteFetchStatus,
  QuoteFetchSymbol,
} from './types'

/** The operation reading the status. */
export const QUOTE_FETCH_OP = 'quote.fetch_status'
/** The market whose fetching the page shows. */
export const QUOTE_FETCH_MARKET = 'cna'
/** Refresh interval of the page. */
export const QUOTE_REFRESH_MS = 15_000
/** Time zone of kunlun-quote's A-share day (local dates, `at` times, the day's counts). */
export const QUOTE_TZ = 'Asia/Shanghai'

/** The cycles kunlun-quote accepts, compared in the what-if table. */
export const WHAT_IF_CYCLES = [300, 600, 900] as const
/** A use from this share on is yellow. */
export const USE_WARN = 0.6
/** A use above this share is red. */
export const USE_BAD = 0.85
/** A source failing more than this share of its requests has a problem. */
export const SOURCE_FAILURE_LIMIT = 0.05
/** A fallback taking more than this share of all requests means a source problem. */
export const FALLBACK_SHARE_LIMIT = 0.2
/** Fewest requests before the failure and fallback shares count. */
export const SOURCE_MIN_REQUESTS = 20
/** Answers without bars in a row from which a symbol shows 无K线 (perhaps suspended). */
export const NO_BARS_STREAK = 3
/** The A-share fetch windows of a day in seconds: 09:30–11:30 and 13:00–15:00. */
export const FETCH_WINDOWS_S = [7_200, 7_200] as const
/** Sweeps of a day: one at the midday break, one at the close. */
export const SWEEPS_PER_DAY = 2

/**
 * Whether a failed read means the server does not provide the status: E4004 from a kunlun-system
 * without the operation, or from one whose kunlun-quote does not answer it (`not_available`).
 */
export function isNotServed(error: unknown): boolean {
  return errorCode(error) === 4004
}

/**
 * The page's refresh interval after `error` (the query's last one): every 15 s, and not at all
 * while the server does not provide the status (asked again only on 重新读取). Retriable failures
 * such as E6103 keep the interval; the query layer retries them in between.
 */
export function refreshInterval(error: unknown): number | false {
  return isNotServed(error) ? false : QUOTE_REFRESH_MS
}

/** Badge tones of the page (the tones of `components/badges`). */
export type QuoteTone = 'ok' | 'warn' | 'bad' | 'muted' | 'info'

const TONE_RANK: Record<QuoteTone, number> = {
  muted: 0,
  info: 0,
  ok: 1,
  warn: 2,
  bad: 3,
}

/** The worst of some tones (`muted` and `info` count as nothing); `ok` for none. */
export function worstTone(...tones: QuoteTone[]): QuoteTone {
  let worst: QuoteTone = 'ok'
  for (const t of tones) if (TONE_RANK[t] > TONE_RANK[worst]) worst = t
  return worst
}

/** `n ÷ d`, or `null` when it is not a finite number. */
export function ratio(n: number, d: number): number | null {
  if (!Number.isFinite(n) || !Number.isFinite(d) || d <= 0) return null
  return n / d
}

/** Tone of a use (count or time): green below 60 %, yellow to 85 %, red above. */
export function shareTone(use: number | null | undefined): QuoteTone {
  if (use === null || use === undefined || !Number.isFinite(use)) return 'muted'
  if (use > USE_BAD) return 'bad'
  if (use >= USE_WARN) return 'warn'
  return 'ok'
}

/**
 * The value at percentile `p` (0–100) of `values` by the nearest rank (the smallest value with at
 * least `p` % of the values at or below it); `null` without values.
 */
export function percentile(values: number[], p: number): number | null {
  const sorted = values.filter((v) => Number.isFinite(v)).sort((a, b) => a - b)
  if (sorted.length === 0) return null
  const rank = Math.ceil((p / 100) * sorted.length)
  return sorted[Math.min(sorted.length, Math.max(1, rank)) - 1]
}

// ========== Text values ==========

/** Text groups of the status, with texts under `quote.<group>.<value>`. */
export type QuoteTextGroup =
  | 'market'
  | 'round.kind'
  | 'round.end'
  | 'breaker'
  | 'role'
  | 'sourceName'
  | 'outcome'
  | 'job'
  | 'revise.state'

/** A text value as shown: its text, the value itself without one, `—` when absent. */
export function quoteText(
  lang: Lang,
  group: QuoteTextGroup,
  value: string | null | undefined
): string {
  if (!value || value === '-') return '—'
  const key = `quote.${group}.${value}`
  return isMessageKey(key) ? translate(lang, key) : value
}

/** Tone of the market state: open green, the midday break blue, otherwise grey. */
export function marketTone(state: string): QuoteTone {
  switch (state) {
    case 'open':
      return 'ok'
    case 'break':
      return 'info'
    default:
      return 'muted'
  }
}

// ========== Reasons and tiers ==========

/** The tiers, highest first. */
export const TIERS = [1, 2, 3, 4, 5] as const
export type Tier = (typeof TIERS)[number]

/** What a reason stands for. */
export type ReasonKind =
  | 'orders'
  | 'positions'
  | 'clients'
  | 'other'
  | 'watchlist'
  | 'linger'

/** One reason a symbol is fetched: its kind, tier and the name it comes from. */
export type Reason = { kind: ReasonKind; tier: Tier; name: string }

const REASON_TIER: Record<ReasonKind, Tier> = {
  orders: 1,
  positions: 2,
  clients: 3,
  other: 3,
  watchlist: 4,
  linger: 5,
}

const REASON_ORDER: ReasonKind[] = [
  'orders',
  'positions',
  'clients',
  'other',
  'watchlist',
  'linger',
]

/** The reason of a subscriber name. */
export function subscriberReason(name: string): Reason {
  const kind: ReasonKind =
    name === 'order-cna'
      ? 'orders'
      : name === 'position'
        ? 'positions'
        : name === 'gateway' || name.startsWith('gateway-')
          ? 'clients'
          : 'other'
  return { kind, tier: REASON_TIER[kind], name }
}

/**
 * Every reason of a symbol, highest tier first: its subscribers (several `gateway-*` count as one
 * 看盘), the watchlist and lingering.
 */
export function symbolReasons(s: QuoteFetchSymbol): Reason[] {
  const out: Reason[] = []
  for (const name of s.subscribers ?? []) {
    const r = subscriberReason(name)
    if (r.kind !== 'other' && out.some((o) => o.kind === r.kind)) continue
    out.push(r)
  }
  if (s.watchlist) {
    out.push({
      kind: 'watchlist',
      tier: REASON_TIER.watchlist,
      name: 'watchlist',
    })
  }
  if (s.lingering_until_us !== null && s.lingering_until_us !== undefined) {
    out.push({ kind: 'linger', tier: REASON_TIER.linger, name: 'linger' })
  }
  return out.sort(
    (a, b) =>
      a.tier - b.tier ||
      REASON_ORDER.indexOf(a.kind) - REASON_ORDER.indexOf(b.kind) ||
      a.name.localeCompare(b.name)
  )
}

/** A reason as shown: `委托`, `持仓`, … ; another subscriber by its name. */
export function reasonText(lang: Lang, r: Reason): string {
  return r.kind === 'other' ? r.name : translate(lang, `quote.reason.${r.kind}`)
}

/** Whether a number is one of the tiers. */
export function isTier(n: number | null | undefined): n is Tier {
  return (TIERS as readonly number[]).includes(n as number)
}

/**
 * A symbol's tier: kunlun-quote's `tier`; for an active symbol without one, that of its highest
 * reason; `null` for an inactive symbol.
 */
export function symbolTier(s: QuoteFetchSymbol): number | null {
  if (s.tier !== null && s.tier !== undefined) return s.tier
  if (!s.active) return null
  return symbolReasons(s)[0]?.tier ?? null
}

/** A tier as shown: `委托`, `持仓`, `看盘`, `固定关注`, `延迟停抓`; another number as it is. */
export function tierText(lang: Lang, tier: number | null | undefined): string {
  if (tier === null || tier === undefined) return '—'
  return isTier(tier) ? translate(lang, `quote.tier.${tier}`) : String(tier)
}

/** Active symbols per tier; an active symbol without a tier counts in `none`. */
export function tierCounts(s: QuoteFetchStatus): {
  byTier: Record<Tier, number>
  none: number
  active: number
} {
  const byTier: Record<Tier, number> = { 1: 0, 2: 0, 3: 0, 4: 0, 5: 0 }
  let none = 0
  let active = 0
  for (const sym of s.symbols ?? []) {
    if (!sym.active) continue
    active++
    const tier = symbolTier(sym)
    if (isTier(tier)) byTier[tier]++
    else none++
  }
  return { byTier, none, active }
}

// ========== Capacity ==========

/** The round budget `C × 1000 × (100 − r) / 100` in milliseconds. */
export function budgetMs(cycleS: number, reservePct: number): number {
  return Math.floor((cycleS * 1000 * (100 - reservePct)) / 100)
}

/** The symbols a cycle fetches without stretching: `⌊B(C) ÷ m⌋`. */
export function capacityOf(
  cycleS: number,
  reservePct: number,
  minIntervalMs: number
): number {
  return minIntervalMs > 0
    ? Math.floor(budgetMs(cycleS, reservePct) / minIntervalMs)
    : 0
}

/** Regular rounds of a day for a cycle: per fetch window `window ÷ C − 1` (its end is a sweep). */
export function regularRoundsPerDay(cycleS: number): number {
  if (!(cycleS > 0)) return 0
  return FETCH_WINDOWS_S.reduce(
    (n, w) => n + Math.max(0, Math.floor(w / cycleS) - 1),
    0
  )
}

/**
 * The longest time from a bar's end until it is fetched, in seconds: a bar that ends `C − P`
 * after a cycle boundary waits for the next boundary, the settle time and a whole round budget
 * (`(C − P) + settle + B(C)`: 300 s for 300, 870 s for 600, 1,440 s for 900 with the defaults).
 */
export function maxDelayS(
  cycleS: number,
  barPeriodS: number,
  settleS: number,
  reservePct: number
): number {
  return (
    Math.max(0, cycleS - barPeriodS) +
    settleS +
    budgetMs(cycleS, reservePct) / 1000
  )
}

/** The count use `N × m ÷ B(C)` of the active symbols at the configured cycle. */
export function countUse(s: QuoteFetchStatus): number | null {
  return ratio(
    s.capacity.active * s.settings.min_interval_ms,
    s.capacity.budget_ms
  )
}

/** The time use of a round: `need_ms ÷ budget_ms`. */
export function roundUse(r: QuoteFetchRound, budget: number): number | null {
  return ratio(r.need_ms, budget)
}

/**
 * The trading day whose rounds the page shows: today's when it has any, else the newest day with
 * rounds (the previous trading day before today's first round); `null` without rounds.
 */
export function roundsDay(s: QuoteFetchStatus): number | null {
  const days = (s.rounds ?? []).map((r) => r.trading_day)
  if (days.length === 0) return null
  return days.includes(s.trading_day) ? s.trading_day : Math.max(...days)
}

/** The rounds of the shown day, oldest first. */
export function dayRounds(s: QuoteFetchStatus): QuoteFetchRound[] {
  const day = roundsDay(s)
  return day === null ? [] : s.rounds.filter((r) => r.trading_day === day)
}

/** Tone of a finished round: red when it ran past a boundary, else by its time use. */
export function roundTone(r: QuoteFetchRound, budget: number): QuoteTone {
  if (r.overrun_skipped > 0) return 'bad'
  return shareTone(roundUse(r, budget))
}

/** P95 and largest time use of the shown day's regular rounds. */
export function timeUse(s: QuoteFetchStatus): {
  p95: number | null
  max: number | null
  rounds: number
} {
  const uses = dayRounds(s)
    .filter((r) => r.kind === 'regular')
    .map((r) => roundUse(r, s.capacity.budget_ms))
    .filter((u): u is number => u !== null)
  return {
    p95: percentile(uses, 95),
    max: uses.length > 0 ? Math.max(...uses) : null,
    rounds: uses.length,
  }
}

/** Whether a round ran past a regular boundary today or on the shown day. */
export function hadOverrun(s: QuoteFetchStatus): boolean {
  return (
    (s.today?.overruns ?? 0) > 0 ||
    dayRounds(s).some((r) => r.overrun_skipped > 0)
  )
}

/** Whether the cycle is stretched now or was today or on the shown day. */
export function wasStretched(s: QuoteFetchStatus): boolean {
  const cycle = s.settings.cycle_s
  return (
    s.capacity.effective_cycle_s > cycle ||
    (s.today?.stretched_s ?? 0) > 0 ||
    dayRounds(s).some(
      (r) => r.kind === 'regular' && r.effective_cycle_s > cycle
    )
  )
}

// ========== Sources ==========

/** Requests of a source today. */
export function sourceRequests(src: QuoteFetchSource): number {
  const d = src.today
  return d.ok + d.unknown + d.empty + d.anomaly + d.blocked
}

/** Share of a source's requests today that failed (`anomaly` and `blocked`). */
export function sourceFailureRate(src: QuoteFetchSource): number | null {
  return ratio(src.today.anomaly + src.today.blocked, sourceRequests(src))
}

/** Share of a source's requests today answered with bars. */
export function sourceSuccessRate(src: QuoteFetchSource): number | null {
  return ratio(src.today.ok, sourceRequests(src))
}

/** The primary source (the first one when none is marked). */
export function primarySource(s: QuoteFetchStatus): QuoteFetchSource | null {
  return s.sources.find((x) => x.role === 'primary') ?? s.sources[0] ?? null
}

/**
 * The sources in chain order: by `rank` (0 the primary, then the fallbacks); a source without a
 * rank keeps its place among those of the same rank.
 */
export function sourcesByRank(s: QuoteFetchStatus): QuoteFetchSource[] {
  return s.sources
    .map((src, i) => ({ src, i }))
    .sort((a, b) => (a.src.rank ?? 0) - (b.src.rank ?? 0) || a.i - b.i)
    .map((x) => x.src)
}

/** Names of the fallback sources. */
export function fallbackNames(s: QuoteFetchStatus): Set<string> {
  return new Set(
    s.sources.filter((x) => x.role === 'fallback').map((x) => x.name)
  )
}

// ========== After-close revision ==========

/**
 * The after-close revision as one line of the sources card: `上交所 15:20 已完成，改 N / 标 M /
 * 失败 K`; with the day of the counts when they belong to another day than the status
 * (`…；2026-11-13 改 …`); the source, time and state alone before the first run; `已关闭`
 * while it is off. `null` from a kunlun-quote without it.
 */
export function reviseLine(lang: Lang, s: QuoteFetchStatus): string | null {
  const r = s.revise
  if (!r) return null
  const state = quoteText(lang, 'revise.state', r.state)
  if (r.state === 'off' || !r.enabled) {
    return quoteText(lang, 'revise.state', 'off')
  }
  const base = {
    source: quoteText(lang, 'sourceName', r.source),
    at: r.at,
    state,
  }
  if (r.day === null || r.day === undefined) {
    return translate(lang, 'quote.revise.lineNone', base)
  }
  const counts = {
    changed: r.changed,
    relabeled: r.relabeled,
    failed: r.failed,
  }
  return r.day === s.trading_day
    ? translate(lang, 'quote.revise.line', { ...base, ...counts })
    : translate(lang, 'quote.revise.lineDay', {
        ...base,
        ...counts,
        day: formatYmd(r.day),
      })
}

/** `YYYYMMDD` as `YYYY-MM-DD`. */
function formatYmd(day: number): string {
  const s = String(day)
  return s.length === 8 ? `${s.slice(0, 4)}-${s.slice(4, 6)}-${s.slice(6)}` : s
}

/**
 * Tone of the revision: done green, given up red, waiting for a retry yellow, running blue,
 * otherwise grey; a failing symbol on a finished day makes it yellow at least.
 */
export function reviseTone(r: QuoteFetchRevise | null | undefined): QuoteTone {
  if (!r || !r.enabled) return 'muted'
  switch (r.state) {
    case 'done':
      return 'ok'
    case 'failed':
      return 'bad'
    case 'waiting':
      return 'warn'
    case 'running':
      return 'info'
    default:
      return r.failed > 0 ? 'warn' : 'muted'
  }
}

/** Share of all requests today the fallback sources made. */
export function fallbackShare(s: QuoteFetchStatus): number | null {
  const all = s.sources.reduce((n, x) => n + sourceRequests(x), 0)
  const fallback = s.sources
    .filter((x) => x.role === 'fallback')
    .reduce((n, x) => n + sourceRequests(x), 0)
  return ratio(fallback, all)
}

/** Tone of a source: its breaker, and whether it fails more than allowed. */
export function sourceTone(src: QuoteFetchSource): QuoteTone {
  if (src.breaker.state === 'open') return 'bad'
  if (src.breaker.state === 'half_open') return 'warn'
  const rate = sourceFailureRate(src)
  if (
    rate !== null &&
    rate > SOURCE_FAILURE_LIMIT &&
    sourceRequests(src) >= SOURCE_MIN_REQUESTS
  ) {
    return 'warn'
  }
  return src.serving ? 'ok' : 'muted'
}

/** Whether the sources rather than the capacity are the problem, and why. */
export type SourceHealth = {
  problem: boolean
  /** The source with the highest failure share among those with enough requests */
  worst: string | null
  /** Its failure share */
  failure: number | null
  /** Share of all requests the fallback made; `null` with too few requests */
  fallback: number | null
}

/**
 * Source health: a problem when a source with at least {@link SOURCE_MIN_REQUESTS} requests
 * today fails more than 5 % of them, or the fallback made more than 20 % of at least as many
 * requests.
 */
export function sourceHealth(s: QuoteFetchStatus): SourceHealth {
  let worst: string | null = null
  let failure: number | null = null
  for (const src of s.sources) {
    if (sourceRequests(src) < SOURCE_MIN_REQUESTS) continue
    const rate = sourceFailureRate(src)
    if (rate !== null && (failure === null || rate > failure)) {
      failure = rate
      worst = src.name
    }
  }
  const total = s.sources.reduce((n, x) => n + sourceRequests(x), 0)
  const fallback = total >= SOURCE_MIN_REQUESTS ? fallbackShare(s) : null
  const problem =
    (failure !== null && failure > SOURCE_FAILURE_LIMIT) ||
    (fallback !== null && fallback > FALLBACK_SHARE_LIMIT)
  return { problem, worst, failure, fallback }
}

/**
 * `ē`: the time one request takes in the capacity model, `max(m, P95)` of the primary source's
 * durations today (`m` while it has none).
 */
export function requestMs(s: QuoteFetchStatus): number {
  const p95 = primarySource(s)?.today.latency_ms.p95 ?? 0
  return Math.max(s.settings.min_interval_ms, p95)
}

/** About how many more symbols fit the configured cycle: `⌊budget_ms ÷ ē⌋ − active`, at least 0. */
export function headroom(s: QuoteFetchStatus): number | null {
  const e = requestMs(s)
  if (!(e > 0)) return null
  return Math.max(0, Math.floor(s.capacity.budget_ms / e) - s.capacity.active)
}

// ========== What-if ==========

/** One cycle of the what-if table. */
export type WhatIfRow = {
  cycleS: number
  /** The configured cycle */
  current: boolean
  budgetMs: number
  capacity: number
  countUse: number | null
  /** Projected from `ē` */
  timeUse: number | null
  /** Regular rounds and the two sweeps */
  requestsPerSymbol: number
  maxDelayS: number
}

/** The active symbols at 300, 600 and 900 seconds. */
export function whatIf(s: QuoteFetchStatus): WhatIfRow[] {
  const { min_interval_ms: m, reserve_pct: r } = s.settings
  const n = s.capacity.active
  const e = requestMs(s)
  return WHAT_IF_CYCLES.map((c) => {
    const b = budgetMs(c, r)
    return {
      cycleS: c,
      current: c === s.settings.cycle_s,
      budgetMs: b,
      capacity: capacityOf(c, r, m),
      countUse: ratio(n * m, b),
      timeUse: ratio(n * e, b),
      requestsPerSymbol: regularRoundsPerDay(c) + SWEEPS_PER_DAY,
      maxDelayS: maxDelayS(c, s.settings.bar_period_s, s.settings.settle_s, r),
    }
  })
}

/** One row of the cumulative table: the active symbols of the tiers up to `upTo`. */
export type TierStep = {
  /** The lowest tier included; `all` for every active symbol */
  upTo: 1 | 2 | 3 | 4 | 'all'
  symbols: number
  /** Projected time use per cycle of {@link WHAT_IF_CYCLES} */
  timeUse: (number | null)[]
}

/**
 * The time use of the tiers added one by one (委托, ＋持仓, ＋看盘, ＋固定关注, 全部): how much of
 * a cycle the higher tiers need alone, the ground of the shedding order.
 */
export function cumulativeTiers(s: QuoteFetchStatus): TierStep[] {
  const { byTier, active } = tierCounts(s)
  const e = requestMs(s)
  const r = s.settings.reserve_pct
  const uses = (n: number) =>
    WHAT_IF_CYCLES.map((c) => ratio(n * e, budgetMs(c, r)))
  const steps: TierStep[] = []
  let n = 0
  for (const tier of [1, 2, 3, 4] as const) {
    n += byTier[tier]
    steps.push({ upTo: tier, symbols: n, timeUse: uses(n) })
  }
  steps.push({ upTo: 'all', symbols: active, timeUse: uses(active) })
  return steps
}

// ========== Bar delay ==========

/** The bar age of a symbol's newest answer with bars. */
export function lastBarLag(s: QuoteFetchSymbol): number | null {
  for (let i = (s.recent ?? []).length - 1; i >= 0; i--) {
    const r = s.recent[i]
    if (
      r.outcome === 'ok' &&
      r.bar_lag_s !== null &&
      r.bar_lag_s !== undefined
    ) {
      return r.bar_lag_s
    }
  }
  return null
}

/** P95 of the bar age of one tier's active symbols (or all of them). */
export type TierLag = {
  tier: Tier | 'all'
  symbols: number
  p95: number | null
}

/** P95 of the bar age per tier and over every active symbol; tiers without active symbols left out. */
export function barLagByTier(s: QuoteFetchStatus): TierLag[] {
  const lags = new Map<Tier, number[]>()
  const counts = new Map<Tier, number>()
  const all: number[] = []
  for (const sym of s.symbols ?? []) {
    if (!sym.active) continue
    const tier = symbolTier(sym)
    const lag = lastBarLag(sym)
    if (isTier(tier)) counts.set(tier, (counts.get(tier) ?? 0) + 1)
    if (lag === null) continue
    all.push(lag)
    if (isTier(tier)) lags.set(tier, [...(lags.get(tier) ?? []), lag])
  }
  const out: TierLag[] = TIERS.filter((t) => counts.has(t)).map((t) => ({
    tier: t,
    symbols: counts.get(t) ?? 0,
    p95: percentile(lags.get(t) ?? [], 95),
  }))
  out.push({
    tier: 'all',
    symbols: [...counts.values()].reduce((a, b) => a + b, 0),
    p95: percentile(all, 95),
  })
  return out
}

// ========== Advice ==========

/** What the page advises. */
export type AdviceKind = 'ok' | 'near' | 'over' | 'source'

/** The advice line and what it rests on. */
export type Advice = {
  kind: AdviceKind
  tone: QuoteTone
  countUse: number | null
  timeUseP95: number | null
  overrun: boolean
  stretched: boolean
  source: SourceHealth
  /** About how many more symbols fit the configured cycle */
  headroom: number | null
  /** 委托 and 持仓 together at the configured cycle (what remains after shedding 看盘 and below) */
  core: { symbols: number; timeUse: number | null }
  /** The longer cycles, shortest first (none at the longest) */
  longer: WhatIfRow[]
}

/**
 * The advice: a source problem first (fix the sources, keep the cycle); otherwise the worst of
 * the count use, the time use (P95 of the regular rounds) and an overrun or stretch: green is
 * enough, yellow near the limit, red over it. Near and over the limit the page lists the
 * shedding order: lower the 看盘 quota first (`core` tells whether 委托 and 持仓 fit), then the
 * longer cycles (`longer`), 900 seconds only as the last resort.
 */
export function advise(s: QuoteFetchStatus): Advice {
  const cu = countUse(s)
  const tu = timeUse(s)
  const overrun = hadOverrun(s)
  const stretched = wasStretched(s)
  const source = sourceHealth(s)
  const tone = worstTone(
    shareTone(cu),
    shareTone(tu.p95),
    overrun || stretched ? 'bad' : 'ok'
  )
  const kind: AdviceKind = source.problem
    ? 'source'
    : tone === 'bad'
      ? 'over'
      : tone === 'warn'
        ? 'near'
        : 'ok'
  const rows = whatIf(s)
  const at = WHAT_IF_CYCLES.indexOf(
    s.settings.cycle_s as (typeof WHAT_IF_CYCLES)[number]
  )
  const longer = rows.filter((r) => r.cycleS > s.settings.cycle_s)
  const steps = cumulativeTiers(s)
  const core = steps.find((x) => x.upTo === 2)
  return {
    kind,
    tone: kind === 'source' ? 'warn' : tone,
    countUse: cu,
    timeUseP95: tu.p95,
    overrun,
    stretched,
    source,
    headroom: headroom(s),
    core: {
      symbols: core?.symbols ?? 0,
      timeUse:
        at >= 0
          ? (core?.timeUse[at] ?? null)
          : ratio((core?.symbols ?? 0) * requestMs(s), s.capacity.budget_ms),
    },
    longer,
  }
}

// ========== Symbols ==========

/** The state of a symbol in the schedule table. */
export type SymbolState =
  | 'normal'
  | 'first'
  | 'history'
  | 'unknown'
  | 'no_bars'
  | 'stopped'

/** Every symbol state, in the order of the filter. */
export const SYMBOL_STATES: SymbolState[] = [
  'normal',
  'first',
  'history',
  'unknown',
  'no_bars',
  'stopped',
]

/**
 * A symbol's state: 已停抓 when inactive, 代码未知 for a code the sources do not know, 等待首抓
 * before its first fetch, 无K线 after {@link NO_BARS_STREAK} answers without bars in a row
 * (perhaps suspended), 历史补抓中 while its history fetch is due or running, else 正常.
 */
export function symbolState(s: QuoteFetchSymbol): SymbolState {
  if (!s.active) return 'stopped'
  if (s.unknown) return 'unknown'
  if (s.last_fetch_us === null || s.last_fetch_us === undefined) return 'first'
  if (s.empty_streak >= NO_BARS_STREAK) return 'no_bars'
  if (s.history === 'due' || s.history === 'running') return 'history'
  return 'normal'
}

/** Tone of a symbol state. */
export function symbolStateTone(state: SymbolState): QuoteTone {
  switch (state) {
    case 'normal':
      return 'ok'
    case 'first':
    case 'history':
      return 'info'
    case 'unknown':
    case 'no_bars':
      return 'warn'
    default:
      return 'muted'
  }
}

const FAILED = new Set(['anomaly', 'blocked'])

/**
 * Whether an active symbol shows an anomaly: an unknown code, no bars, a failed last request, or
 * a failed request today.
 */
export function isAnomalous(s: QuoteFetchSymbol): boolean {
  return (
    s.active &&
    (s.unknown ||
      s.empty_streak >= NO_BARS_STREAK ||
      FAILED.has(s.last_outcome) ||
      (s.today?.failed ?? 0) > 0)
  )
}

/** Tone of an outcome: green with bars (yellow from a fallback), grey without, red failed. */
export function outcomeTone(
  outcome: string,
  source: string,
  fallbacks: Set<string>
): QuoteTone {
  if (FAILED.has(outcome)) return 'bad'
  if (outcome === 'ok') return fallbacks.has(source) ? 'warn' : 'ok'
  return 'muted'
}

/** Tone of one of a symbol's newest requests. */
export function recentTone(
  r: QuoteFetchRecent,
  fallbacks: Set<string>
): QuoteTone {
  return outcomeTone(r.outcome, r.source, fallbacks)
}

/** A symbol's share of today's requests answered with bars. */
export function symbolSuccessRate(s: QuoteFetchSymbol): number | null {
  return ratio(s.today?.ok ?? 0, s.today?.fetches ?? 0)
}

/** The schedule table's sort orders. */
export type SymbolSort = 'tier' | 'next' | 'symbol'

/** Filters of the schedule table. */
export type SymbolFilter = {
  /** Code prefix, code or a part of the name */
  search?: string
  /** Only symbols of this tier */
  tier?: number | null
  state?: SymbolState | null
  anomalies?: boolean
}

/**
 * The symbols the table lists: matching the filter (`nameOf` gives the instrument name searched
 * besides the code), sorted by tier (inactive last), by next fetch (none last) or by code.
 */
export function filterSymbols(
  symbols: QuoteFetchSymbol[],
  f: SymbolFilter,
  sort: SymbolSort = 'tier',
  nameOf: (symbol: string) => string | null | undefined = () => null
): QuoteFetchSymbol[] {
  const q = (f.search ?? '').trim().toLowerCase()
  const out = symbols.filter((s) => {
    if (q) {
      const name = (nameOf(s.symbol) ?? '').toLowerCase()
      if (!s.symbol.includes(q) && !name.includes(q)) return false
    }
    if (f.tier !== null && f.tier !== undefined && symbolTier(s) !== f.tier) {
      return false
    }
    if (f.state && symbolState(s) !== f.state) return false
    if (f.anomalies && !isAnomalous(s)) return false
    return true
  })
  const last = Number.MAX_SAFE_INTEGER
  const key =
    sort === 'next'
      ? (s: QuoteFetchSymbol) => s.next_fetch_us ?? last
      : sort === 'tier'
        ? (s: QuoteFetchSymbol) => symbolTier(s) ?? last
        : () => 0
  return out.sort((a, b) => key(a) - key(b) || a.symbol.localeCompare(b.symbol))
}

// ========== Times and durations ==========

/**
 * A time of the status: `HH:MM:SS` on the display date of `asOfUs`, `MM-DD HH:MM` on another
 * day; `—` when absent.
 */
export function clockText(
  us: number | null | undefined,
  asOfUs: number,
  tz: string = getDisplayTz()
): string {
  if (us === null || us === undefined || !(us > 0)) return '—'
  const t = formatUs(us, 'en', tz)
  if (t === '—') return t
  return t.slice(0, 10) === formatUs(asOfUs, 'en', tz).slice(0, 10)
    ? t.slice(11)
    : `${t.slice(5, 10)} ${t.slice(11, 16)}`
}

/** `HH:MM` of a time on the display date of `asOfUs`, `MM-DD HH:MM` on another day. */
export function shortClockText(
  us: number | null | undefined,
  asOfUs: number,
  tz: string = getDisplayTz()
): string {
  const t = clockText(us, asOfUs, tz)
  return /^\d{2}:\d{2}:\d{2}$/.test(t) ? t.slice(0, 5) : t
}

/**
 * The note on the day's counts, which start over at midnight and when kunlun-quote restarts:
 * `自 HH:MM 启动起` after a restart today, `自 00:00 起` otherwise.
 */
export function sinceText(
  lang: Lang,
  sinceUs: number,
  asOfUs: number,
  tz: string = getDisplayTz()
): string {
  const time = shortClockText(sinceUs, asOfUs, tz)
  const midnight = formatUs(sinceUs, 'en', QUOTE_TZ).slice(11) === '00:00:00'
  return translate(lang, midnight ? 'quote.sinceDay' : 'quote.sinceStart', {
    time,
  })
}

/** A duration in seconds: `52 秒`, `2 分 10 秒`, `5 分钟`, `1 小时 5 分`; `—` when absent. */
export function durationText(
  lang: Lang,
  seconds: number | null | undefined
): string {
  if (seconds === null || seconds === undefined || !Number.isFinite(seconds)) {
    return '—'
  }
  const s = Math.max(0, Math.round(seconds))
  if (s < 60) return translate(lang, 'quote.dur.s', { n: s })
  if (s < 3600) {
    const m = Math.floor(s / 60)
    const rest = s % 60
    return rest === 0
      ? translate(lang, 'quote.dur.m', { m })
      : translate(lang, 'quote.dur.ms', { m, s: rest })
  }
  return translate(lang, 'quote.dur.h', {
    h: Math.floor(s / 3600),
    m: Math.floor((s % 3600) / 60),
  })
}

/** The longest delay of a cycle in minutes, to one decimal: `约 14.5 分钟`. */
export function delayMinutesText(lang: Lang, seconds: number): string {
  return translate(lang, 'quote.whatif.delayValue', {
    n: Number((seconds / 60).toFixed(1)),
  })
}

/** A share as a whole percentage (`46%`); `—` when absent. */
export function pctText(share: number | null | undefined): string {
  if (share === null || share === undefined || !Number.isFinite(share)) {
    return '—'
  }
  return `${Math.round(share * 100)}%`
}

/** Milliseconds as `640 ms`, grouped; `—` when absent. */
export function msText(ms: number | null | undefined): string {
  if (ms === null || ms === undefined || !Number.isFinite(ms)) return '—'
  return `${String(Math.round(ms)).replace(/\B(?=(\d{3})+(?!\d))/g, ',')} ms`
}

/**
 * The newest bar and its delay: the bar's end and `as_of − end` in seconds; `forming` when the
 * bar ends after `as_of` (it is still forming).
 */
export function newestBar(
  s: QuoteFetchSymbol,
  asOfUs: number
): { endUs: number; delayS: number; forming: boolean } | null {
  if (s.newest_bar_us === null || s.newest_bar_us === undefined) return null
  const delay = Math.floor((asOfUs - s.newest_bar_us) / 1_000_000)
  return {
    endUs: s.newest_bar_us,
    delayS: Math.max(0, delay),
    forming: delay < 0,
  }
}

// ========== Rounds ==========

/** One bar of the round chart. */
export type RoundPoint = {
  key: string
  /** `HH:MM` of the scheduled start */
  label: string
  kind: string
  /** Time use in percent */
  use: number
  tone: QuoteTone
  round: QuoteFetchRound
}

/** The shown day's rounds as bars of their time use, oldest first. */
export function roundPoints(s: QuoteFetchStatus): RoundPoint[] {
  const budget = s.capacity.budget_ms
  return dayRounds(s).map((r) => ({
    key: `${r.trading_day}|${r.started_us}`,
    label: r.at.slice(0, 5),
    kind: r.kind,
    use: Math.round((roundUse(r, budget) ?? 0) * 1000) / 10,
    tone: roundTone(r, budget),
    round: r,
  }))
}
