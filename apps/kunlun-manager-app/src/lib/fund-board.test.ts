import { afterEach, describe, expect, it, vi } from 'vitest'
import { translate } from '@/i18n/translate'
import { FIGURE_TEXT } from '@/features/dashboard/labels'
import {
  ACCOUNT_SUMMARY_KEYS,
  accountToday,
  boardFigures,
  fundToday,
  isActiveTrack,
  liqHover,
  qtyText,
  signedLots,
  summaryCells,
  summaryHeading,
  SUMMARY_KEYS,
  symbolTable,
  trackDay,
  tradingDayText,
  updatedAgo,
  weightPct,
  type BoardFigures,
  type LineFigures,
} from './fund-board'
import { boardCash, cashOf, rowOf } from './fund-wire'
import type {
  CashRow,
  FundCashRow,
  PnlAccountDetailAnswer,
  PnlFundBoardAnswer,
  PnlRow,
} from './types'

const FIG0 = {
  carry: '0',
  trading: '0',
  day_pnl: '0',
  fee: '0',
  tax: '0',
  day_net: '0',
  realized: '0',
  unrealized: '0',
  market_value: '0',
  cum_realized: '0',
  cum_fee: '0',
  cum_tax: '0',
}

/** A symbol row of kunlun-position (`pnl` at the symbol level). */
function sym(over: Record<string, unknown>): PnlRow {
  const account = (over.full_account as string) ?? 'A0010000001'
  const symbol = (over.symbol as string) ?? '600519'
  return {
    level: 'symbol',
    node_key: `S|${account}|${symbol}|0`,
    fund: 'A001',
    full_account: account,
    market: 'cna',
    ccy: 'CNY',
    symbol,
    trade_class: 0,
    trading_day: 20261125,
    ...FIG0,
    ...over,
  } as PnlRow
}

/** A fund row of kunlun-position (`pnl` at the fund level). */
function fundRow(over: Record<string, unknown>): PnlRow {
  return {
    level: 'fund',
    node_key: 'F|A001',
    fund: 'A001',
    market: 'cna',
    ccy: 'CNY',
    trading_day: 20261125,
    accounts: 2,
    ...FIG0,
    ...over,
  } as PnlRow
}

/** Account A of the worked example (the trading App's example 1) at the server's mark 1708. */
const ACCOUNT_A = {
  full_account: 'A0010000001',
  q_open: 2000,
  qty: 2800,
  cost: '4700000',
  avg_cost: '1678.5714',
  mark: '1708',
  prev_close: '1700',
  mark_ts_us: 1795588100000000,
  intraday: {
    round_qty: 200,
    round_buy_amt: '341000',
    round_sell_amt: '342400',
    open_qty: 800,
    open_cost: '1364000',
  },
  carry: '16000',
  trading: '3800',
  day_pnl: '19800',
  day_net: '19800',
  realized: '0',
  unrealized: '82400',
  market_value: '4782400',
  cum_realized: '0',
  mdd_capital: '5900000',
}

/** Account B: 1,000 held at the open at 1,650.00, 300 sold today at 1,715.00. */
const ACCOUNT_B = {
  full_account: 'A0010000004',
  q_open: 1000,
  qty: 700,
  cost: '1155000',
  avg_cost: '1650',
  mark: '1708',
  prev_close: '1700',
  intraday: {
    round_qty: 0,
    round_buy_amt: '0',
    round_sell_amt: '0',
    open_qty: -300,
    open_cost: '-514500',
  },
  carry: '8000',
  trading: '2100',
  day_pnl: '10100',
  day_net: '10100',
  realized: '19500',
  unrealized: '40600',
  market_value: '1195600',
  cum_realized: '19500',
  mdd_capital: '2000000',
}

/** The fund row of account A alone. */
const FUND_A = {
  carry: '16000',
  trading: '3800',
  day_pnl: '19800',
  day_net: '19800',
  realized: '0',
  unrealized: '82400',
  market_value: '4782400',
  cum_realized: '0',
}

/** The fund row of accounts A and B. */
const FUND_AB = {
  carry: '24000',
  trading: '5900',
  day_pnl: '29900',
  day_net: '29900',
  realized: '19500',
  unrealized: '123000',
  market_value: '5978000',
  cum_realized: '19500',
}

const CASH_A = cashOf({
  transfers: '5900000',
  flows: '-4700000',
  cash: '1200000',
})
const CASH_AB = cashOf({
  transfers: '7900000',
  flows: '-5835500',
  cash: '2064500',
})

const texts = (fig: BoardFigures) =>
  summaryCells(fig, 'zh-CN').map((c) => c.text)

/** Checks the summary's three identities on `fig`. */
function identities(fig: BoardFigures) {
  expect(fig.priorRealized + fig.toYesterday + fig.dayPnl).toBe(fig.toDate)
  expect(fig.baseline + fig.trading).toBe(fig.dayPnl)
  if (!fig.splitPartial) {
    expect(fig.unrealizedDay + fig.realizedDay + fig.charges).toBe(fig.trading)
  }
}

describe('fund summary', () => {
  it('one account of the worked example, at the server mark', () => {
    const fig = boardFigures(fundRow(FUND_A), [sym(ACCOUNT_A)], CASH_A)
    expect(texts(fig)).toEqual([
      '1,200,000.00',
      '4,782,400.00',
      '79.94%',
      '5,982,400.00',
      '62,600.00',
      '0.00',
      '16,000.00',
      '2,400.00',
      '1,400.00',
      '0.00',
      '3,800.00',
      '19,800.00',
      '82,400.00',
      '1.40%',
      '—',
      '—',
      '—',
      '—',
    ])
    identities(fig)
  })

  it('with charges, taken off in trading', () => {
    const charged = { fee: '51.15', tax: '342.4', day_net: '19406.45' }
    const fig = boardFigures(
      fundRow({ ...FUND_A, ...charged }),
      [sym({ ...ACCOUNT_A, ...charged })],
      CASH_A
    )
    const c = texts(fig)
    expect(c.slice(4, 13)).toEqual([
      '62,993.55',
      '0.00',
      '16,000.00',
      '2,400.00',
      '1,400.00',
      '-393.55',
      '3,406.45',
      '19,406.45',
      '82,400.00',
    ])
    expect(fig.splitPartial).toBe(false)
    identities(fig)
  })

  it('without the matched fills a traded track leaves the split out, with *', () => {
    const charged = { fee: '51.15', tax: '342.4', day_net: '19406.45' }
    const { intraday: _drop, ...noFills } = ACCOUNT_A
    const fig = boardFigures(
      fundRow({ ...FUND_A, ...charged }),
      [sym({ ...noFills, ...charged })],
      CASH_A
    )
    const cells = summaryCells(fig, 'zh-CN')
    expect(cells.map((c) => c.text).slice(7, 11)).toEqual([
      '0.00*',
      '0.00*',
      '-393.55',
      '3,406.45',
    ])
    expect(cells[7].hover).toEqual(['部分代码尚未获取当日成交数据'])
    expect(cells[10].hover).toEqual([])
    expect(fig.splitPartial).toBe(true)
    identities(fig)
    // A track that clearly traded nothing needs no matched fills.
    const kept = sym({
      ...noFills,
      qty: 2000,
      trading: '0',
      intraday: null,
    })
    expect(trackDay(kept).unrealizedDay).toBe(0n)
  })

  it('a track held at the open without a previous close marks the baseline and the day', () => {
    const fig = boardFigures(
      fundRow(FUND_A),
      [sym({ ...ACCOUNT_A, prev_close: null })],
      CASH_A
    )
    const c = texts(fig)
    expect([c[6], c[11]]).toEqual(['16,000.00*', '19,800.00*'])
    expect(c[7]).toBe('2,400.00')
    // The track's own line shows neither.
    const d = trackDay(sym({ ...ACCOUNT_A, prev_close: null }))
    expect([d.baseline, d.dayPnl]).toEqual([null, null])
  })

  it('two accounts added up', () => {
    const symbols = [sym(ACCOUNT_A), sym(ACCOUNT_B)]
    const fig = boardFigures(fundRow(FUND_AB), symbols, CASH_AB)
    expect(texts(fig).slice(0, 14)).toEqual([
      '2,064,500.00',
      '5,978,000.00',
      '74.33%',
      '8,042,500.00',
      '112,600.00',
      '0.00',
      '24,000.00',
      '4,500.00',
      '1,400.00',
      '0.00',
      '5,900.00',
      '29,900.00',
      '142,500.00',
      '1.80%',
    ])
    identities(fig)
    // Equity is the deposits plus the P&L to date without shares allocated at a cost basis.
    expect(fig.equity).toBe((fig.deposits ?? 0n) + fig.toDate)
    // The fund row's own sums of the matched fills win over the symbol rows'.
    const own = boardFigures(
      fundRow({
        ...FUND_AB,
        intraday_sum: { realized: '1400', unrealized: '4500', partial: false },
      }),
      [],
      CASH_AB
    )
    expect([own.unrealizedDay, own.realizedDay]).toEqual([
      4_500n * 10n ** 10n,
      1_400n * 10n ** 10n,
    ])
  })

  it('the symbol table merges the accounts per instrument', () => {
    const symbols = [sym(ACCOUNT_A), sym(ACCOUNT_B)]
    const fig = boardFigures(fundRow(FUND_AB), symbols, CASH_AB)
    const table = symbolTable({
      symbols,
      market: 'cna',
      ccy: 'CNY',
      deposits: fig.deposits,
      toDate: fig.toDate,
      all: false,
    })
    expect(table.lines).toHaveLength(1)
    const line = table.lines[0]
    const shown = (l: typeof line) => [
      l.qtyText,
      l.avgCost.text,
      l.mark.text,
      l.spread.text,
      l.pct.text,
    ]
    expect([line.accounts, line.weight]).toEqual([2, 100])
    expect(shown(line)).toEqual(['35', '1672.86', '1708.00', '2.10%', '1.80%'])
    expect(line.spread.hover).toBe('(1708.00 – 1672.86) ÷ 1672.86 = 2.10%')
    expect(line.pct.hover).toBe('142,500.00 ÷ 7,900,000.00 = 1.80%')
    const f = line.figures
    expect(
      [
        f.toYesterday,
        f.priorRealized,
        f.baseline,
        f.unrealizedDay,
        f.realizedDay,
        f.charges,
        f.trading,
        f.dayPnl,
        f.toDate,
      ].map((v) => (v === null ? null : Number(v / 10n ** 8n) / 100))
    ).toEqual([112_600, 0, 24_000, 4_500, 1_400, 0, 5_900, 29_900, 142_500])
    // The accounts under it, largest value first; their % over the fund's deposits add up.
    expect(line.members.map((m) => m.account)).toEqual([
      'A0010000001',
      'A0010000004',
    ])
    expect(line.members.map(shown)).toEqual([
      ['28', '1678.57', '1708.00', '1.75%', '1.04%'],
      ['7', '1650.00', '1708.00', '3.52%', '0.76%'],
    ])
    // The only instrument: the total line is the summary.
    expect(table.total.figures.toDate).toBe(fig.toDate)
    expect(table.total.marketValue).toBe(fig.marketValue)
    expect(table.unlisted).toBe(0n)
  })

  it('drawdowns of several tracks do not add up; one track keeps its own', () => {
    const dd = (since: number, base: string, peak: string, mdd: string) => ({
      dd_since_day: since,
      dd_base: base,
      dd_peak: peak,
      mdd,
    })
    const zijin = sym({
      full_account: 'A0010000004',
      symbol: '601899',
      q_open: 1000,
      qty: 1000,
      cost: '20000',
      avg_cost: '20',
      mark: '91.5293',
      prev_close: '91.5293',
      unrealized: '71529.3',
      market_value: '91529.3',
      mdd_capital: '40000000',
      ...dd(20261105, '0', '500000', '428470.7'),
    })
    const symbols = [
      sym({ ...ACCOUNT_A, ...dd(20261105, '0', '90000', '7600') }),
      sym({ ...ACCOUNT_B, ...dd(20261105, '0', '70000', '9900') }),
      zijin,
    ]
    const table = symbolTable({
      symbols,
      market: 'cna',
      ccy: 'CNY',
      deposits: 79_000_000n * 10n ** 9n,
      toDate: 0n,
      all: false,
    })
    const moutai = table.lines.find((l) => l.track.symbol === '600519')!
    const one = table.lines.find((l) => l.track.symbol === '601899')!
    expect(moutai.drawdown).toEqual({
      mdd: '—',
      recovery: '—',
      recoverySign: 0,
      multi: true,
    })
    expect(moutai.members.map((m) => m.drawdown.mdd)).toEqual([
      '0.13%',
      '0.50%',
    ])
    expect(one.drawdown).toEqual({
      mdd: '1.07%',
      recovery: '0.17',
      recoverySign: 1,
      multi: false,
    })
    // The fund's own window: 920,263.61 ÷ 50,000,000.00 = 1.84%.
    const fig = boardFigures(
      fundRow({
        ...FUND_AB,
        ...dd(20261105, '0', '1062763.61', '920263.61'),
        mdd_capital: '50000000',
      }),
      symbols,
      CASH_AB
    )
    const cells = summaryCells(fig, 'zh-CN')
    expect([cells[14].text, cells[15].text]).toEqual(['1.84%', '0.15'])
    expect(cells[14].hover).toEqual([
      '高点 1,062,763.61 · 当前 142,500.00 · 回撤 920,263.61 ÷ 50,000,000.00 = 1.84%',
      '起算日 2026-11-05',
      '分母为初始资金',
    ])
    expect(cells[15].hover).toEqual([
      '区间盈亏 142,500.00 ÷ 最大回撤 920,263.61 = 0.15',
      '区间盈亏 = 至今盈亏 – 起算日 2026-11-05 的至今盈亏',
    ])
  })

  it('the same texts, colours and formulas as the trading App summary', () => {
    const symbol = sym({
      q_open: 2000,
      qty: 2800,
      mark: '1710',
      prev_close: '1700',
      intraday: ACCOUNT_A.intraday,
      trading: '5400',
      fee: '51.15',
      tax: '342.4',
    })
    const row = {
      carry: '20000',
      trading: '5400',
      fee: '51.15',
      tax: '342.4',
      day_net: '25006.45',
      realized: '0',
      unrealized: '87606.45',
      market_value: '4788000',
      cum_realized: '1000',
    }
    const cash = cashOf({ transfers: '1200000', cash: '1200000' })
    const fig = boardFigures(fundRow(row), [symbol], cash)
    const cells = summaryCells(fig, 'zh-CN').slice(0, 16)
    const labels = SUMMARY_KEYS.slice(0, 16).map((k) =>
      translate('zh-CN', FIGURE_TEXT[k].label)
    )
    expect(labels.map((l, i) => [l, cells[i].text])).toEqual([
      ['资金', '1,200,000.00'],
      ['总市值', '4,788,000.00'],
      ['持仓占比', '79.96%'],
      ['总资产', '5,988,000.00'],
      ['至昨未实现', '62,600.00'],
      ['至昨已实现', '1,000.00'],
      ['基准损益', '20,000.00'],
      ['当日未实现', '4,000.00'],
      ['当日已实现', '1,400.00'],
      ['费税', '-393.55'],
      ['交易损益', '5,006.45'],
      ['当日盈亏', '25,006.45'],
      ['至今盈亏', '88,606.45'],
      ['%', '7.38%'],
      ['最大回撤', '—'],
      ['恢复因子', '—'],
    ])
    expect(cells.map((c) => c.sign)).toEqual([
      0, 0, 0, 0, 1, 1, 1, 1, 1, -1, 1, 1, 1, 1, 0, 0,
    ])
    const hovers = cells.map((c) => c.hover.join('\n'))
    expect([hovers[2], hovers[13]]).toEqual([
      '4,788,000.00 ÷ 5,988,000.00 = 79.96%',
      '88,606.45 ÷ 1,200,000.00 = 7.38%',
    ])
    expect(hovers.filter((h, i) => i !== 2 && i !== 13 && h !== '')).toEqual([])
    expect(
      SUMMARY_KEYS.slice(0, 16).map((k) =>
        translate('zh-CN', FIGURE_TEXT[k].tip)
      )
    ).toEqual([
      '初始资金 + 已实现损益 – 持仓成本',
      '(数量 × 标价) 总和',
      '总市值 ÷ 总资产',
      '资金 + 总市值',
      '日初持仓 × (昨收 – 日初成本)',
      '开仓以来已实现损益 (含费税)，不含当日',
      '日初持仓 × (标价 – 昨收)',
      '当日未配对数量 × (标价 – 未配对成交均价)',
      '当日回转数量 × (回转卖出均价 – 回转买入均价)',
      '– 当日手续费 – 当日税',
      '当日未实现 + 当日已实现 + 费税',
      '基准损益 + 交易损益',
      '至昨已实现 + 至昨未实现 + 当日盈亏',
      '至今盈亏 ÷ 初始资金',
      '至今盈亏自高点的最大回落 ÷ 初始资金',
      '区间盈亏 ÷ 最大回撤金额；最大回撤为 0 时为 0.00',
    ])
    expect(
      SUMMARY_KEYS.slice(0, 16).map((k) =>
        translate('en', FIGURE_TEXT[k].label)
      )
    ).toEqual([
      'Funds',
      'Market value',
      'Exposure',
      'Equity',
      'Unrealized to yesterday',
      'Realized to yesterday',
      'Baseline P&L',
      'Today unrealized',
      'Today realized',
      'Fees and taxes',
      'Trading P&L',
      "Today's P&L",
      'P&L to date',
      '%',
      'Max drawdown',
      'Recovery factor',
    ])
    // The bank transfer PnL beside them.
    expect(
      SUMMARY_KEYS.slice(16).map((k) =>
        translate('zh-CN', FIGURE_TEXT[k].label)
      )
    ).toEqual(['当日银行转移损益', '累计银行转移损益'])
    // Sums that leave tracks out: `*` and the note on hover.
    const partial = boardFigures(
      fundRow({
        ...row,
        intraday_sum: { realized: '1400', unrealized: '4000', partial: true },
      }),
      [sym({ q_open: 2000, qty: 2800, mark: '1710', prev_close: null })],
      cash
    )
    const p = summaryCells(partial, 'zh-CN')
    expect(p.map((c) => c.text).slice(4, 13)).toEqual([
      '62,600.00',
      '1,000.00',
      '20,000.00*',
      '4,000.00*',
      '1,400.00*',
      '-393.55',
      '5,006.45',
      '25,006.45*',
      '88,606.45',
    ])
    const gap = '部分代码尚未获取当日成交数据'
    expect(p.map((c) => c.hover.join('')).slice(4, 13)).toEqual([
      '',
      '',
      gap,
      gap,
      gap,
      '',
      '',
      gap,
      '',
    ])
    expect(summaryCells(partial, 'en')[7].hover).toEqual([
      "Today's fills of some symbols are not known yet",
    ])
    // Without a cash record: no funds, equity or shares; a day lost, each figure in its colour.
    const lost = boardFigures(
      fundRow({
        carry: '-12445.6',
        trading: '50',
        fee: '10',
        day_net: '-12405.6',
        unrealized: '-12505.6',
        market_value: '4788000',
        intraday_sum: { realized: '-50', unrealized: '100', partial: false },
      }),
      [],
      null
    )
    expect(texts(lost).slice(0, 16)).toEqual([
      '—',
      '4,788,000.00',
      '—',
      '—',
      '-100.00',
      '0.00',
      '-12,445.60',
      '100.00',
      '-50.00',
      '-10.00',
      '40.00',
      '-12,405.60',
      '-12,505.60',
      '—',
      '—',
      '—',
    ])
    identities(lost)
  })

  it('active tracks only; the total line names the closed instruments it leaves out', () => {
    const closed = sym({
      full_account: 'A0010000001',
      symbol: '000001',
      q_open: 0,
      qty: 0,
      cum_realized: '1000',
    })
    const row = fundRow({ ...FUND_AB, cum_realized: '20500' })
    const fig = boardFigures(row, [sym(ACCOUNT_A), sym(ACCOUNT_B)], CASH_AB)
    expect(fig.toDate).toBe(143_500n * 10n ** 10n)
    const table = (symbols: PnlRow[], all: boolean) =>
      symbolTable({
        symbols,
        market: 'cna',
        ccy: 'CNY',
        deposits: fig.deposits,
        toDate: fig.toDate,
        all,
      })
    // The active tracks (`active_only`): the summary also holds the closed 1,000.00.
    const active = table([sym(ACCOUNT_A), sym(ACCOUNT_B)], false)
    expect(active.unlisted).toBe(1_000n * 10n ** 10n)
    expect(translate('zh-CN', 'board.totalTip', { amount: '1,000.00' })).toBe(
      '只加总列出的商品；上方摘要另含已平仓商品 1,000.00'
    )
    // A position service that answers every track anyway: the closed one is still left out.
    const anyway = table([sym(ACCOUNT_A), sym(ACCOUNT_B), closed], false)
    expect(anyway.lines).toHaveLength(1)
    expect(anyway.unlisted).toBe(1_000n * 10n ** 10n)
    // `显示已平仓`: every track listed, nothing left out.
    const all = table([sym(ACCOUNT_A), sym(ACCOUNT_B), closed], true)
    expect(all.lines.map((l) => l.track.symbol)).toEqual(['600519', '000001'])
    expect(all.lines[1].weight).toBe(0)
    expect(all.unlisted).toBe(0n)
  })
})

describe('listed tracks', () => {
  it('follow the trading App: a quantity, a trade of today or a round ended today', () => {
    expect(isActiveTrack(sym(ACCOUNT_A))).toBe(true)
    expect(isActiveTrack(sym({ qty: 0, q_open: 0 }))).toBe(false)
    expect(isActiveTrack(sym({ qty: 0, q_open: 0, fee: '5' }))).toBe(true)
    expect(isActiveTrack(sym({ qty: 0, q_open: 0, ended_lc: '13.8' }))).toBe(
      true
    )
    // Sold out today: its fills of the day are unmatched against the mark.
    expect(
      isActiveTrack(
        sym({
          q_open: 600,
          qty: 0,
          mark: '28.74',
          trading: '-72',
          intraday: {
            round_qty: 0,
            round_buy_amt: '0',
            round_sell_amt: '0',
            open_qty: -600,
            open_cost: '-17172',
          },
        })
      )
    ).toBe(true)
  })
})

describe('symbol table cells', () => {
  it('merge the liquidation cost of running rounds of one side', () => {
    const a = sym({
      ...ACCOUNT_A,
      lc_qty: 200,
      lc_amt: '342400',
      lc_fee: '51.15',
      lc_tax: '342.4',
      lc: '1710.0329',
      round_since_day: 20261030,
    })
    const b = sym({
      ...ACCOUNT_B,
      lc_qty: 300,
      lc_amt: '514500',
      lc_fee: '0',
      lc_tax: '0',
      lc: '1715',
      round_since_day: 20261101,
    })
    const t = symbolTable({
      symbols: [a, b],
      market: 'cna',
      ccy: 'CNY',
      deposits: null,
      toDate: 0n,
      all: false,
    })
    const lc = t.lines[0].liqCost
    // (342,400 − 51.15 − 342.40 + 514,500) ÷ 500 = 1,713.01.
    expect([lc.text, lc.closedQty, lc.mixedSince]).toEqual([
      '1713.01',
      500,
      true,
    ])
    expect(liqHover(lc, 'zh-CN')).toEqual(['平仓 500', '各账户本轮起算日不同'])
    expect(t.lines[0].members.map((m) => m.liqCost.text)).toEqual([
      '1710.03',
      '1715.00',
    ])
    // Without deposits the % shows `—`.
    expect(t.lines[0].pct.text).toBe('—')
  })

  it('show `—` for the established cost of positions of both sides', () => {
    const t = symbolTable({
      symbols: [
        sym(ACCOUNT_A),
        sym({ ...ACCOUNT_B, qty: -700, cost: '-1155000' }),
      ],
      market: 'cna',
      ccy: 'CNY',
      deposits: null,
      toDate: 0n,
      all: false,
    })
    expect([t.lines[0].avgCost.text, t.lines[0].spread.text]).toEqual([
      '—',
      '—',
    ])
  })

  it('weigh the listed lines by absolute value, signed', () => {
    expect([weightPct(300n, 400n), weightPct(-100n, 400n)]).toEqual([75, -25])
    expect(weightPct(5n, 0n)).toBeNull()
    expect([
      signedLots(2800),
      signedLots(150),
      signedLots(1),
      signedLots(-300),
    ]).toEqual(['28', '1.5', '0.01', '-3'])
    expect(qtyText(100000, 'fx')).toBe('100000')
  })

  it('add up the lines of the total, leaving out figures not known with *', () => {
    const { intraday: _drop, ...noFills } = ACCOUNT_B
    const t = symbolTable({
      symbols: [
        sym(ACCOUNT_A),
        sym({ ...noFills, symbol: '601899', full_account: 'A0010000004' }),
      ],
      market: 'cna',
      ccy: 'CNY',
      deposits: null,
      toDate: 0n,
      all: false,
    })
    const f: LineFigures = t.total.figures
    expect(f.splitPartial).toBe(true)
    expect(f.unrealizedDay).toBe(2_400n * 10n ** 10n)
    // A line of one track shows a figure it does not know as not known.
    const one = t.lines.find((l) => l.track.symbol === '601899')!
    expect(one.figures.unrealizedDay).toBeNull()
  })
})

describe('summary heading', () => {
  afterEach(() => {
    vi.useRealTimers()
  })

  /** 2026-11-27 09:12:06 in Shanghai. */
  const NOW = Date.UTC(2026, 10, 27, 1, 12, 6)
  /** 2026-11-27 09:09:06 in Shanghai, three minutes before {@link NOW}. */
  const AS_OF_US = (NOW - 3 * 60_000) * 1000

  it('names the trading day with its weekday and the age of the figures', () => {
    vi.useFakeTimers()
    vi.setSystemTime(NOW)
    const zh = summaryHeading(20261127, AS_OF_US, 'zh-CN', Date.now())
    expect(zh.text).toBe('最新交易日：2026/11/27 (五)．上次更新：3 分钟前')
    // The separator is U+FF0E and the colons are full-width.
    expect(zh.text.includes('．')).toBe(true)
    expect(zh.text.split('：')).toHaveLength(3)
    expect(zh.hover).toEqual([
      '截至 2026-11-27 09:09:06',
      '以服务器标价计算，与交易 App 可能差最新一根 5 分钟 K 线',
    ])
    expect(summaryHeading(20261127, AS_OF_US, 'en', Date.now()).text).toBe(
      'Latest trading day: 2026/11/27 (Fri) · Updated 3 minutes ago'
    )
    // The age goes on counting between two reads.
    vi.setSystemTime(NOW + 2 * 60_000)
    expect(updatedAgo(AS_OF_US, 'zh-CN', Date.now())).toBe('5 分钟前')
    vi.setSystemTime(NOW + 57 * 60_000)
    expect(updatedAgo(AS_OF_US, 'zh-CN', Date.now())).toBe('大约 1 小时前')
  })

  it('reads a time ahead of this computer as just now, and shows — without one', () => {
    vi.useFakeTimers()
    vi.setSystemTime(NOW)
    expect(updatedAgo((NOW + 20_000) * 1000, 'zh-CN', Date.now())).toBe(
      '不到 1 分钟前'
    )
    expect(updatedAgo((NOW + 20_000) * 1000, 'en', Date.now())).toBe(
      'less than a minute ago'
    )
    const none = summaryHeading(null, undefined, 'zh-CN', Date.now())
    expect(none.text).toBe('最新交易日：—．上次更新：—')
    expect(none.hover).toEqual([
      '以服务器标价计算，与交易 App 可能差最新一根 5 分钟 K 线',
    ])
    expect([
      tradingDayText(20261125, 'zh-CN'),
      tradingDayText(20261129, 'zh-CN'),
      tradingDayText(20261130, 'en'),
    ]).toEqual(['2026/11/25 (三)', '2026/11/29 (日)', '2026/11/30 (Mon)'])
  })
})

/** The account row of account A of the worked example (`pnl.account_detail`). */
function accountRow(over: Record<string, unknown>): PnlRow {
  return {
    level: 'account',
    node_key: 'A|A0010000001',
    fund: 'A001',
    full_account: 'A0010000001',
    market: 'cna',
    ccy: 'CNY',
    trading_day: 20261125,
    ...FIG0,
    ...over,
  } as PnlRow
}

/** The cash row of account A (`pnl.account_detail` `cash`). */
const CASH_ROW_A: CashRow = {
  fund: 'A001',
  full_account: 'A0010000001',
  ccy: 'CNY',
  transfers: '5900000',
  flows: '-4700000',
  cash: '1200000',
  orders: '0',
  margin: '0',
  recallable: '1200000',
}

/** An answer of `pnl.account_detail` for account A with every market and currency. */
function detail(
  account: PnlRow[],
  symbols: PnlRow[],
  cash: CashRow[] = [CASH_ROW_A]
): PnlAccountDetailAnswer {
  return {
    as_of_us: 1795588145000000,
    trading_days: { cna: 20261125, fx: 20261124 },
    account,
    symbols,
    lots: [],
    cash,
  }
}

describe('account board', () => {
  it('one account: the trading App summary of that account, without the bank cells', () => {
    const row = accountRow({
      ...FUND_A,
      cash: { transfers: '5900000', flows: '-4700000', cash: '1200000' },
      intraday_sum: { realized: '1400', unrealized: '2400', partial: false },
      session: true,
      dd_since_day: 20261105,
      dd_base: '0',
      dd_peak: '90000',
      mdd: '7600',
      mdd_capital: '5900000',
    })
    const fxRow = accountRow({ market: 'fx', ccy: 'USD', unrealized: '9' })
    const closed = sym({
      symbol: '000001',
      q_open: 0,
      qty: 0,
      cum_realized: '0',
    })
    const fxSym = sym({ market: 'fx', ccy: 'USD', symbol: 'EURUSD' })
    const a = detail([fxRow, row], [sym(ACCOUNT_A), closed, fxSym])
    const t = accountToday(a, 'cna', 'CNY', false)
    expect([t.tradingDay, t.session, t.empty]).toEqual([20261125, true, false])
    expect(t.rows).toEqual([row])
    const cells = summaryCells(t.figures, 'zh-CN', 'CNY', ACCOUNT_SUMMARY_KEYS)
    expect(cells.map((c) => c.key)).toEqual(SUMMARY_KEYS.slice(0, 16))
    expect(ACCOUNT_SUMMARY_KEYS).toHaveLength(16)
    // The sixteen of the worked example's account A at the server's mark; its own window.
    expect(cells.map((c) => c.text)).toEqual([
      '1,200,000.00',
      '4,782,400.00',
      '79.94%',
      '5,982,400.00',
      '62,600.00',
      '0.00',
      '16,000.00',
      '2,400.00',
      '1,400.00',
      '0.00',
      '3,800.00',
      '19,800.00',
      '82,400.00',
      '1.40%',
      '0.13%',
      '10.84',
    ])
    expect(cells[13].hover).toEqual(['82,400.00 ÷ 5,900,000.00 = 1.40%'])
    expect(cells[14].hover[0]).toBe(
      '高点 90,000.00 · 当前 82,400.00 · 回撤 7,600.00 ÷ 5,900,000.00 = 0.13%'
    )
    // The same row as a fund's gives the same figures.
    expect(
      summaryCells(
        boardFigures(
          fundRow({ ...row, level: 'fund' }),
          [sym(ACCOUNT_A)],
          CASH_A
        ),
        'zh-CN'
      )
        .slice(0, 14)
        .map((c) => c.text)
    ).toEqual(cells.slice(0, 14).map((c) => c.text))
    // The symbol table: one track per line, `%` over the account's deposits; the closed track
    // and the other market's are not listed.
    expect(t.table.lines.map((l) => [l.track.symbol, l.accounts])).toEqual([
      ['600519', 1],
    ])
    const l = t.table.lines[0]
    expect([l.account, l.qtyText, l.pct.text, l.pct.hover]).toEqual([
      'A0010000001',
      '28',
      '1.40%',
      '82,400.00 ÷ 5,900,000.00 = 1.40%',
    ])
    expect(t.table.unlisted).toBe(0n)
    // `显示已平仓` lists the closed track from the same answer.
    const all = accountToday(a, 'cna', 'CNY', true)
    expect(all.table.lines.map((x) => x.track.symbol)).toEqual([
      '600519',
      '000001',
    ])
  })

  it('the trading App summary vector, read from an account row and its cash row', () => {
    const row = accountRow({
      carry: '20000',
      trading: '5400',
      fee: '51.15',
      tax: '342.4',
      day_net: '25006.45',
      realized: '0',
      unrealized: '87606.45',
      market_value: '4788000',
      cum_realized: '1000',
    })
    const symbol = sym({
      q_open: 2000,
      qty: 2800,
      mark: '1710',
      prev_close: '1700',
      intraday: ACCOUNT_A.intraday,
      trading: '5400',
      fee: '51.15',
      tax: '342.4',
    })
    const a = detail(
      [row],
      [symbol],
      [{ ...CASH_ROW_A, transfers: '1200000', flows: '0', cash: '1200000' }]
    )
    const t = accountToday(a, 'cna', 'CNY', false)
    expect(
      summaryCells(t.figures, 'zh-CN', 'CNY', ACCOUNT_SUMMARY_KEYS).map(
        (c) => c.text
      )
    ).toEqual([
      '1,200,000.00',
      '4,788,000.00',
      '79.96%',
      '5,988,000.00',
      '62,600.00',
      '1,000.00',
      '20,000.00',
      '4,000.00',
      '1,400.00',
      '-393.55',
      '5,006.45',
      '25,006.45',
      '88,606.45',
      '7.38%',
      '—',
      '—',
    ])
    // Deposits not above zero: `%` shows `—`, as the trading App's.
    const none = accountToday(
      detail([row], [symbol], [{ ...CASH_ROW_A, transfers: '0' }]),
      'cna',
      'CNY',
      false
    )
    expect(summaryCells(none.figures, 'zh-CN')[13].text).toBe('—')
    // No rows of the tab: no PnL yet.
    expect(accountToday(detail([], [], []), 'cna', 'CNY', false).empty).toBe(
      true
    )
  })

  it('a fund board reads the same way', () => {
    const a: PnlFundBoardAnswer = {
      as_of_us: 1795588145000000,
      trading_days: { cna: 20261125 },
      session: { cna: false },
      fund: [fundRow(FUND_AB)],
      cash: [
        {
          ccy: 'CNY',
          accounts: 2,
          transfers: '7900000',
          flows: '-5835500',
          cash: '2064500',
        },
      ],
      symbols: [sym(ACCOUNT_A), sym(ACCOUNT_B)],
    }
    const t = fundToday(a, 'cna', 'CNY', false)
    expect([t.tradingDay, t.session, t.figures.accounts]).toEqual([
      20261125,
      false,
      2,
    ])
    expect(summaryCells(t.figures, 'zh-CN')).toHaveLength(18)
    expect(t.table.lines[0].accounts).toBe(2)
  })
})

describe('board answer', () => {
  it('reads the fund row, its cash and its trading day', () => {
    const cash: FundCashRow = {
      ccy: 'CNY',
      accounts: 2,
      transfers: '7900000',
      flows: '-5835500',
      cash: '2064500',
    }
    const a: PnlFundBoardAnswer = {
      as_of_us: 1795588145000000,
      trading_days: { cna: 20261125, fx: 20261124 },
      session: { cna: true },
      fund: [fundRow(FUND_AB)],
      cash: [cash],
      symbols: [sym(ACCOUNT_A), sym(ACCOUNT_B)],
    }
    const row = rowOf(a.fund, 'cna', 'CNY')
    expect(row?.node_key).toBe('F|A001')
    expect(boardCash(a, row, 'CNY')?.cash).toBe(2_064_500n * 10n ** 10n)
    // The fund row's own cash wins.
    const own = fundRow({
      ...FUND_AB,
      cash: { transfers: '1', flows: '0', cash: '1' },
    })
    expect(boardCash(a, own, 'CNY')?.cash).toBe(10n ** 10n)
    expect(boardCash(a, row, 'USD')).toBeNull()
  })
})
