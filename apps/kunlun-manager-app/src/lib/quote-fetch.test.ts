import { describe, expect, it } from 'vitest'
import {
  advise,
  barLagByTier,
  budgetMs,
  capacityOf,
  clockText,
  countUse,
  cumulativeTiers,
  dayRounds,
  delayMinutesText,
  durationText,
  fallbackNames,
  fallbackShare,
  filterSymbols,
  hadOverrun,
  headroom,
  isAnomalous,
  isNotServed,
  lastBarLag,
  marketTone,
  maxDelayS,
  msText,
  newestBar,
  outcomeTone,
  pctText,
  percentile,
  primarySource,
  quoteText,
  reasonText,
  recentTone,
  refreshInterval,
  regularRoundsPerDay,
  requestMs,
  reviseLine,
  reviseTone,
  roundPoints,
  roundTone,
  roundsDay,
  shortClockText,
  sinceText,
  sourceFailureRate,
  sourceHealth,
  sourceRequests,
  sourcesByRank,
  sourceSuccessRate,
  sourceTone,
  subscriberReason,
  symbolReasons,
  symbolState,
  symbolStateTone,
  symbolSuccessRate,
  symbolTier,
  tierCounts,
  tierText,
  timeUse,
  shareTone,
  wasStretched,
  whatIf,
  worstTone,
  QUOTE_REFRESH_MS,
} from './quote-fetch'
import type {
  QuoteFetchRecent,
  QuoteFetchRevise,
  QuoteFetchRound,
  QuoteFetchSource,
  QuoteFetchStatus,
  QuoteFetchSymbol,
} from './types'

const TZ = 'Asia/Shanghai'

/** UTC microseconds of `HH:MM:SS` on 2026-11-`day` in Shanghai. */
function sh(h: number, m: number, s = 0, day = 16): number {
  return Date.UTC(2026, 10, day, h - 8, m, s) * 1000
}

function source(over: Partial<QuoteFetchSource> = {}): QuoteFetchSource {
  return {
    name: 'eastmoney',
    role: 'primary',
    serving: true,
    breaker: {
      state: 'closed',
      until_us: null,
      consecutive: 0,
      backoff_s: 30,
      trips: 0,
      last_reason: null,
    },
    clock_skew_ms: 812,
    today: {
      ok: 100,
      unknown: 0,
      empty: 0,
      anomaly: 0,
      blocked: 0,
      trips: 0,
      latency_ms: { p50: 200, p95: 640, max: 900, buckets: [] },
    },
    ...over,
  }
}

function sourceDay(
  counts: Partial<QuoteFetchSource['today']>,
  p95: number | null = 640
): QuoteFetchSource['today'] {
  return {
    ok: 0,
    unknown: 0,
    empty: 0,
    anomaly: 0,
    blocked: 0,
    trips: 0,
    latency_ms: { p50: null, p95, max: null, buckets: [] },
    ...counts,
  }
}

function round(over: Partial<QuoteFetchRound> = {}): QuoteFetchRound {
  return {
    trading_day: 20261116,
    kind: 'regular',
    at: '10:00:30',
    started_us: sh(10, 0, 30),
    ended_us: sh(10, 4, 56),
    symbols: 123,
    spacing_ms: 2195,
    effective_cycle_s: 300,
    need_ms: 140_400,
    max_late_ms: 800,
    ok: 122,
    unknown: 0,
    empty: 0,
    anomaly: 1,
    skipped: 0,
    fallback: 1,
    first: 0,
    overrun_skipped: 0,
    end: 'done',
    ...over,
  }
}

function recent(over: Partial<QuoteFetchRecent> = {}): QuoteFetchRecent {
  return {
    t_us: sh(10, 1),
    job: 'round',
    source: 'eastmoney',
    outcome: 'ok',
    ms: 190,
    late_ms: 0,
    bar_lag_s: 60,
    ...over,
  }
}

function symbol(over: Partial<QuoteFetchSymbol> = {}): QuoteFetchSymbol {
  return {
    symbol: '600519',
    exchange: 'sse',
    active: true,
    tier: 3,
    subscribers: ['gateway'],
    watchlist: false,
    lingering_until_us: null,
    unknown: false,
    empty_streak: 0,
    history: 'done',
    last_fetch_us: sh(10, 1),
    last_success_us: sh(10, 1),
    last_outcome: 'ok',
    last_source: 'eastmoney',
    next_fetch_us: sh(10, 6),
    next_fetch_estimated: true,
    newest_bar_us: sh(10, 5),
    fresh_until_us: sh(10, 11),
    today: { fetches: 10, ok: 10, failed: 0, avg_ms: 210, max_ms: 900 },
    recent: [recent()],
    ...over,
  }
}

/** `n` active symbols of one tier, codes from `start`. */
function symbols(n: number, tier: number, start: number): QuoteFetchSymbol[] {
  const subs: Record<number, string[]> = {
    1: ['order-cna'],
    2: ['position'],
    3: ['gateway'],
    4: [],
    5: [],
  }
  return Array.from({ length: n }, (_, i) =>
    symbol({
      symbol: String(start + i).padStart(6, '0'),
      tier,
      subscribers: subs[tier] ?? [],
      watchlist: tier === 4,
      lingering_until_us: tier === 5 ? sh(15, 0) : null,
    })
  )
}

function status(over: Partial<QuoteFetchStatus> = {}): QuoteFetchStatus {
  return {
    market: 'cna',
    as_of_us: sh(10, 7),
    trading_day: 20261116,
    state: 'open',
    settings: {
      cycle_s: 300,
      bar_period_s: 300,
      settle_s: 30,
      min_interval_ms: 1000,
      jitter_pct: 20,
      reserve_pct: 10,
      overflow: 'stretch',
      max_symbols: 0,
      request_timeout_ms: 5000,
      history_bars: 1536,
    },
    capacity: {
      budget_ms: 270_000,
      symbols: 270,
      active: 123,
      effective_cycle_s: 300,
      first_queue: 0,
      history_pending: 0,
    },
    round: null,
    next_round: { kind: 'regular', at: '10:10:30', at_us: sh(10, 10, 30) },
    rounds: [round()],
    today: {
      since_us: sh(0, 0),
      requests: 4321,
      overruns: 0,
      stretched_s: 0,
      max_active: 125,
      capacity_high_us: null,
      fallback: { primary_failed: 0, primary_paused: 0 },
    },
    sources: [
      source(),
      source({
        name: 'sina',
        role: 'fallback',
        today: sourceDay({ ok: 0 }, null),
      }),
    ],
    symbols: [],
    ...over,
  }
}

/** The layout's example: 10 orders, 35 positions, 70 watched only, 8 lingering. */
function mixed(): QuoteFetchSymbol[] {
  return [
    ...symbols(10, 1, 1),
    ...symbols(35, 2, 100),
    ...symbols(70, 3, 200),
    ...symbols(8, 5, 300),
  ]
}

describe('tones and percentiles', () => {
  it('colours a use green below 60 %, yellow up to 85 %, red above', () => {
    expect(shareTone(0)).toBe('ok')
    expect(shareTone(0.599)).toBe('ok')
    expect(shareTone(0.6)).toBe('warn')
    expect(shareTone(0.85)).toBe('warn')
    expect(shareTone(0.851)).toBe('bad')
    expect(shareTone(2)).toBe('bad')
    expect(shareTone(null)).toBe('muted')
    expect(shareTone(Number.NaN)).toBe('muted')
  })

  it('takes the worst tone, ignoring muted and info', () => {
    expect(worstTone()).toBe('ok')
    expect(worstTone('muted', 'info')).toBe('ok')
    expect(worstTone('ok', 'warn', 'muted')).toBe('warn')
    expect(worstTone('warn', 'bad', 'ok')).toBe('bad')
  })

  it('finds a percentile by the nearest rank', () => {
    const twenty = Array.from({ length: 20 }, (_, i) => i + 1)
    expect(percentile(twenty, 95)).toBe(19)
    expect(percentile(twenty, 50)).toBe(10)
    expect(percentile(twenty, 100)).toBe(20)
    expect(percentile([7], 95)).toBe(7)
    expect(percentile([3, 1, 2], 95)).toBe(3)
    expect(percentile([], 95)).toBeNull()
    expect(percentile([Number.NaN, 4], 95)).toBe(4)
  })
})

describe('capacity model', () => {
  it('computes the round budget and the capacity of each cycle', () => {
    expect(budgetMs(300, 10)).toBe(270_000)
    expect(budgetMs(600, 10)).toBe(540_000)
    expect(budgetMs(900, 10)).toBe(810_000)
    expect(capacityOf(300, 10, 1000)).toBe(270)
    expect(capacityOf(600, 10, 1000)).toBe(540)
    expect(capacityOf(900, 10, 1000)).toBe(810)
    expect(capacityOf(300, 10, 700)).toBe(385)
    expect(capacityOf(300, 10, 0)).toBe(0)
  })

  it('counts the regular rounds of a day and the requests per symbol', () => {
    expect(regularRoundsPerDay(300)).toBe(46)
    expect(regularRoundsPerDay(600)).toBe(22)
    expect(regularRoundsPerDay(900)).toBe(14)
    expect(regularRoundsPerDay(0)).toBe(0)
    expect(whatIf(status()).map((r) => r.requestsPerSymbol)).toEqual([
      48, 24, 16,
    ])
  })

  it('gives the longest bar delay of each cycle', () => {
    expect(maxDelayS(300, 300, 30, 10)).toBe(300)
    expect(maxDelayS(600, 300, 30, 10)).toBe(870)
    expect(maxDelayS(900, 300, 30, 10)).toBe(1440)
    expect(whatIf(status()).map((r) => r.maxDelayS)).toEqual([300, 870, 1440])
  })

  it('measures the count use against the round budget', () => {
    expect(countUse(status())).toBeCloseTo(123 / 270)
    const none = status({
      capacity: { ...status().capacity, budget_ms: 0 },
    })
    expect(countUse(none)).toBeNull()
  })

  it('takes ē from the primary source, at least the minimum interval', () => {
    expect(requestMs(status())).toBe(1000)
    const slow = status({
      sources: [source({ today: sourceDay({ ok: 50 }, 1500) })],
    })
    expect(requestMs(slow)).toBe(1500)
    const fallbackFirst = status({
      sources: [
        source({
          name: 'sina',
          role: 'fallback',
          today: sourceDay({ ok: 5 }, 3000),
        }),
        source({ today: sourceDay({ ok: 50 }, 1200) }),
      ],
    })
    expect(primarySource(fallbackFirst)?.name).toBe('eastmoney')
    expect(requestMs(fallbackFirst)).toBe(1200)
    expect(requestMs(status({ sources: [] }))).toBe(1000)
  })

  it('says how many more symbols fit: ⌊budget ÷ ē⌋ − active, at least 0', () => {
    expect(headroom(status())).toBe(147)
    const slow = status({
      sources: [source({ today: sourceDay({ ok: 50 }, 1500) })],
    })
    expect(headroom(slow)).toBe(57)
    const full = status({ capacity: { ...status().capacity, active: 300 } })
    expect(headroom(full)).toBe(0)
  })
})

describe('what-if', () => {
  it('projects capacity, count use and time use for 300, 600 and 900 seconds', () => {
    const s = status({
      sources: [source({ today: sourceDay({ ok: 50 }, 1500) })],
    })
    const rows = whatIf(s)
    expect(rows.map((r) => r.cycleS)).toEqual([300, 600, 900])
    expect(rows.map((r) => r.current)).toEqual([true, false, false])
    expect(rows.map((r) => r.capacity)).toEqual([270, 540, 810])
    expect(rows[0].countUse).toBeCloseTo(123_000 / 270_000)
    expect(rows[1].countUse).toBeCloseTo(123_000 / 540_000)
    expect(rows[2].countUse).toBeCloseTo(123_000 / 810_000)
    expect(rows[0].timeUse).toBeCloseTo((123 * 1500) / 270_000)
    expect(rows[2].timeUse).toBeCloseTo((123 * 1500) / 810_000)
  })

  it('marks the configured cycle', () => {
    const s = status({ settings: { ...status().settings, cycle_s: 600 } })
    expect(whatIf(s).map((r) => r.current)).toEqual([false, true, false])
  })

  it('adds the tiers up: orders, + positions, + watching, + fixed watchlist, all', () => {
    const s = status({
      symbols: [
        ...mixed(),
        symbol({ symbol: '999999', active: false, tier: null }),
      ],
    })
    const steps = cumulativeTiers(s)
    expect(steps.map((x) => x.upTo)).toEqual([1, 2, 3, 4, 'all'])
    expect(steps.map((x) => x.symbols)).toEqual([10, 45, 115, 115, 123])
    expect(steps[0].timeUse[0]).toBeCloseTo(10_000 / 270_000)
    expect(steps[1].timeUse[1]).toBeCloseTo(45_000 / 540_000)
    expect(steps[4].timeUse[2]).toBeCloseTo(123_000 / 810_000)
  })
})

describe('reasons and tiers', () => {
  it('names the subscribers', () => {
    expect(subscriberReason('order-cna')).toEqual({
      kind: 'orders',
      tier: 1,
      name: 'order-cna',
    })
    expect(subscriberReason('position').kind).toBe('positions')
    expect(subscriberReason('gateway').kind).toBe('clients')
    expect(subscriberReason('gateway-2')).toEqual({
      kind: 'clients',
      tier: 3,
      name: 'gateway-2',
    })
    expect(subscriberReason('gatewayx').kind).toBe('other')
    expect(subscriberReason('robot')).toEqual({
      kind: 'other',
      tier: 3,
      name: 'robot',
    })
  })

  it('lists a symbol’s reasons highest tier first, one 看盘 for several gateways', () => {
    const s = symbol({
      subscribers: ['gateway', 'gateway-2', 'order-cna', 'position', 'robot'],
      watchlist: true,
    })
    expect(symbolReasons(s).map((r) => r.kind)).toEqual([
      'orders',
      'positions',
      'clients',
      'other',
      'watchlist',
    ])
    const lingering = symbol({
      subscribers: [],
      lingering_until_us: sh(15, 0),
    })
    expect(symbolReasons(lingering).map((r) => r.kind)).toEqual(['linger'])
    expect(symbolReasons(symbol({ subscribers: [] }))).toEqual([])
  })

  it('shows reasons in both languages and another subscriber by its name', () => {
    const [orders, , clients, other, watch] = symbolReasons(
      symbol({
        subscribers: ['order-cna', 'position', 'gateway', 'robot'],
        watchlist: true,
      })
    )
    expect(reasonText('zh-CN', orders)).toBe('委托')
    expect(reasonText('zh-CN', clients)).toBe('看盘')
    expect(reasonText('zh-CN', watch)).toBe('固定关注')
    expect(reasonText('en', orders)).toBe('Orders')
    expect(reasonText('zh-CN', other)).toBe('robot')
    const linger = symbolReasons(
      symbol({ subscribers: [], lingering_until_us: 1 })
    )[0]
    expect(reasonText('zh-CN', linger)).toBe('延迟停抓')
    expect(reasonText('zh-CN', symbolReasons(symbol())[0])).toBe('看盘')
  })

  it('takes the tier from kunlun-quote, from the reasons without one, none when inactive', () => {
    expect(symbolTier(symbol({ tier: 2, subscribers: ['gateway'] }))).toBe(2)
    expect(symbolTier(symbol({ tier: null, subscribers: ['position'] }))).toBe(
      2
    )
    expect(symbolTier(symbol({ tier: null, subscribers: [] }))).toBeNull()
    expect(symbolTier(symbol({ tier: null, active: false }))).toBeNull()
    expect(tierText('zh-CN', 1)).toBe('委托')
    expect(tierText('zh-CN', 5)).toBe('延迟停抓')
    expect(tierText('en', 4)).toBe('Fixed watchlist')
    expect(tierText('zh-CN', 7)).toBe('7')
    expect(tierText('zh-CN', null)).toBe('—')
  })

  it('counts the active symbols per highest tier', () => {
    const s = status({
      symbols: [
        ...mixed(),
        symbol({ symbol: '000001', active: false, tier: null }),
        symbol({ symbol: '000002', tier: null, subscribers: [] }),
      ],
    })
    const c = tierCounts(s)
    expect(c.byTier).toEqual({ 1: 10, 2: 35, 3: 70, 4: 0, 5: 8 })
    expect(c.none).toBe(1)
    expect(c.active).toBe(124)
  })
})

describe('rounds', () => {
  it('shows today’s rounds, or the previous trading day before today’s first round', () => {
    const today = round()
    const before = round({
      trading_day: 20261113,
      started_us: sh(14, 0, 30, 13),
    })
    expect(roundsDay(status({ rounds: [before, today] }))).toBe(20261116)
    expect(dayRounds(status({ rounds: [before, today] }))).toEqual([today])
    expect(roundsDay(status({ rounds: [before] }))).toBe(20261113)
    expect(dayRounds(status({ rounds: [before] }))).toEqual([before])
    expect(roundsDay(status({ rounds: [] }))).toBeNull()
    expect(dayRounds(status({ rounds: [] }))).toEqual([])
  })

  it('takes the time use P95 and highest of the regular rounds only', () => {
    const rounds = [
      ...Array.from({ length: 20 }, (_, i) =>
        round({ started_us: sh(10, i), need_ms: 27_000 * (i + 1) })
      ),
      round({ kind: 'break_sweep', need_ms: 999_000 }),
      round({ trading_day: 20261113, need_ms: 900_000 }),
    ]
    const u = timeUse(status({ rounds }))
    expect(u.rounds).toBe(20)
    expect(u.p95).toBeCloseTo(1.9)
    expect(u.max).toBeCloseTo(2)
    expect(timeUse(status({ rounds: [] }))).toEqual({
      p95: null,
      max: null,
      rounds: 0,
    })
  })

  it('colours a round by its use, red when it ran past a boundary', () => {
    expect(roundTone(round({ need_ms: 100_000 }), 270_000)).toBe('ok')
    expect(roundTone(round({ need_ms: 200_000 }), 270_000)).toBe('warn')
    expect(roundTone(round({ need_ms: 240_000 }), 270_000)).toBe('bad')
    expect(
      roundTone(round({ need_ms: 10_000, overrun_skipped: 1 }), 270_000)
    ).toBe('bad')
  })

  it('makes the chart bars of the shown day', () => {
    const pts = roundPoints(
      status({
        rounds: [
          round({ trading_day: 20261113 }),
          round({ at: '10:05:30', need_ms: 135_000 }),
          round({ at: '11:30:30', kind: 'break_sweep', need_ms: 250_000 }),
        ],
      })
    )
    expect(pts.map((p) => p.label)).toEqual(['10:05', '11:30'])
    expect(pts.map((p) => p.use)).toEqual([50, 92.6])
    expect(pts.map((p) => p.tone)).toEqual(['ok', 'bad'])
    expect(pts[1].kind).toBe('break_sweep')
  })

  it('finds overruns and stretches of today or the shown day', () => {
    expect(hadOverrun(status())).toBe(false)
    expect(
      hadOverrun(status({ today: { ...status().today, overruns: 1 } }))
    ).toBe(true)
    expect(
      hadOverrun(status({ rounds: [round({ overrun_skipped: 2 })] }))
    ).toBe(true)
    expect(wasStretched(status())).toBe(false)
    expect(
      wasStretched(
        status({ capacity: { ...status().capacity, effective_cycle_s: 600 } })
      )
    ).toBe(true)
    expect(
      wasStretched(status({ today: { ...status().today, stretched_s: 300 } }))
    ).toBe(true)
    expect(
      wasStretched(status({ rounds: [round({ effective_cycle_s: 600 })] }))
    ).toBe(true)
  })
})

describe('sources', () => {
  it('counts requests and the failure and success shares', () => {
    const src = source({
      today: sourceDay({
        ok: 90,
        unknown: 2,
        empty: 3,
        anomaly: 4,
        blocked: 1,
      }),
    })
    expect(sourceRequests(src)).toBe(100)
    expect(sourceFailureRate(src)).toBeCloseTo(0.05)
    expect(sourceSuccessRate(src)).toBeCloseTo(0.9)
    expect(sourceFailureRate(source({ today: sourceDay({}) }))).toBeNull()
  })

  it('finds the fallback share of all requests', () => {
    const s = status({
      sources: [
        source({ today: sourceDay({ ok: 70, anomaly: 5 }) }),
        source({
          name: 'sina',
          role: 'fallback',
          today: sourceDay({ ok: 25 }),
        }),
      ],
    })
    expect(fallbackNames(s)).toEqual(new Set(['sina']))
    expect(fallbackShare(s)).toBeCloseTo(0.25)
  })

  it('counts every fallback of a chain and lists the chain by rank', () => {
    const s = status({
      sources: [
        source({
          name: 'sina',
          role: 'fallback',
          rank: 2,
          today: sourceDay({ ok: 10 }),
        }),
        source({ name: 'tencent', rank: 0, today: sourceDay({ ok: 80 }) }),
        source({
          name: 'eastmoney',
          role: 'fallback',
          rank: 1,
          today: sourceDay({ anomaly: 10 }),
        }),
      ],
    })
    expect(sourcesByRank(s).map((x) => x.name)).toEqual([
      'tencent',
      'eastmoney',
      'sina',
    ])
    expect(primarySource(s)?.name).toBe('tencent')
    expect(fallbackNames(s)).toEqual(new Set(['eastmoney', 'sina']))
    expect(fallbackShare(s)).toBeCloseTo(0.2)
    expect(outcomeTone('ok', 'sina', fallbackNames(s))).toBe('warn')
    expect(outcomeTone('ok', 'tencent', fallbackNames(s))).toBe('ok')
    // Without ranks the order stays as given.
    const older = status({
      sources: [
        source({ name: 'eastmoney' }),
        source({ name: 'sina', role: 'fallback' }),
      ],
    })
    expect(sourcesByRank(older).map((x) => x.name)).toEqual([
      'eastmoney',
      'sina',
    ])
  })

  it('calls a source problem above 5 % failures or 20 % fallback, with enough requests', () => {
    expect(sourceHealth(status()).problem).toBe(false)
    const failing = status({
      sources: [source({ today: sourceDay({ ok: 94, anomaly: 6 }) })],
    })
    expect(sourceHealth(failing)).toEqual({
      problem: true,
      worst: 'eastmoney',
      failure: 0.06,
      fallback: 0,
    })
    const atLimit = status({
      sources: [source({ today: sourceDay({ ok: 95, anomaly: 5 }) })],
    })
    expect(sourceHealth(atLimit).problem).toBe(false)
    const few = status({
      sources: [source({ today: sourceDay({ ok: 5, anomaly: 5 }) })],
    })
    expect(sourceHealth(few)).toEqual({
      problem: false,
      worst: null,
      failure: null,
      fallback: null,
    })
    const fallback = status({
      sources: [
        source({ today: sourceDay({ ok: 70 }) }),
        source({
          name: 'sina',
          role: 'fallback',
          today: sourceDay({ ok: 30 }),
        }),
      ],
    })
    expect(sourceHealth(fallback).problem).toBe(true)
    expect(sourceHealth(fallback).fallback).toBeCloseTo(0.3)
  })

  it('colours a source by its breaker and failures', () => {
    expect(sourceTone(source())).toBe('ok')
    expect(
      sourceTone(source({ breaker: { ...source().breaker, state: 'open' } }))
    ).toBe('bad')
    expect(
      sourceTone(
        source({ breaker: { ...source().breaker, state: 'half_open' } })
      )
    ).toBe('warn')
    expect(
      sourceTone(source({ today: sourceDay({ ok: 90, blocked: 10 }) }))
    ).toBe('warn')
    expect(sourceTone(source({ serving: false }))).toBe('muted')
  })
})

describe('advice', () => {
  it('says the cycle is enough with the headroom when everything is green', () => {
    const a = advise(status({ symbols: mixed() }))
    expect(a.kind).toBe('ok')
    expect(a.tone).toBe('ok')
    expect(a.headroom).toBe(147)
    expect(a.countUse).toBeCloseTo(123 / 270)
    expect(a.timeUseP95).toBeCloseTo(0.52)
    expect(a.core).toEqual({ symbols: 45, timeUse: 45_000 / 270_000 })
    expect(a.longer.map((r) => r.cycleS)).toEqual([600, 900])
  })

  it('is near the limit between 60 % and 85 %', () => {
    const count = status({ capacity: { ...status().capacity, active: 200 } })
    expect(advise(count).kind).toBe('near')
    expect(advise(count).tone).toBe('warn')
    const time = status({ rounds: [round({ need_ms: 200_000 })] })
    expect(advise(time).kind).toBe('near')
  })

  it('is over the capacity above 85 %, after an overrun or a stretch', () => {
    expect(
      advise(status({ capacity: { ...status().capacity, active: 240 } })).kind
    ).toBe('over')
    expect(advise(status({ rounds: [round({ need_ms: 240_000 })] })).kind).toBe(
      'over'
    )
    const overrun = advise(
      status({ today: { ...status().today, overruns: 1 } })
    )
    expect(overrun.kind).toBe('over')
    expect(overrun.tone).toBe('bad')
    expect(overrun.overrun).toBe(true)
    const stretched = advise(
      status({
        capacity: {
          ...status().capacity,
          active: 300,
          effective_cycle_s: 600,
        },
      })
    )
    expect(stretched.kind).toBe('over')
    expect(stretched.stretched).toBe(true)
  })

  it('puts a source problem first and keeps the cycle', () => {
    const s = status({
      capacity: { ...status().capacity, active: 240 },
      sources: [source({ today: sourceDay({ ok: 80, anomaly: 20 }) })],
    })
    const a = advise(s)
    expect(a.kind).toBe('source')
    expect(a.tone).toBe('warn')
    expect(a.source.worst).toBe('eastmoney')
    expect(a.source.failure).toBeCloseTo(0.2)
  })

  it('offers the longer cycles only, none at the longest', () => {
    const at600 = status({
      settings: { ...status().settings, cycle_s: 600 },
      capacity: { ...status().capacity, budget_ms: 540_000 },
    })
    expect(advise(at600).longer.map((r) => r.cycleS)).toEqual([900])
    const at900 = status({
      settings: { ...status().settings, cycle_s: 900 },
      capacity: { ...status().capacity, budget_ms: 810_000 },
    })
    expect(advise(at900).longer).toEqual([])
  })
})

describe('bar delay', () => {
  it('takes the newest answer with bars', () => {
    expect(
      lastBarLag(
        symbol({
          recent: [
            recent({ bar_lag_s: 40 }),
            recent({ bar_lag_s: 90 }),
            recent({ outcome: 'anomaly', bar_lag_s: null }),
            recent({ outcome: 'empty', bar_lag_s: null }),
          ],
        })
      )
    ).toBe(90)
    expect(lastBarLag(symbol({ recent: [] }))).toBeNull()
    expect(
      lastBarLag(symbol({ recent: [recent({ bar_lag_s: null })] }))
    ).toBeNull()
  })

  it('gives the P95 per tier and over every active symbol', () => {
    const orders = Array.from({ length: 20 }, (_, i) =>
      symbol({
        symbol: `1${String(i).padStart(5, '0')}`,
        tier: 1,
        subscribers: ['order-cna'],
        recent: [recent({ bar_lag_s: 30 + i })],
      })
    )
    const watched = symbol({
      symbol: '300001',
      tier: 3,
      recent: [recent({ bar_lag_s: 280 })],
    })
    const silent = symbol({ symbol: '300002', tier: 3, recent: [] })
    const stopped = symbol({
      symbol: '300003',
      active: false,
      tier: null,
      recent: [recent({ bar_lag_s: 9999 })],
    })
    const lags = barLagByTier(
      status({ symbols: [...orders, watched, silent, stopped] })
    )
    expect(lags).toEqual([
      { tier: 1, symbols: 20, p95: 48 },
      { tier: 3, symbols: 2, p95: 280 },
      { tier: 'all', symbols: 22, p95: 49 },
    ])
  })
})

describe('symbols', () => {
  it('names the state of a symbol by priority', () => {
    expect(symbolState(symbol())).toBe('normal')
    expect(symbolState(symbol({ active: false, unknown: true }))).toBe(
      'stopped'
    )
    expect(symbolState(symbol({ unknown: true, last_fetch_us: null }))).toBe(
      'unknown'
    )
    expect(symbolState(symbol({ last_fetch_us: null, history: 'due' }))).toBe(
      'first'
    )
    expect(symbolState(symbol({ empty_streak: 3, history: 'running' }))).toBe(
      'no_bars'
    )
    expect(symbolState(symbol({ empty_streak: 2 }))).toBe('normal')
    expect(symbolState(symbol({ history: 'running' }))).toBe('history')
    expect(symbolState(symbol({ history: 'due' }))).toBe('history')
    expect(symbolState(symbol({ history: 'unchecked' }))).toBe('normal')
    expect(symbolStateTone('normal')).toBe('ok')
    expect(symbolStateTone('first')).toBe('info')
    expect(symbolStateTone('no_bars')).toBe('warn')
    expect(symbolStateTone('stopped')).toBe('muted')
  })

  it('flags anomalies of active symbols', () => {
    expect(isAnomalous(symbol())).toBe(false)
    expect(isAnomalous(symbol({ unknown: true }))).toBe(true)
    expect(isAnomalous(symbol({ empty_streak: 3 }))).toBe(true)
    expect(isAnomalous(symbol({ last_outcome: 'blocked' }))).toBe(true)
    expect(
      isAnomalous(
        symbol({
          today: { fetches: 10, ok: 9, failed: 1, avg_ms: 200, max_ms: 900 },
        })
      )
    ).toBe(true)
    expect(isAnomalous(symbol({ active: false, unknown: true }))).toBe(false)
  })

  it('colours outcomes and the newest requests', () => {
    const fb = new Set(['sina'])
    expect(outcomeTone('ok', 'eastmoney', fb)).toBe('ok')
    expect(outcomeTone('ok', 'sina', fb)).toBe('warn')
    expect(outcomeTone('empty', 'eastmoney', fb)).toBe('muted')
    expect(outcomeTone('unknown', 'eastmoney', fb)).toBe('muted')
    expect(outcomeTone('anomaly', 'eastmoney', fb)).toBe('bad')
    expect(outcomeTone('blocked', 'sina', fb)).toBe('bad')
    expect(outcomeTone('-', '-', fb)).toBe('muted')
    expect(recentTone(recent({ source: 'sina' }), fb)).toBe('warn')
  })

  it('gives today’s success share of a symbol', () => {
    expect(symbolSuccessRate(symbol())).toBe(1)
    expect(
      symbolSuccessRate(
        symbol({
          today: { fetches: 4, ok: 3, failed: 1, avg_ms: 200, max_ms: 900 },
        })
      )
    ).toBe(0.75)
    expect(
      symbolSuccessRate(
        symbol({
          today: { fetches: 0, ok: 0, failed: 0, avg_ms: null, max_ms: 0 },
        })
      )
    ).toBeNull()
  })

  it('filters by code or name, tier, state and anomalies, and sorts', () => {
    const list = [
      symbol({ symbol: '600519', tier: 3, next_fetch_us: sh(10, 9) }),
      symbol({
        symbol: '000001',
        tier: 1,
        subscribers: ['order-cna'],
        next_fetch_us: sh(10, 8),
      }),
      symbol({
        symbol: '300750',
        tier: 2,
        subscribers: ['position'],
        unknown: true,
        next_fetch_us: null,
      }),
      symbol({
        symbol: '601318',
        active: false,
        tier: null,
        next_fetch_us: null,
      }),
    ]
    const names: Record<string, string> = {
      '600519': '贵州茅台',
      '000001': '平安银行',
    }
    const codes = (r: QuoteFetchSymbol[]) => r.map((s) => s.symbol)
    expect(codes(filterSymbols(list, {}))).toEqual([
      '000001',
      '300750',
      '600519',
      '601318',
    ])
    expect(codes(filterSymbols(list, {}, 'next'))).toEqual([
      '000001',
      '600519',
      '300750',
      '601318',
    ])
    expect(codes(filterSymbols(list, {}, 'symbol'))).toEqual([
      '000001',
      '300750',
      '600519',
      '601318',
    ])
    expect(
      codes(filterSymbols(list, { search: '茅台' }, 'tier', (c) => names[c]))
    ).toEqual(['600519'])
    expect(codes(filterSymbols(list, { search: '60' }))).toEqual([
      '600519',
      '601318',
    ])
    expect(codes(filterSymbols(list, { tier: 1 }))).toEqual(['000001'])
    expect(codes(filterSymbols(list, { state: 'stopped' }))).toEqual(['601318'])
    expect(codes(filterSymbols(list, { anomalies: true }))).toEqual(['300750'])
  })

  it('gives the newest bar and its delay, or forming', () => {
    const asOf = sh(10, 7)
    expect(newestBar(symbol({ newest_bar_us: sh(10, 5) }), asOf)).toEqual({
      endUs: sh(10, 5),
      delayS: 120,
      forming: false,
    })
    expect(newestBar(symbol({ newest_bar_us: sh(10, 10) }), asOf)).toEqual({
      endUs: sh(10, 10),
      delayS: 0,
      forming: true,
    })
    expect(newestBar(symbol({ newest_bar_us: null }), asOf)).toBeNull()
  })
})

describe('texts', () => {
  it('colours the market state', () => {
    expect(marketTone('open')).toBe('ok')
    expect(marketTone('break')).toBe('info')
    expect(marketTone('closed')).toBe('muted')
    expect(marketTone('non_trading')).toBe('muted')
    expect(marketTone('auction')).toBe('muted')
  })

  it('translates text values and shows unknown ones as they are', () => {
    expect(quoteText('zh-CN', 'market', 'open')).toBe('开盘')
    expect(quoteText('zh-CN', 'round.kind', 'close_sweep')).toBe('收盘补抓')
    expect(quoteText('zh-CN', 'breaker', 'half_open')).toBe('试探中')
    expect(quoteText('zh-CN', 'sourceName', 'eastmoney')).toBe('东方财富')
    expect(quoteText('zh-CN', 'sourceName', 'tencent')).toBe('腾讯')
    expect(quoteText('en', 'sourceName', 'tencent')).toBe('Tencent')
    expect(quoteText('en', 'outcome', 'empty')).toBe('No bars')
    expect(quoteText('zh-CN', 'market', 'auction')).toBe('auction')
    expect(quoteText('zh-CN', 'outcome', '-')).toBe('—')
    expect(quoteText('zh-CN', 'outcome', null)).toBe('—')
  })

  it('shows times of the day as HH:MM:SS and other days with the date', () => {
    const asOf = sh(10, 7)
    expect(clockText(sh(10, 5, 30), asOf, TZ)).toBe('10:05:30')
    expect(clockText(sh(14, 55, 0, 13), asOf, TZ)).toBe('11-13 14:55')
    expect(clockText(null, asOf, TZ)).toBe('—')
    expect(shortClockText(sh(9, 31, 12), asOf, TZ)).toBe('09:31')
    expect(shortClockText(sh(14, 55, 0, 13), asOf, TZ)).toBe('11-13 14:55')
    expect(clockText(sh(10, 5, 30), asOf, 'UTC')).toBe('02:05:30')
  })

  it('notes since when the day’s counts run', () => {
    const asOf = sh(10, 7)
    expect(sinceText('zh-CN', sh(9, 12), asOf, TZ)).toBe(
      '自 09:12 启动起统计（行情服务重启后归零）'
    )
    expect(sinceText('zh-CN', sh(0, 0), asOf, TZ)).toBe(
      '自 00:00 起统计（换日或行情服务重启后归零）'
    )
    expect(sinceText('en', sh(9, 12), asOf, TZ)).toContain('09:12')
  })

  it('writes durations, delays, shares and milliseconds', () => {
    expect(durationText('zh-CN', 52)).toBe('52 秒')
    expect(durationText('zh-CN', 130)).toBe('2 分 10 秒')
    expect(durationText('zh-CN', 300)).toBe('5 分钟')
    expect(durationText('zh-CN', 3900)).toBe('1 小时 5 分')
    expect(durationText('en', 52)).toBe('52 s')
    expect(durationText('zh-CN', -3)).toBe('0 秒')
    expect(durationText('zh-CN', null)).toBe('—')
    expect(delayMinutesText('zh-CN', 300)).toBe('约 5 分钟')
    expect(delayMinutesText('zh-CN', 870)).toBe('约 14.5 分钟')
    expect(delayMinutesText('en', 1440)).toBe('~24 min')
    expect(pctText(0.4556)).toBe('46%')
    expect(pctText(1.25)).toBe('125%')
    expect(pctText(null)).toBe('—')
    expect(msText(640)).toBe('640 ms')
    expect(msText(140_500)).toBe('140,500 ms')
    expect(msText(null)).toBe('—')
  })
})

describe('reading the status', () => {
  it('stops refreshing while the server does not provide it', () => {
    const notServed = {
      kind: 'server',
      message: 'unsupported',
      retriable: false,
      error: {
        code: 4004,
        slug: 'unsupported_message',
        retriable: false,
        reason: 'not_available',
      },
    }
    const quoteDown = {
      kind: 'server',
      message: 'quote unavailable',
      retriable: true,
      error: { code: 6103, slug: 'quote_unavailable', retriable: true },
    }
    expect(isNotServed(notServed)).toBe(true)
    expect(refreshInterval(notServed)).toBe(false)
    expect(isNotServed(quoteDown)).toBe(false)
    expect(refreshInterval(quoteDown)).toBe(QUOTE_REFRESH_MS)
    expect(refreshInterval(null)).toBe(15_000)
  })
})

describe('after-close revision', () => {
  function revise(over: Partial<QuoteFetchRevise> = {}): QuoteFetchRevise {
    return {
      enabled: true,
      source: 'sse',
      at: '15:20',
      day: 20261116,
      state: 'done',
      symbols: 12,
      served: 7,
      changed: 41,
      relabeled: 295,
      inserted: 0,
      failed: 0,
      attempts: 1,
      finished_us: sh(15, 21),
      ...over,
    }
  }

  it('shows one line of the day: source, time, state and the counts', () => {
    const s = status({ trading_day: 20261116, revise: revise() })
    expect(reviseLine('zh-CN', s)).toBe(
      '上交所 15:20 已完成，改 41 / 标 295 / 失败 0'
    )
    expect(reviseLine('en', s)).toBe(
      'SSE 15:20 done, changed 41 / relabeled 295 / failed 0'
    )
    const waiting = status({
      revise: revise({ state: 'waiting', failed: 2, attempts: 2 }),
    })
    expect(reviseLine('zh-CN', waiting)).toBe(
      '上交所 15:20 等待重试，改 41 / 标 295 / 失败 2'
    )
    const given = status({ revise: revise({ state: 'failed', failed: 1 }) })
    expect(reviseLine('zh-CN', given)).toBe(
      '上交所 15:20 已放弃，改 41 / 标 295 / 失败 1'
    )
  })

  it('names the day of earlier counts, nothing before the first run, off, absent', () => {
    const morning = status({
      trading_day: 20261117,
      revise: revise({ state: 'idle' }),
    })
    expect(reviseLine('zh-CN', morning)).toBe(
      '上交所 15:20 待运行；2026-11-16 改 41 / 标 295 / 失败 0'
    )
    const first = status({
      revise: revise({ state: 'idle', day: null, changed: 0, relabeled: 0 }),
    })
    expect(reviseLine('zh-CN', first)).toBe('上交所 15:20 待运行')
    const off = status({ revise: revise({ enabled: false, state: 'off' }) })
    expect(reviseLine('zh-CN', off)).toBe('已关闭')
    expect(reviseLine('en', off)).toBe('off')
    expect(reviseLine('zh-CN', status())).toBeNull()
    expect(reviseLine('zh-CN', status({ revise: null }))).toBeNull()
    // A state or source of a newer kunlun-quote is shown as it is.
    const newer = status({
      revise: revise({ state: 'paused', source: 'szse' }),
    })
    expect(reviseLine('zh-CN', newer)).toBe(
      'szse 15:20 paused，改 41 / 标 295 / 失败 0'
    )
  })

  it('colours the revision by its state', () => {
    expect(reviseTone(revise())).toBe('ok')
    expect(reviseTone(revise({ state: 'failed', failed: 3 }))).toBe('bad')
    expect(reviseTone(revise({ state: 'waiting', failed: 1 }))).toBe('warn')
    expect(reviseTone(revise({ state: 'running' }))).toBe('info')
    expect(reviseTone(revise({ state: 'idle' }))).toBe('muted')
    expect(reviseTone(revise({ state: 'idle', failed: 2 }))).toBe('warn')
    expect(reviseTone(revise({ enabled: false, state: 'off' }))).toBe('muted')
    expect(reviseTone(null)).toBe('muted')
  })
})
