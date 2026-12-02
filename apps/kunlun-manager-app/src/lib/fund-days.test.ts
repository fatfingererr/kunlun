import { describe, expect, it } from 'vitest'
import { translate } from '@/i18n/translate'
import { FIGURE_TEXT } from '@/features/dashboard/labels'
import { boardFigures } from './fund-board'
import {
  addCalendarDays,
  axisLabel,
  BANK_METRICS,
  chartKind,
  chartNumber,
  chartRows,
  drawdownFrom,
  fetchRange,
  foldedDayText,
  HIDDEN_METRICS,
  inRange,
  isTradingDay,
  isWeekday,
  LARGE_METRICS,
  PART_TEXT,
  percentOf,
  pointHover,
  rangeOf,
  recordedFrom,
  shownSmallMetrics,
  SMALL_METRICS,
  TO_DATE_PARTS,
  trendPoints,
  UNDER_DAY_PNL,
  valueText,
  type TrendPoint,
} from './fund-days'
import { cashOf } from './fund-wire'
import type { FundDayRow, PnlRow } from './types'

const U = 10n ** 10n

/** The last element of `xs`. */
const last = <T>(xs: T[]): T | undefined => xs[xs.length - 1]

/**
 * A day of `pnl.fund_days` as kunlun-system answers it: P&L to date `toDate` (all of it
 * unrealized), `session` Monday to Friday (`weekday`), `extra` on top.
 */
function day(
  tradingDay: number,
  toDate: string,
  extra: Partial<FundDayRow> = {}
): FundDayRow {
  return {
    trading_day: tradingDay,
    session: isWeekday(tradingDay),
    session_source: 'weekday',
    revision: 0,
    version: tradingDay,
    accounts: 2,
    figures: {
      carry: '0',
      trading: '0',
      day_pnl: '0',
      fee: '0',
      tax: '0',
      day_net: '0',
      realized: '0',
      unrealized: toDate,
      market_value: '5978000',
      cum_realized: '0',
      cum_fee: '0',
      cum_tax: '0',
    },
    intraday: { realized: '0', unrealized: '0', partial: false },
    cash: { transfers: '7900000', flows: '-5835500', cash: '2064500' },
    drawdown: null,
    transfer_pnl: { day: '0', cum: '0' },
    derived: [],
    ...extra,
  }
}

/** The fund's figures of today (the worked example of two accounts). */
function todayFigures(over: Record<string, unknown> = {}) {
  const row = {
    level: 'fund',
    node_key: 'F|A001',
    fund: 'A001',
    market: 'cna',
    ccy: 'CNY',
    trading_day: 20261125,
    accounts: 2,
    carry: '24000',
    trading: '5900',
    day_pnl: '29900',
    fee: '0',
    tax: '0',
    day_net: '29900',
    realized: '19500',
    unrealized: '123000',
    market_value: '5978000',
    cum_realized: '19500',
    cum_fee: '0',
    cum_tax: '0',
    intraday_sum: { realized: '1400', unrealized: '4500', partial: false },
    transfer_pnl: { day: '0', cum: '0' },
    ...over,
  } as PnlRow
  return boardFigures(
    row,
    [],
    cashOf({ transfers: '7900000', flows: '-5835500', cash: '2064500' })
  )
}

const value = (p: TrendPoint | undefined, m: keyof TrendPoint['values']) =>
  p?.values[m] ?? null

describe('trading days', () => {
  it('weekends are not drawn; days stored without a session count Monday to Friday', () => {
    const days = [
      day(20261120, '120000', {
        figures: { ...day(0, '120000').figures, day_net: '3200' },
      }),
      day(20261121, '120000', { session: false, session_source: 'position' }),
      day(20261122, '120000'),
      day(20261123, '112600', { session: true, session_source: 'position' }),
      day(20261124, '112600'),
    ]
    const points = trendPoints(
      { days },
      {
        day: 20261125,
        session: true,
        figures: todayFigures(),
      }
    )
    expect(points.map((p) => [p.day, p.live])).toEqual([
      [20261120, false],
      [20261123, false],
      [20261124, false],
      [20261125, true],
    ])
    // The 11/24 point is the summary's P&L to yesterday of 11/25.
    const f = todayFigures()
    expect(value(points[2], 'toDate')).toBe(f.priorRealized + f.toYesterday)
    expect(value(points[3], 'toDate')).toBe(142_500n * U)
    expect(value(points[3], 'dayPnl')).toBe(29_900n * U)
    // Today is not drawn on a day that is not a trading day.
    expect(
      last(trendPoints({ days }, { day: 20261128, session: false, figures: f }))
        ?.day
    ).toBe(20261124)
    expect(
      last(trendPoints({ days }, { day: 20261129, session: null, figures: f }))
        ?.day
    ).toBe(20261124)
    expect([
      isWeekday(20261127),
      isWeekday(20261128),
      isWeekday(20261129),
    ]).toEqual([true, false, false])
    expect([
      isTradingDay(20261128, true),
      isTradingDay(20261127, false),
    ]).toEqual([true, false])
  })

  it('the flows of days not drawn go to the next trading day; balances stay', () => {
    const days = [
      day(20261127, '112600', { transfer_pnl: { day: '0', cum: '1000' } }),
      day(20261128, '112600', { transfer_pnl: { day: '5000', cum: '6000' } }),
      day(20261129, '112600', { transfer_pnl: { day: '0', cum: '6000' } }),
      day(20261130, '112600', { transfer_pnl: { day: '2000', cum: '8000' } }),
    ]
    const points = trendPoints({ days })
    expect(points.map((p) => p.day)).toEqual([20261127, 20261130])
    const monday = points[1]
    expect(value(monday, 'transferDay')).toBe(7_000n * U)
    expect(value(monday, 'transferCum')).toBe(8_000n * U)
    expect(monday.folded.transferDay).toEqual([
      { day: 20261128, amount: 5_000n * U },
    ])
    expect(pointHover(monday, 'transferDay', 'zh-CN')).toEqual([
      '11/30',
      '0.09% (7,000.00)',
      '初始资金 7,900,000.00',
      '含 11/28（六） 的 5,000.00',
    ])
    expect(pointHover(monday, 'transferDay', 'en')[3]).toBe(
      'Includes 5,000.00 of 11/28 (Sat)'
    )
    // Monday is today: the weekend goes to today's point.
    const live = trendPoints(
      { days: days.slice(0, 3) },
      {
        day: 20261130,
        session: true,
        figures: todayFigures({ transfer_pnl: { day: '2000', cum: '8000' } }),
      }
    )
    expect(last(live)?.live).toBe(true)
    expect(value(last(live), 'transferDay')).toBe(7_000n * U)
    expect(value(last(live), 'transferCum')).toBe(8_000n * U)
  })
})

describe('denominators', () => {
  it('each day over its own deposits', () => {
    const days = [
      day(20261120, '120000', {
        cash: { transfers: '2000000', flows: '0', cash: '2000000' },
      }),
      day(20261123, '112600'),
      day(20261124, '112600'),
    ]
    const points = trendPoints(
      { days },
      {
        day: 20261125,
        session: true,
        figures: todayFigures(),
      }
    )
    expect(points.map((p) => valueText('pct', p.values.pct ?? 0n))).toEqual([
      '6.00%',
      '1.43%',
      '1.43%',
      '1.80%',
    ])
    expect(pointHover(points[1], 'pct', 'zh-CN')).toEqual([
      '11/23',
      '1.43%',
      '112,600.00 ÷ 7,900,000.00 = 1.43%',
    ])
    // The max drawdown over that day's mdd_capital.
    const dd = trendPoints({
      days: [
        day(20261125, '142500', {
          drawdown: {
            since_day: 20261105,
            base: '0',
            peak: '1062763.61',
            mdd: '920263.61',
            capital: '50000000',
          },
        }),
      ],
    })[0]
    expect([dd.values.mdd, dd.values.recovery]).toEqual([184n, 15n])
    expect(pointHover(dd, 'mdd', 'zh-CN')[2]).toBe(
      '回撤 920,263.61 ÷ 50,000,000.00 = 1.84%'
    )
  })
})

describe('missing figures', () => {
  it('a cash record that did not reconcile leaves the cash figures empty', () => {
    const days = [
      day(20261123, '112600', {
        cash: { transfers: '7900000', flows: null, cash: null },
        derived: ['market_value', 'intraday', 'transfers', 'cash_mismatch'],
      }),
      day(20261124, '112600', {
        cash: { transfers: null, flows: null, cash: null },
        derived: [
          'market_value',
          'intraday',
          'cash_mismatch',
          'transfers_mismatch',
        ],
      }),
    ]
    const [p, q] = trendPoints({ days })
    expect([p.values.cash, p.values.equity, p.values.exposure]).toEqual([
      null,
      null,
      null,
    ])
    expect(pointHover(p, 'cash', 'zh-CN')).toEqual(['11/23', '部署前未记录'])
    expect(pointHover(p, 'equity', 'en')[1]).toBe(
      'Not recorded before deployment'
    )
    expect(value(p, 'pct')).toBe(143n)
    expect(value(q, 'pct')).toBeNull()
    // The market value worked out is drawn and says so.
    expect(value(p, 'marketValue')).toBe(5_978_000n * U)
    expect(last(pointHover(p, 'marketValue', 'zh-CN'))).toBe(
      '部署前由成交与转账推算'
    )
    expect(recordedFrom([p, q])).toBeNull()
  })

  it('leaves the split and the drawdown empty with their reasons', () => {
    const days = [
      day(20261110, '100000', { intraday: null }),
      day(20261124, '112600', {
        intraday: { realized: '10', unrealized: '-3', partial: true },
      }),
      day(20261125, '142500', {
        revision: 1,
        drawdown: {
          since_day: 20261105,
          base: '0',
          peak: '150000',
          mdd: '7500',
          capital: '7900000',
        },
      }),
    ]
    const points = trendPoints({ days })
    expect(pointHover(points[0], 'unrealizedDay', 'zh-CN')[1]).toBe(
      '尚未获取当日成交数据'
    )
    const ddFrom = drawdownFrom(points)
    expect(ddFrom).toBe(20261125)
    expect(pointHover(points[0], 'mdd', 'zh-CN', 'CNY', { ddFrom })[1]).toBe(
      '回撤自 11/25 起记录'
    )
    expect(last(pointHover(points[1], 'realizedDay', 'zh-CN'))).toBe(
      '部分代码尚未获取当日成交数据'
    )
    expect(pointHover(points[2], 'toDate', 'zh-CN')[0]).toBe('11/25 · 修订 1')
    expect(recordedFrom(points)).toBe(20261110)
  })

  it('empties the cash of every worked-out day when the answer says it did not reconcile', () => {
    const derived = day(20261123, '112600', {
      derived: ['market_value', 'flows', 'transfers'],
    })
    const stored = day(20261124, '112600', { session_source: 'position' })
    const read = (flows: boolean | null, transfers: boolean) =>
      trendPoints({
        days: [derived, stored],
        check: {
          flows_match: flows,
          transfers_match: transfers,
          checked_us: 1,
          accounts: [],
        },
      })
    // Flows that did not match: no funds, equity or exposure; `%` over the transfers stays.
    const [p, q] = read(false, true)
    expect([p.values.cash, p.values.equity, p.values.exposure]).toEqual([
      null,
      null,
      null,
    ])
    expect([p.reasons.cash, p.reasons.equity]).toEqual([
      'notRecorded',
      'notRecorded',
    ])
    expect(value(p, 'pct')).toBe(143n)
    // A day with its summary keeps its own cash.
    expect(value(q, 'cash')).toBe(2_064_500n * U)
    // Transfers that did not match: `%` goes too.
    const [r] = read(true, false)
    expect([r.values.cash, r.values.pct]).toEqual([null, null])
    // Both matched: the worked-out cash is drawn and says so.
    const [s] = read(true, true)
    expect(value(s, 'cash')).toBe(2_064_500n * U)
    expect(last(pointHover(s, 'cash', 'zh-CN'))).toBe('部署前由成交与转账推算')
  })

  it('keeps the newest revision of a day', () => {
    const points = trendPoints({
      days: [
        day(20261124, '112600', { revision: 1 }),
        day(20261124, '100000', { revision: 0 }),
      ],
    })
    expect(points).toHaveLength(1)
    expect(points[0].revision).toBe(1)
    expect(value(points[0], 'toDate')).toBe(112_600n * U)
  })
})

describe('ranges and charts', () => {
  it('draw the last trading days of the range, today included', () => {
    const days: FundDayRow[] = []
    for (let d = 20261101; d <= 20261124; d++) days.push(day(d, '1000'))
    const points = trendPoints(
      { days },
      {
        day: 20261125,
        session: true,
        figures: todayFigures(),
      }
    )
    expect(points).toHaveLength(18)
    expect(inRange(points, '20')).toHaveLength(18)
    const ten = inRange(points.slice(), '20').slice(-10)
    expect(last(ten)?.live).toBe(true)
    expect(inRange(points, 'all')).toBe(points)
    expect(rangeOf('120')).toBe('120')
    expect(rangeOf('7')).toBe('60')
    expect(rangeOf(undefined)).toBe('60')
  })

  it('ask for enough calendar days, up to yesterday', () => {
    expect(fetchRange(20261125, '20')).toEqual({
      from_day: 20261014,
      to_day: 20261124,
    })
    expect(fetchRange(20261201, 'all')).toEqual({ to_day: 20261130 })
    expect(addCalendarDays(20261231, 1)).toBe(20270101)
    expect(addCalendarDays(20260301, -1)).toBe(20260228)
  })

  it('give every chart the same rows', () => {
    const points = trendPoints(
      { days: [day(20261124, '112600')] },
      {
        day: 20261125,
        session: true,
        figures: todayFigures(),
      }
    )
    const rows = chartRows(points)
    // The amounts as percentages of that day's deposits (7,900,000), finer than `%`.
    expect(rows.map((r) => [r.label, r.live, r.toDate, r.pct])).toEqual([
      ['11/24', false, 1.4253, 1.43],
      ['11/25', true, 1.8037, 1.8],
    ])
    expect(chartNumber('recovery', 1257n, null)).toBe(12.57)
    expect(chartNumber('mdd', 184n, null)).toBe(1.84)
    expect(chartNumber('dayPnl', 29_900n * U, 7_900_000n * U)).toBe(0.3784)
    expect(chartNumber('dayPnl', -7_000n * U, 7_900_000n * U)).toBe(-0.0886)
    // Without deposits an amount is not drawn.
    expect(chartNumber('dayPnl', 29_900n * U, null)).toBeNull()
    expect(percentOf(29_900n * U, 0n)).toBeNull()
    expect([
      chartKind('dayPnl'),
      chartKind('toDate'),
      chartKind('pct'),
    ]).toEqual(['bar', 'stack', 'line'])
    expect(SMALL_METRICS).toHaveLength(16)
    expect(axisLabel(20261105)).toBe('11/05')
    expect(foldedDayText(20261128, 'zh-CN')).toBe('11/28（六）')
  })

  it('draw no small chart; the hidden ones keep their series', () => {
    expect(HIDDEN_METRICS).toEqual([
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
    ])
    expect(
      HIDDEN_METRICS.map((m) => translate('zh-CN', FIGURE_TEXT[m].label))
    ).toEqual([
      '资金',
      '总市值',
      '持仓占比',
      '总资产',
      '至昨未实现',
      '至昨已实现',
      '基准损益',
      '当日未实现',
      '当日已实现',
      '费税',
      '交易损益',
      '%',
      '最大回撤',
      '恢复因子',
      '当日银行转移损益',
      '累计银行转移损益',
    ])
    expect(shownSmallMetrics()).toEqual([])
    expect(shownSmallMetrics(BANK_METRICS)).toEqual([])
    expect(LARGE_METRICS).toEqual(['dayPnl', 'toDate'])
    // Every figure, hidden or not, still has its series on the rows of the charts.
    const [row] = chartRows(trendPoints({ days: [day(20261124, '112600')] }))
    expect([row.cash, row.marketValue, row.pct, row.transferCum]).toEqual([
      26.1329, 75.6708, 1.43, 0,
    ])
  })

  it('draw 至今盈亏 as its two parts, which add up to it', () => {
    const figures = (cum: string, unrealized: string) => ({
      ...day(0, '0').figures,
      cum_realized: cum,
      unrealized,
    })
    const points = trendPoints(
      {
        days: [
          day(20261123, '0', { figures: figures('19500', '93100') }),
          // The parts of opposite signs: realized down from zero, unrealized up.
          day(20261124, '0', { figures: figures('-30000', '50000') }),
        ],
      },
      { day: 20261125, session: true, figures: todayFigures() }
    )
    expect(points.map((p) => [p.toDate, p.parts])).toEqual([
      [112_600n * U, { cumRealized: 19_500n * U, unrealized: 93_100n * U }],
      [20_000n * U, { cumRealized: -30_000n * U, unrealized: 50_000n * U }],
      // Today's from the summary's row: cum_realized 19,500 and unrealized 123,000.
      [142_500n * U, { cumRealized: 19_500n * U, unrealized: 123_000n * U }],
    ])
    // Each part over the same deposits (7,900,000): the parts still add up to the total.
    const rows = chartRows(points)
    expect(
      rows.map((r) => [r.label, r.toDate, r.cumRealized, r.unrealized, r.live])
    ).toEqual([
      ['11/23', 1.4253, 0.2468, 1.1784, false],
      ['11/24', 0.2531, -0.3797, 0.6329, false],
      ['11/25', 1.8037, 0.2468, 1.5569, true],
    ])
    for (const r of rows) {
      expect((r.cumRealized ?? 0) + (r.unrealized ?? 0)).toBeCloseTo(
        r.toDate ?? 0,
        3
      )
    }
    expect(pointHover(points[1], 'toDate', 'zh-CN')).toEqual([
      '11/24',
      '至今盈亏 0.25% (20,000.00)',
      '累计已实现 -0.38% (-30,000.00)',
      '未实现 0.63% (50,000.00)',
      '初始资金 7,900,000.00',
    ])
    expect(pointHover(points[2], 'toDate', 'en')).toEqual([
      '11/25 · Intraday',
      'P&L to date 1.80% (142,500.00)',
      'Realized to date 0.25% (19,500.00)',
      'Unrealized 1.56% (123,000.00)',
      'Deposits 7,900,000.00',
    ])
    // Without deposits: the amounts as they are, and why no percentage is drawn.
    const bare = { ...points[1], deposits: null }
    expect(pointHover(bare, 'toDate', 'zh-CN').slice(1)).toEqual([
      '至今盈亏 20,000.00',
      '累计已实现 -30,000.00',
      '未实现 50,000.00',
      '没有初始资金，不画百分比',
    ])
    expect(chartRows([bare])[0].toDate).toBeNull()
    // The labels of the legend.
    expect(
      TO_DATE_PARTS.map((part) => [
        translate('zh-CN', PART_TEXT[part]),
        translate('en', PART_TEXT[part]),
      ])
    ).toEqual([
      ['累计已实现', 'Realized to date'],
      ['未实现', 'Unrealized'],
    ])
    // A part not known: `—` in its hover line, the total as it is.
    const gap = { ...points[0], parts: { cumRealized: null, unrealized: 1n } }
    expect(pointHover(gap, 'toDate', 'zh-CN')[2]).toBe('累计已实现 —')
    expect(chartRows([gap])[0].cumRealized).toBeNull()
  })

  it('draw 交易损益 under 当日盈亏, still left out of the small charts', () => {
    expect(UNDER_DAY_PNL).toBe('trading')
    expect(chartKind(UNDER_DAY_PNL)).toBe('bar')
    expect(HIDDEN_METRICS).toContain(UNDER_DAY_PNL)
    expect(shownSmallMetrics()).not.toContain(UNDER_DAY_PNL)
    expect(translate('zh-CN', FIGURE_TEXT[UNDER_DAY_PNL].label)).toBe(
      '交易损益'
    )
    expect(translate('zh-CN', FIGURE_TEXT.dayPnl.label)).toBe('当日盈亏')
  })

  it('name every day as month and day', () => {
    const days = [
      day(20261106, '100000'),
      day(20261107, '100000', {
        figures: { ...day(0, '100000').figures, carry: '-800' },
      }),
      day(20261108, '100000', {
        figures: { ...day(0, '100000').figures, carry: '-200' },
      }),
      day(20261109, '100000', {
        drawdown: {
          since_day: 20261109,
          base: '0',
          peak: '100000',
          mdd: '0',
          capital: '7900000',
        },
      }),
    ]
    const points = trendPoints(
      { days },
      { day: 20261113, session: true, figures: todayFigures() }
    )
    expect(chartRows(points).map((r) => r.label)).toEqual([
      '11/06',
      '11/09',
      '11/13',
    ])
    const monday = points[1]
    expect(pointHover(monday, 'baseline', 'zh-CN')).toEqual([
      '11/09',
      '-0.01% (-1,000.00)',
      '初始资金 7,900,000.00',
      '含 11/07（六） 的 -800.00',
      '含 11/08（日） 的 -200.00',
    ])
    expect(pointHover(monday, 'baseline', 'en').slice(3)).toEqual([
      'Includes -800.00 of 11/07 (Sat)',
      'Includes -200.00 of 11/08 (Sun)',
    ])
    expect(pointHover(points[2], 'toDate', 'zh-CN')[0]).toBe('11/13 · 盘中')
    expect(
      pointHover(points[0], 'mdd', 'zh-CN', 'CNY', {
        ddFrom: drawdownFrom(points),
      })[1]
    ).toBe('回撤自 11/09 起记录')
  })
})
