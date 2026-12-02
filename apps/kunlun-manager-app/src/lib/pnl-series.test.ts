import { describe, expect, it } from 'vitest'
import {
  MAX_POINTS,
  addSample,
  parseSeries,
  seriesKey,
  storageKey,
  type FundSeries,
} from './pnl-series'
import type { PnlRow } from './types'

const row = (
  market: 'cna' | 'fx',
  ccy: string,
  day: number | null,
  dayNet: string
): PnlRow =>
  ({
    level: 'fund',
    node_key: 'A001',
    fund: 'A001',
    market,
    ccy,
    trading_day: day,
    day_net: dayNet,
  }) as PnlRow

describe('intraday PnL series', () => {
  it('keeps one series per market and currency', () => {
    const s = addSample(
      {},
      [row('cna', 'CNY', 20261105, '-120.5'), row('fx', 'USD', 20261105, '3')],
      1_000_000
    )
    expect(Object.keys(s).sort()).toEqual([
      seriesKey('cna', 'CNY'),
      seriesKey('fx', 'USD'),
    ])
    expect(s['cna:CNY']).toEqual({
      day: 20261105,
      points: [{ t: 1000, v: -120.5 }],
    })
  })

  it('appends newer answers and ignores repeated or older ones', () => {
    let s: FundSeries = {}
    s = addSample(s, [row('cna', 'CNY', 20261105, '1')], 1_000_000)
    s = addSample(s, [row('cna', 'CNY', 20261105, '2')], 2_000_000)
    s = addSample(s, [row('cna', 'CNY', 20261105, '9')], 2_000_000)
    s = addSample(s, [row('cna', 'CNY', 20261105, '9')], 1_500_000)
    expect(s['cna:CNY'].points).toEqual([
      { t: 1000, v: 1 },
      { t: 2000, v: 2 },
    ])
  })

  it('starts again on a newer trading day and ignores an older one', () => {
    let s: FundSeries = {}
    s = addSample(s, [row('cna', 'CNY', 20261104, '5')], 1_000_000)
    s = addSample(s, [row('cna', 'CNY', 20261105, '7')], 2_000_000)
    expect(s['cna:CNY']).toEqual({ day: 20261105, points: [{ t: 2000, v: 7 }] })
    s = addSample(s, [row('cna', 'CNY', 20261104, '8')], 3_000_000)
    expect(s['cna:CNY'].points).toHaveLength(1)
  })

  it('skips rows without a trading day or a numeric figure', () => {
    const s = addSample(
      {},
      [row('cna', 'CNY', null, '1'), row('fx', 'USD', 20261105, 'x')],
      1_000_000
    )
    expect(s).toEqual({})
  })

  it('keeps at most MAX_POINTS points', () => {
    let s: FundSeries = {}
    for (let i = 1; i <= MAX_POINTS + 5; i++) {
      s = addSample(s, [row('cna', 'CNY', 20261105, String(i))], i * 1000)
    }
    const pts = s['cna:CNY'].points
    expect(pts).toHaveLength(MAX_POINTS)
    expect(pts[0]).toEqual({ t: 6, v: 6 })
  })

  it('reads stored series and drops anything malformed', () => {
    const stored = JSON.stringify({
      'cna:CNY': { day: 20261105, points: [{ t: 1, v: 2 }, { t: 'x' }] },
      'fx:USD': { day: 'bad', points: [] },
    })
    expect(parseSeries(stored)).toEqual({
      'cna:CNY': { day: 20261105, points: [{ t: 1, v: 2 }] },
    })
    expect(parseSeries('not json')).toEqual({})
    expect(parseSeries(null)).toEqual({})
  })

  it('stores each fund per session', () => {
    expect(storageKey('203.0.113.10:8888|mgr_a001', 'A001')).toBe(
      'kunlun.manager.pnlseries:203.0.113.10:8888|mgr_a001|A001'
    )
  })
})
