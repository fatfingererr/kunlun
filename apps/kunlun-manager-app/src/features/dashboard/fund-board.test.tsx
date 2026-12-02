import { QueryClient, QueryClientProvider } from '@tanstack/react-query'
import { renderToStaticMarkup } from 'react-dom/server'
import { afterEach, describe, expect, it, vi } from 'vitest'
import { I18nProvider } from '@/i18n/provider'
import { boardFigures, symbolTable } from '@/lib/fund-board'
import { trendPoints } from '@/lib/fund-days'
import { cashOf } from '@/lib/fund-wire'
import type { Lang, PnlRow } from '@/lib/types'
import { SymbolTable } from './symbol-table'
import { SUMMARY_FIGURE_SIZE, TodaySummary } from './today-summary'
import { TrendGrid } from './trend-grid'

vi.mock('@tanstack/react-router', async (original) => ({
  ...(await original<typeof import('@tanstack/react-router')>()),
  Link: ({ children }: { children?: React.ReactNode }) => <a>{children}</a>,
}))

function render(node: React.ReactNode, lang: Lang = 'zh-CN') {
  const client = new QueryClient()
  return renderToStaticMarkup(
    <QueryClientProvider client={client}>
      <I18nProvider initial={lang}>{node}</I18nProvider>
    </QueryClientProvider>
  )
}

const text = (html: string) =>
  html
    .replace(/<[^>]+>/g, ' ')
    .replace(/&amp;/g, '&')
    .replace(/\s+/g, ' ')
    .trim()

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

const track = (account: string, over: Record<string, unknown>): PnlRow =>
  ({
    level: 'symbol',
    node_key: `S|${account}|600519|0`,
    fund: 'A001',
    full_account: account,
    market: 'cna',
    ccy: 'CNY',
    symbol: '600519',
    trade_class: 0,
    mark: '1708',
    prev_close: '1700',
    ...FIG0,
    ...over,
  }) as PnlRow

const SYMBOLS = [
  track('A0010000001', {
    q_open: 2000,
    qty: 2800,
    cost: '4700000',
    avg_cost: '1678.5714',
    intraday: {
      round_qty: 200,
      round_buy_amt: '341000',
      round_sell_amt: '342400',
      open_qty: 800,
      open_cost: '1364000',
    },
    carry: '16000',
    trading: '3800',
    day_net: '19800',
    unrealized: '82400',
    market_value: '4782400',
  }),
  track('A0010000004', {
    q_open: 1000,
    qty: 700,
    cost: '1155000',
    avg_cost: '1650',
    intraday: {
      round_qty: 0,
      round_buy_amt: '0',
      round_sell_amt: '0',
      open_qty: -300,
      open_cost: '-514500',
    },
    carry: '8000',
    trading: '2100',
    day_net: '10100',
    realized: '19500',
    unrealized: '40600',
    market_value: '1195600',
    cum_realized: '19500',
  }),
]

const FUND = {
  level: 'fund',
  node_key: 'F|A001',
  fund: 'A001',
  market: 'cna',
  ccy: 'CNY',
  trading_day: 20261125,
  accounts: 2,
  ...FIG0,
  carry: '24000',
  trading: '5900',
  day_pnl: '29900',
  day_net: '29900',
  realized: '19500',
  unrealized: '123000',
  market_value: '5978000',
  cum_realized: '19500',
  transfer_pnl: { day: '0', cum: '0' },
} as PnlRow

const CASH = cashOf({
  transfers: '7900000',
  flows: '-5835500',
  cash: '2064500',
})

describe('fund board blocks', () => {
  afterEach(() => {
    vi.useRealTimers()
  })

  it('show the summary under its heading', () => {
    // Three minutes after the figures were taken.
    vi.useFakeTimers()
    vi.setSystemTime(Math.floor(1795588145000000 / 1000) + 3 * 60_000)
    const html = render(
      <TodaySummary
        figures={boardFigures(FUND, SYMBOLS, CASH)}
        tradingDay={20261125}
        asOfUs={1795588145000000}
        ccy='CNY'
      />
    )
    const s = text(html)
    expect(s).toContain('最新交易日：2026/11/25 (三)．上次更新：3 分钟前')
    expect(s).not.toContain('人民币')
    expect(s).not.toContain('各账户合计（不含银行）')
    expect(s).toContain('资金 2,064,500.00')
    expect(s).toContain('持仓占比 74.33%')
    expect(s).toContain('至今盈亏 142,500.00')
    expect(s).toContain('当日银行转移损益 0.00')
    expect(html).toContain('text-red-600')
    // Six cells to a row on a wide window, the figures sized by their cell.
    expect(html).toContain('@4xl:grid-cols-6')
    expect(html.split(`font-size:${SUMMARY_FIGURE_SIZE}`)).toHaveLength(19)
    expect(html).toContain('whitespace-nowrap')
    const en = text(
      render(
        <TodaySummary
          figures={boardFigures(FUND, SYMBOLS, CASH)}
          tradingDay={20261125}
          asOfUs={1795588145000000}
          ccy='CNY'
        />,
        'en'
      )
    )
    expect(en).toContain(
      'Latest trading day: 2026/11/25 (Wed) · Updated 3 minutes ago'
    )
  })

  it('show the symbol table with its total line', () => {
    const fig = boardFigures(FUND, SYMBOLS, CASH)
    const table = symbolTable({
      symbols: SYMBOLS,
      market: 'cna',
      ccy: 'CNY',
      deposits: fig.deposits,
      toDate: fig.toDate,
      all: false,
    })
    const s = text(
      render(
        <SymbolTable table={table} showClosed={false} onShowClosed={() => {}} />
      )
    )
    expect(s).toContain('基金持仓（各账户合计，按商品）')
    expect(s).toContain('共 1 个商品')
    expect(s).toContain('600519 2 35 100% 5,978,000.00 1672.86')
    expect(s).toContain('合计 5,978,000.00')
  })

  it('show the trend, or why it is not there', () => {
    const points = trendPoints(
      { days: [] },
      {
        day: 20261125,
        session: true,
        figures: boardFigures(FUND, SYMBOLS, CASH),
      }
    )
    const s = text(
      render(
        <TrendGrid points={points} range='60' onRange={() => {}} ccy='CNY' />
      )
    )
    expect(s).toContain('每日走势')
    expect(s).toContain('近 60 个交易日')
    expect(s).toContain('自 11/25 起记录')
    // The amounts drawn as percentages of that day's deposits.
    expect(s).toContain('% = 金额 ÷ 当日初始资金')
    // The large charts drawn; every small one left out.
    for (const label of ['当日盈亏', '至今盈亏']) {
      expect(s).toContain(label)
    }
    for (const label of ['至昨未实现', '至昨已实现']) {
      expect(s).not.toContain(label)
    }
    // 交易损益 under 当日盈亏, and the legend of the stacked 至今盈亏.
    expect(s.indexOf('交易损益')).toBeGreaterThan(s.indexOf('当日盈亏'))
    expect(s).toContain('至今盈亏 累计已实现 未实现 至今盈亏')
    // No chart of the hidden figures (the heading's note names 初始资金, not a chart).
    const charts = s.replace('% = 金额 ÷ 当日初始资金', '')
    for (const label of ['资金', '总市值', '持仓占比', '费税', '恢复因子']) {
      expect(charts).not.toContain(label)
    }
    const off = text(
      render(
        <TrendGrid
          points={[]}
          range='60'
          onRange={() => {}}
          ccy='CNY'
          notServed
        />,
        'en'
      )
    )
    expect(off).toContain('The server does not provide the daily trend yet')
  })
})
