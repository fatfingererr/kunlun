import { describe, expect, it } from 'vitest'
import {
  boardFigures,
  isActiveTrack,
  summaryCells,
  symbolTable,
} from './fund-board'
import {
  accountTrendPoints,
  dayPoint,
  fetchRange,
  pointHover,
  trendPoints,
} from './fund-days'
import {
  accountDaysOf,
  accountDaysParams,
  accountDetailParams,
  boardCash,
  boardErrors,
  boardParams,
  boardSession,
  dayOf,
  daysErrors,
  daysOf,
  daysParams,
  detailHoldsTab,
  isOpNotServed,
  rowOf,
  tradingDayOf,
} from './fund-wire'
import type {
  CashRow,
  FundDayRow,
  PnlAccountDaysAnswer,
  PnlFundBoardAnswer,
  PnlFundDaysAnswer,
} from './types'

const U = 10n ** 10n

/**
 * A whole answer of `pnl.fund_board` as kunlun-system writes it (`docs/protocols/client-v1.md`
 * §11.5): the fund row with its typed fields first, then the figures, then the fields of the
 * level; the symbol row as kunlun-position sends it, every field of the level included.
 */
const BOARD: PnlFundBoardAnswer = JSON.parse(String.raw`{
  "as_of_us": 1795588145000000,
  "trading_days": {"cna": 20261125, "fx": 20261124},
  "session": {"cna": true},
  "fund": [
    {"level": "fund", "node_key": "F|A001", "fund": "A001", "market": "cna", "ccy": "CNY", "trading_day": 20261125,
     "accounts": 2,
     "dd_since_day": 20261105, "dd_base": "0", "dd_peak": "150000", "mdd": "7500", "mdd_capital": "7900000",
     "cash": {"transfers": "7900000", "flows": "-5835500", "cash": "2064500"},
     "intraday_sum": {"realized": "1400", "unrealized": "4500", "partial": false},
     "session": true,
     "transfer_pnl": {"day": "0", "cum": "0"},
     "carry": "24000", "trading": "5900", "day_pnl": "29900", "fee": "0", "tax": "0", "day_net": "29900",
     "realized": "19500", "unrealized": "123000", "market_value": "5978000", "cum_realized": "19500",
     "cum_fee": "0", "cum_tax": "0",
     "mark_kind": "none"}
  ],
  "cash": [
    {"ccy": "CNY", "accounts": 2, "transfers": "7900000", "flows": "-5835500", "cash": "2064500"}
  ],
  "symbols": [
    {"level": "symbol", "node_key": "S|A0010000001|600519|0", "fund": "A001", "full_account": "A0010000001",
     "market": "cna", "ccy": "CNY", "trading_day": 20261125,
     "lc_qty": 0, "round_since_day": 20261030, "ended_qty": 0,
     "dd_since_day": 20261030, "dd_base": "0", "dd_peak": "90000", "mdd": "7600", "mdd_capital": "5900000",
     "carry": "16000", "trading": "3800", "day_pnl": "19800", "fee": "0", "tax": "0", "day_net": "19800",
     "realized": "0", "unrealized": "82400", "market_value": "4782400", "cum_realized": "0", "cum_fee": "0", "cum_tax": "0",
     "symbol": "600519", "trade_class": 0, "q_open": 2000, "qty": 2800, "cost": "4700000", "avg_cost": "1678.571428",
     "mark": "1708", "mark_kind": "quote", "mark_ts_us": 1795588100000000, "prev_close": "1700",
     "intraday": {"round_qty": 200, "round_buy_amt": "341000", "round_sell_amt": "342400", "open_qty": 800, "open_cost": "1364000"},
     "lc_amt": "0", "lc_fee": "0", "lc_tax": "0"}
  ]
}`)

/**
 * The answer of `pnl.fund_board` that the manager SDK's protocol test
 * (`sdk/manager/rust/tests/protocol.rs`, `the_fund_board_and_days_are_typed`) decodes into
 * kunlun-common's `PnlFundBoardAnswer`.
 */
const SDK_BOARD: PnlFundBoardAnswer =
  JSON.parse(String.raw`{"as_of_us": 1795588145000000, "trading_days": {"cna": 20261125, "fx": 20261124}, "session": {"cna": true},
            "fund": [{"level": "fund", "node_key": "F|A001", "fund": "A001", "market": "cna", "ccy": "CNY", "trading_day": 20261125, "accounts": 2,
                      "carry": "24000", "trading": "5900", "day_pnl": "29900", "day_net": "29900", "realized": "19500", "unrealized": "123000",
                      "market_value": "5978000", "cash": {"transfers": "7900000", "flows": "-5835500", "cash": "2064500"},
                      "intraday_sum": {"realized": "1400", "unrealized": "4500", "partial": false}, "session": true,
                      "transfer_pnl": {"day": "0", "cum": "0"}}],
            "cash": [{"ccy": "CNY", "accounts": 2, "transfers": "7900000", "flows": "-5835500", "cash": "2064500"}],
            "symbols": [{"level": "symbol", "node_key": "S|A0010000001|600519|0", "fund": "A001", "full_account": "A0010000001", "market": "cna", "ccy": "CNY",
                         "symbol": "600519", "q_open": 2000, "qty": 2800, "mark": "1708", "prev_close": "1700",
                         "intraday": {"round_qty": 200, "round_buy_amt": "341000", "round_sell_amt": "342400", "open_qty": 800, "open_cost": "1364000"},
                         "carry": "16000", "trading": "3800", "day_net": "19800", "unrealized": "82400", "market_value": "4782400"}]}`)

/**
 * The answer of `pnl.fund_days` of the same SDK test (decoded into `PnlFundDaysAnswer`): a
 * Saturday stored without its day summary whose worked-out flows did not reconcile
 * (`cash_mismatch`, the answer's `check`), and a Tuesday with its summary and a revision.
 */
const SDK_DAYS: PnlFundDaysAnswer =
  JSON.parse(String.raw`{"fund": "A001", "market": "cna", "ccy": "CNY", "as_of_us": 1795588145000000, "from_day": 20261105, "to_day": 20261124,
            "days": [{"trading_day": 20261121, "session": false, "session_source": "weekday", "revision": 0, "version": 3, "accounts": 2,
                      "figures": {"unrealized": "112600", "market_value": "4782400"}, "intraday": null,
                      "cash": {"transfers": "5900000", "flows": null, "cash": null}, "drawdown": null, "transfer_pnl": {"day": "0", "cum": "0"},
                      "derived": ["market_value", "transfers", "cash_mismatch"]},
                     {"trading_day": 20261124, "session": true, "session_source": "position", "revision": 1, "version": 9, "accounts": 2,
                      "figures": {"unrealized": "112600", "market_value": "4782400"}, "intraday": {"realized": "0", "unrealized": "0", "partial": false},
                      "cash": {"transfers": "5900000", "flows": "-4700000", "cash": "1200000"},
                      "drawdown": {"since_day": 20261105, "base": "0", "peak": "150000", "mdd": "37400", "capital": "5900000"},
                      "transfer_pnl": {"day": "0", "cum": "0"}, "derived": []}],
            "check": {"flows_match": false, "transfers_match": true, "checked_us": 1, "accounts": []}}`)

/**
 * The example answer of `pnl.fund_days` of `docs/protocols/client-v1.md` §11.5: a Saturday stored
 * without its day summary, every part worked out and reconciled.
 */
const DOC_DAYS: PnlFundDaysAnswer =
  JSON.parse(String.raw`{ "fund": "A001", "market": "cna", "ccy": "CNY", "as_of_us": 1795588145000000, "from_day": 20261121, "to_day": 20261124,
    "days": [ { "trading_day": 20261121, "session": false, "session_source": "weekday", "revision": 0, "version": 1795450000000000,
                "accounts": 2, "figures": { "carry": "0", "trading": "0", "day_pnl": "0", "fee": "0", "tax": "0", "day_net": "0",
                "realized": "0", "unrealized": "112600", "market_value": "4782400", "cum_realized": "0", "cum_fee": "0", "cum_tax": "0" },
                "intraday": { "realized": "0", "unrealized": "0", "partial": false },
                "cash": { "transfers": "5900000", "flows": "-3337400", "cash": "2562600" }, "drawdown": null,
                "transfer_pnl": { "day": "0", "cum": "0" }, "derived": ["market_value", "intraday", "flows", "transfers"] } ],
    "check": { "flows_match": true, "transfers_match": true, "checked_us": 1795588145000000,
               "accounts": [ { "full_account": "A0010000001", "flows": "-4700000", "position_flows": "-4700000",
                               "transfers": "5900000", "position_transfers": "5900000" } ] } }`)

/**
 * An answer of `pnl.account_days` by its contract: the answer of `pnl.fund_days` with
 * `full_account`, `fund` the account's fund, the days without a bank transfer PnL and the `check`
 * of that account only. A Saturday worked out whose flows did not reconcile, and a Tuesday with
 * its summary.
 */
const ACCOUNT_DAYS: PnlAccountDaysAnswer =
  JSON.parse(String.raw`{"fund": "A001", "full_account": "A0010000001", "market": "cna", "ccy": "CNY", "as_of_us": 1795588145000000,
            "from_day": 20261105, "to_day": 20261124,
            "days": [{"trading_day": 20261121, "session": false, "session_source": "weekday", "revision": 0, "version": 3, "accounts": null,
                      "figures": {"carry": "0", "trading": "0", "day_pnl": "0", "fee": "0", "tax": "0", "day_net": "0", "realized": "0",
                                  "unrealized": "62600", "market_value": "4762600", "cum_realized": "0", "cum_fee": "0", "cum_tax": "0"},
                      "intraday": null, "cash": {"transfers": "5900000", "flows": "-4700000", "cash": "1200000"}, "drawdown": null,
                      "derived": ["market_value", "flows", "transfers"]},
                     {"trading_day": 20261124, "session": true, "session_source": "position", "revision": 0, "version": 9, "accounts": null,
                      "figures": {"carry": "0", "trading": "0", "day_pnl": "0", "fee": "0", "tax": "0", "day_net": "0", "realized": "0",
                                  "unrealized": "62600", "market_value": "4762600", "cum_realized": "0", "cum_fee": "0", "cum_tax": "0"},
                      "intraday": {"realized": "0", "unrealized": "0", "partial": false},
                      "cash": {"transfers": "5900000", "flows": "-4700000", "cash": "1200000"},
                      "drawdown": {"since_day": 20261105, "base": "0", "peak": "90000", "mdd": "27400", "capital": "5900000"},
                      "derived": []}],
            "check": {"flows_match": false, "transfers_match": true, "checked_us": 1,
                      "accounts": [{"full_account": "A0010000001", "flows": "-4700500", "position_flows": "-4700000",
                                    "transfers": "5900000", "position_transfers": "5900000"}]}}`)

/**
 * The answer of `pnl.account_days` that the manager SDK's protocol test
 * (`sdk/manager/rust/tests/protocol.rs`, `the_days_of_one_account_are_typed`) decodes into
 * kunlun-common's `PnlFundDaysAnswer`: a Saturday worked out and reconciled, with partial fills,
 * and a Tuesday with its summary.
 */
const SDK_ACCOUNT_DAYS: PnlAccountDaysAnswer =
  JSON.parse(String.raw`{"fund": "A001", "full_account": "A0010000004", "market": "cna", "ccy": "CNY", "as_of_us": 1795588145000000,
            "from_day": 20261120, "to_day": 20261124,
            "days": [{"trading_day": 20261121, "session": false, "session_source": "weekday", "revision": 0, "version": 3, "accounts": null,
                      "figures": {"unrealized": "12600", "market_value": "1195600"}, "intraday": {"realized": "0", "unrealized": "2100", "partial": true},
                      "cash": {"transfers": "2000000", "flows": "514500", "cash": "2514500"}, "drawdown": null,
                      "derived": ["market_value", "intraday", "flows", "transfers"]},
                     {"trading_day": 20261124, "session": true, "session_source": "position", "revision": 0, "version": 9, "accounts": null,
                      "figures": {"unrealized": "12600", "market_value": "1195600"}, "intraday": {"realized": "0", "unrealized": "0", "partial": false},
                      "cash": {"transfers": "2000000", "flows": "514500", "cash": "2514500"},
                      "drawdown": {"since_day": 20261105, "base": "0", "peak": "30000", "mdd": "17400", "capital": "2000000"}, "derived": []}],
            "check": {"flows_match": true, "transfers_match": true, "checked_us": 1, "accounts": [
                {"full_account": "A0010000004", "flows": "514500", "position_flows": "514500", "transfers": "2000000", "position_transfers": "2000000"}]}}`)

/** Today's figures of a board answer, as the dashboard reads them. */
function today(a: PnlFundBoardAnswer) {
  const fundRow = rowOf(a.fund, 'cna', 'CNY')
  const symbols = a.symbols.filter((r) => r.market === 'cna' && r.ccy === 'CNY')
  const cash = boardCash(a, fundRow, 'CNY')
  return {
    fundRow,
    symbols,
    cash,
    figures: boardFigures(fundRow, symbols, cash),
  }
}

/** A server error as the shell hands it to the window. */
function serverError(
  code: number,
  slug: string,
  retriable: boolean,
  reason?: string
) {
  return {
    kind: 'server',
    message: slug,
    retriable,
    code,
    error: { code, slug, retriable, reason: reason ?? null, message: slug },
  }
}

describe('pnl.fund_board answers', () => {
  it('give the summary of the fund row, its cash and its matched fills', () => {
    const t = today(BOARD)
    expect(t.fundRow?.node_key).toBe('F|A001')
    expect([
      tradingDayOf(BOARD, 'cna'),
      boardSession(BOARD, t.fundRow, 'cna'),
    ]).toEqual([20261125, true])
    expect(t.cash).toEqual({
      transfers: 7_900_000n * U,
      flows: -5_835_500n * U,
      cash: 2_064_500n * U,
      accounts: null,
    })
    const cells = summaryCells(t.figures, 'zh-CN')
    expect(cells.map((c) => c.text)).toEqual([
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
      '0.09%',
      '19.00',
      '0.00',
      '0.00',
    ])
    const f = t.figures
    expect(f.priorRealized + f.toYesterday + f.dayPnl).toBe(f.toDate)
    expect(f.baseline + f.trading).toBe(f.dayPnl)
    expect(f.unrealizedDay + f.realizedDay + f.charges).toBe(f.trading)
    expect(f.accounts).toBe(2)
    expect(cells[14].hover).toEqual([
      '高点 150,000.00 · 当前 142,500.00 · 回撤 7,500.00 ÷ 7,900,000.00 = 0.09%',
      '起算日 2026-11-05',
      '分母为初始资金',
    ])
    expect(cells[15].hover[0]).toBe(
      '区间盈亏 142,500.00 ÷ 最大回撤 7,500.00 = 19.00'
    )
  })

  it('give the symbol table of the symbol rows as kunlun-position sends them', () => {
    const t = today(BOARD)
    expect(isActiveTrack(t.symbols[0])).toBe(true)
    const table = symbolTable({
      symbols: t.symbols,
      market: 'cna',
      ccy: 'CNY',
      deposits: t.figures.deposits,
      toDate: t.figures.toDate,
      all: false,
    })
    expect(table.lines).toHaveLength(1)
    const l = table.lines[0]
    expect([
      l.track.symbol,
      l.account,
      l.accounts,
      l.qtyText,
      l.weight,
      l.avgCost.text,
      l.liqCost.text,
      l.mark.text,
      l.mark.tsUs,
      l.spread.text,
      l.pct.text,
      l.drawdown.mdd,
      l.drawdown.recovery,
    ]).toEqual([
      '600519',
      'A0010000001',
      1,
      '28',
      100,
      '1678.57',
      '0.00',
      '1708.00',
      1795588100000000,
      '1.75%',
      '1.04%',
      '0.13%',
      '10.84',
    ])
    expect(l.figures).toMatchObject({
      toYesterday: 62_600n * U,
      priorRealized: 0n,
      baseline: 16_000n * U,
      unrealizedDay: 2_400n * U,
      realizedDay: 1_400n * U,
      charges: 0n,
      trading: 3_800n * U,
      dayPnl: 19_800n * U,
      toDate: 82_400n * U,
      baselinePartial: false,
      splitPartial: false,
    })
    // The other account's track of the summary is not among the symbol rows of this answer.
    expect(table.unlisted).toBe(60_100n * U)
  })

  it('read the answer the SDK decodes: the fund row carries its cash, fills and session', () => {
    const t = today(SDK_BOARD)
    const texts = summaryCells(t.figures, 'zh-CN').map((c) => c.text)
    expect([texts[0], texts[7], texts[8], texts[12], texts[13]]).toEqual([
      '2,064,500.00',
      '4,500.00',
      '1,400.00',
      '123,000.00',
      '1.56%',
    ])
    expect(boardSession(SDK_BOARD, t.fundRow, 'cna')).toBe(true)
    // Without the fund row's own cash, the cash row of the currency.
    const { cash: _own, ...bare } = t.fundRow!
    expect(boardCash(SDK_BOARD, bare, 'CNY')?.cash).toBe(2_064_500n * U)
    expect(boardCash(SDK_BOARD, bare, 'CNY')?.accounts).toBe(2)
  })
})

describe('pnl.fund_days answers', () => {
  it('draw the trading days, a revision named; a day with its summary keeps its cash', () => {
    const points = trendPoints(SDK_DAYS)
    expect(points.map((p) => [p.day, p.revision, p.live])).toEqual([
      [20261124, 1, false],
    ])
    const p = points[0]
    expect([
      p.values.cash,
      p.values.marketValue,
      p.values.equity,
      p.values.exposure,
      p.values.toDate,
      p.values.pct,
      p.values.mdd,
      p.values.recovery,
      p.values.unrealizedDay,
    ]).toEqual([
      1_200_000n * U,
      4_782_400n * U,
      5_982_400n * U,
      7994n,
      112_600n * U,
      191n,
      63n,
      301n,
      0n,
    ])
    expect(pointHover(p, 'mdd', 'zh-CN')).toEqual([
      '11/24 · 修订 1',
      '0.63%',
      '回撤 37,400.00 ÷ 5,900,000.00 = 0.63%',
    ])
  })

  it('leave the cash of a worked-out day empty when its flows did not reconcile; % stays', () => {
    const [sat] = daysOf(SDK_DAYS)
    expect([sat.session, sat.sessionSource, sat.cash]).toEqual([
      false,
      'weekday',
      { transfers: 5_900_000n * U, flows: null, cash: null, accounts: null },
    ])
    const p = dayPoint(sat)
    expect([p.values.cash, p.values.equity, p.values.exposure]).toEqual([
      null,
      null,
      null,
    ])
    expect(pointHover(p, 'cash', 'zh-CN')).toEqual(['11/21', '部署前未记录'])
    expect(pointHover(p, 'exposure', 'zh-CN')[1]).toBe('部署前未记录')
    expect(pointHover(p, 'pct', 'zh-CN')).toEqual([
      '11/21',
      '1.91%',
      '112,600.00 ÷ 5,900,000.00 = 1.91%',
      '部署前由成交与转账推算',
    ])
    expect(pointHover(p, 'unrealizedDay', 'zh-CN')[1]).toBe(
      '尚未获取当日成交数据'
    )
    expect(p.reasons.mdd).toBe('ddFrom')
  })

  it('draw a worked-out day that reconciled, saying so', () => {
    const [sat] = daysOf(DOC_DAYS)
    const p = dayPoint(sat)
    expect([
      p.values.cash,
      p.values.equity,
      p.values.exposure,
      p.values.pct,
      p.values.unrealizedDay,
    ]).toEqual([2_562_600n * U, 7_345_000n * U, 6511n, 191n, 0n])
    expect(pointHover(p, 'cash', 'zh-CN')).toEqual([
      '11/21',
      '43.43% (2,562,600.00)',
      '初始资金 5,900,000.00',
      '部署前由成交与转账推算',
    ])
    // A Saturday is not drawn.
    expect(trendPoints(DOC_DAYS)).toEqual([])
  })

  it('follow the mismatch tags and the check over what a day carries', () => {
    const base = DOC_DAYS.days[0]
    const tagged = (derived: FundDayRow['derived']): FundDayRow => ({
      ...base,
      derived,
    })
    expect(
      dayOf(tagged(['market_value', 'transfers', 'cash_mismatch'])).cash
    ).toEqual({
      transfers: 5_900_000n * U,
      flows: null,
      cash: null,
      accounts: null,
    })
    expect(
      dayOf(tagged(['market_value', 'flows', 'transfers_mismatch'])).cash
    ).toEqual({
      transfers: null,
      flows: -3_337_400n * U,
      cash: null,
      accounts: null,
    })
    const check = { flows_match: false, transfers_match: true }
    expect(dayOf(base, check).cash?.cash).toBeNull()
    expect(dayOf(base, check).cash?.transfers).toBe(5_900_000n * U)
    expect(
      dayOf(base, { flows_match: true, transfers_match: false }).cash
    ).toEqual({
      transfers: null,
      flows: -3_337_400n * U,
      cash: null,
      accounts: null,
    })
    // A day with its summary is not worked out: the check does not reach it.
    const stored = SDK_DAYS.days[1]
    expect(dayOf(stored, check).cash?.cash).toBe(1_200_000n * U)
  })
})

describe('pnl.account_days answers', () => {
  it('read the days as a fund days, under the account check, without a bank transfer PnL', () => {
    const [sat, tue] = accountDaysOf(ACCOUNT_DAYS)
    // The Saturday's flows did not reconcile: no flows and no cash; the transfers stay.
    expect([sat.day, sat.session, sat.cash]).toEqual([
      20261121,
      false,
      { transfers: 5_900_000n * U, flows: null, cash: null, accounts: null },
    ])
    expect([sat.transferDay, sat.transferCum]).toEqual([null, null])
    // The Tuesday has its summary: its cash as stored, its window.
    expect(tue.cash?.cash).toBe(1_200_000n * U)
    expect(tue.drawdown).toEqual({
      sinceDay: 20261105,
      base: 0n,
      peak: 90_000n * U,
      mdd: 27_400n * U,
      capital: 5_900_000n * U,
    })
    // A bank transfer PnL on a day of an account is not the account's.
    const carried = accountDaysOf({
      days: [
        {
          ...ACCOUNT_DAYS.days[1],
          transfer_pnl: { day: '5', cum: '5' },
        } as FundDayRow,
      ],
    })
    expect([carried[0].transferDay, carried[0].transferCum]).toEqual([
      null,
      null,
    ])
    // The fund's reader of the same days takes the transfer PnL a fund day carries.
    expect(
      daysOf({
        days: [
          { ...ACCOUNT_DAYS.days[1], transfer_pnl: { day: '5', cum: '5' } },
        ],
      })[0].transferDay
    ).toBe(5n * U)
  })

  it('read the answer the SDK decodes: a reconciled Saturday folded into the Tuesday', () => {
    const [sat, tue] = accountDaysOf(SDK_ACCOUNT_DAYS)
    expect([
      sat.session,
      sat.sessionSource,
      sat.accounts,
      sat.cash?.cash,
      sat.intraday?.partial,
      sat.transferDay,
    ]).toEqual([false, 'weekday', null, 2_514_500n * U, true, null])
    expect(sat.derived).toEqual([
      'market_value',
      'intraday',
      'flows',
      'transfers',
    ])
    expect(tue.drawdown?.mdd).toBe(17_400n * U)
    const points = accountTrendPoints(SDK_ACCOUNT_DAYS)
    expect(points.map((p) => p.day)).toEqual([20261124])
    const p = points[0]
    expect([
      p.values.cash,
      p.values.toDate,
      p.values.pct,
      p.values.mdd,
      p.values.recovery,
      p.values.unrealizedDay,
    ]).toEqual([2_514_500n * U, 12_600n * U, 63n, 87n, 72n, 2_100n * U])
    expect(pointHover(p, 'unrealizedDay', 'zh-CN')).toEqual([
      '11/24',
      '0.11% (2,100.00)',
      '初始资金 2,000,000.00',
      '含 11/21（六） 的 2,100.00',
    ])
  })

  it('draw the trading days with each day over the account deposits', () => {
    const points = accountTrendPoints(ACCOUNT_DAYS)
    expect(points.map((p) => p.day)).toEqual([20261124])
    const p = points[0]
    expect([
      p.values.cash,
      p.values.toDate,
      p.values.pct,
      p.values.mdd,
      p.values.recovery,
      p.values.transferDay,
    ]).toEqual([1_200_000n * U, 62_600n * U, 106n, 46n, 228n, null])
    expect(pointHover(p, 'pct', 'zh-CN')).toEqual([
      '11/24',
      '1.06%',
      '62,600.00 ÷ 5,900,000.00 = 1.06%',
    ])
    expect(p.reasons.transferDay).toBe('notRecorded')
  })
})

describe('account requests', () => {
  it('send the parameters of pnl.account_days and pnl.account_detail', () => {
    expect(
      JSON.stringify(
        accountDaysParams('A0010000004', 'cna', fetchRange(20261127, '60'))
      )
    ).toBe(
      '{"full_account":"A0010000004","market":"cna","ccy":"CNY","from_day":20260821,"to_day":20261126}'
    )
    expect(
      JSON.stringify(
        accountDaysParams('A0010000004', 'cna', fetchRange(20261127, 'all'))
      )
    ).toBe(
      '{"full_account":"A0010000004","market":"cna","ccy":"CNY","to_day":20261126}'
    )
    // The same days as a fund's: only the key of the node differs.
    for (const r of ['20', '60', '120', 'all'] as const) {
      const { fund: _f, ...fund } = daysParams(
        'A001',
        'cna',
        fetchRange(20261127, r)
      )
      const { full_account: _a, ...account } = accountDaysParams(
        'A0010000004',
        'cna',
        fetchRange(20261127, r)
      )
      expect(account).toEqual(fund)
    }
    expect(JSON.stringify(accountDetailParams('A0010000004', 'cna'))).toBe(
      '{"full_account":"A0010000004","market":"cna","ccy":"CNY"}'
    )
  })

  it('take the board from the page read while its filter lets the tab through', () => {
    expect(
      [
        { market: '', ccy: '' },
        { market: 'cna', ccy: '' },
        { market: '', ccy: 'CNY' },
        { market: 'cna', ccy: 'CNY' },
        { market: 'fx', ccy: '' },
        { market: '', ccy: 'USD' },
        { market: 'cna', ccy: 'USD' },
      ].map((f) => detailHoldsTab(f, 'cna'))
    ).toEqual([true, true, true, true, false, false, false])
  })

  it('read the cash of the account row, else the cash row of the currency', () => {
    const row = {
      ...today(BOARD).fundRow!,
      level: 'account',
      node_key: 'A|A0010000001',
      full_account: 'A0010000001',
    }
    const cashRow: CashRow = {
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
    const detail = { cash: [cashRow] }
    expect(boardCash(detail, row, 'CNY')?.cash).toBe(2_064_500n * U)
    const { cash: _own, ...bare } = row
    expect(boardCash(detail, bare, 'CNY')).toEqual({
      transfers: 5_900_000n * U,
      flows: -4_700_000n * U,
      cash: 1_200_000n * U,
      accounts: null,
    })
    expect(boardCash(detail, bare, 'USD')).toBeNull()
    // An account row says whether today is a trading day.
    expect(boardSession(null, row, 'cna')).toBe(true)
  })
})

describe('requests', () => {
  it('send the parameters kunlun-common decodes', () => {
    // `{"fund":"A001","market":"cna","ccy":"CNY"}` and with `"all_symbols":true`.
    expect(JSON.stringify(boardParams('A001', 'cna', false))).toBe(
      '{"fund":"A001","market":"cna","ccy":"CNY"}'
    )
    expect(JSON.stringify(boardParams('A001', 'cna', true))).toBe(
      '{"fund":"A001","market":"cna","ccy":"CNY","all_symbols":true}'
    )
    expect(
      JSON.stringify(daysParams('A001', 'cna', fetchRange(20261125, '20')))
    ).toBe(
      '{"fund":"A001","market":"cna","ccy":"CNY","from_day":20261014,"to_day":20261124}'
    )
    expect(
      JSON.stringify(daysParams('A001', 'cna', fetchRange(20261125, 'all')))
    ).toBe('{"fund":"A001","market":"cna","ccy":"CNY","to_day":20261124}')
  })

  it('ask for ranges kunlun-system accepts: from before to, at most three years', () => {
    /** The same date three years before `day` (28 February for a 29 February). */
    const floor = (day: number) => {
      const y = Math.floor(day / 10_000) - 3
      const md = day % 10_000
      return md === 229 ? y * 10_000 + 228 : y * 10_000 + md
    }
    for (const t of [20261125, 20260101, 20280301, 20280229]) {
      for (const r of ['20', '60', '120', 'all'] as const) {
        const p = daysParams('A001', 'cna', fetchRange(t, r))
        expect(p.to_day).toBeLessThan(t)
        if (p.from_day !== undefined) {
          expect(p.from_day).toBeLessThanOrEqual(p.to_day!)
          expect(p.from_day).toBeGreaterThanOrEqual(floor(p.to_day!))
        }
      }
    }
  })
})

describe('errors', () => {
  const unknownOp = serverError(4004, 'unsupported_message', false)
  const notAvailable = serverError(
    4004,
    'unsupported_message',
    false,
    'not_available'
  )
  const positionDown = serverError(
    6102,
    'position_unavailable',
    true,
    'no_answer'
  )
  const dataDown = serverError(
    6100,
    'store_unavailable',
    true,
    'data_unavailable'
  )

  it('fall back to the card layout only for a kunlun-system without the board', () => {
    expect([isOpNotServed(unknownOp), isOpNotServed(notAvailable)]).toEqual([
      true,
      false,
    ])
    expect(boardErrors(unknownOp, null)).toEqual({
      fallback: true,
      today: null,
      trendNotServed: false,
      trend: null,
    })
  })

  it('keep the errors of today and of the days in their own blocks', () => {
    // kunlun-position not answering, or `[position_query]` off: today's blocks, the trend as it is.
    for (const e of [positionDown, notAvailable]) {
      expect(boardErrors(e, null)).toEqual({
        fallback: false,
        today: e,
        trendNotServed: false,
        trend: null,
      })
    }
    // kunlun-data not answering or not able to read the days: the trend only.
    for (const e of [dataDown, notAvailable]) {
      expect(boardErrors(null, e)).toEqual({
        fallback: false,
        today: null,
        trendNotServed: false,
        trend: e,
      })
    }
    // A kunlun-system without the days: a notice in place of the trend.
    expect(boardErrors(null, unknownOp)).toEqual({
      fallback: false,
      today: null,
      trendNotServed: true,
      trend: null,
    })
    expect(boardErrors(undefined, undefined)).toEqual({
      fallback: false,
      today: null,
      trendNotServed: false,
      trend: null,
    })
  })

  it('give the trend of an account a notice when kunlun-system does not know its days', () => {
    expect(daysErrors(unknownOp)).toEqual({ trendNotServed: true, trend: null })
    for (const e of [dataDown, notAvailable]) {
      expect(daysErrors(e)).toEqual({ trendNotServed: false, trend: e })
    }
    expect(daysErrors(null)).toEqual({ trendNotServed: false, trend: null })
  })
})
