import { QueryClient, QueryClientProvider } from '@tanstack/react-query'
import { renderToStaticMarkup } from 'react-dom/server'
import { afterEach, beforeEach, describe, expect, it, vi } from 'vitest'
import { I18nProvider } from '@/i18n/provider'
import type {
  Lang,
  PnlAccountDaysAnswer,
  PnlAccountDetailAnswer,
  PnlRow,
} from '@/lib/types'
import { PnlAccountDetail } from '.'

/** What the account's days read gives the page in a test. */
const days = vi.hoisted(() => ({
  read: {
    data: undefined as unknown,
    error: null as unknown,
    isFetching: false,
  },
}))

vi.mock('@/hooks/use-account-days', () => ({
  useAccountDays: () => days.read,
}))

vi.mock('@tanstack/react-router', async (original) => ({
  ...(await original<typeof import('@tanstack/react-router')>()),
  Link: ({ children }: { children?: React.ReactNode }) => <a>{children}</a>,
}))

vi.mock('@/components/layout/page-shell', () => ({
  PageShell: ({
    title,
    desc,
    children,
  }: {
    title: React.ReactNode
    desc?: React.ReactNode
    children: React.ReactNode
  }) => (
    <main>
      <h2>{title}</h2>
      <p>{desc}</p>
      {children}
    </main>
  ),
}))

const ACCOUNT = 'A0010000004'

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

/**
 * Account B of the worked example (1,000 held at the open at 1,650.00, 300 sold today at
 * 1,715.00, mark 1,708.00) as `pnl.account_detail` answers it, with a closed track.
 */
const DETAIL: PnlAccountDetailAnswer = {
  as_of_us: 1795588145000000,
  trading_days: { cna: 20261125 },
  account: [
    {
      level: 'account',
      node_key: `A|${ACCOUNT}`,
      fund: 'A001',
      full_account: ACCOUNT,
      market: 'cna',
      ccy: 'CNY',
      trading_day: 20261125,
      ...FIG0,
      carry: '8000',
      trading: '2100',
      day_pnl: '10100',
      day_net: '10100',
      realized: '19500',
      unrealized: '40600',
      market_value: '1195600',
      cum_realized: '19500',
      cash: { transfers: '2000000', flows: '-1135500', cash: '864500' },
      intraday_sum: { realized: '0', unrealized: '2100', partial: false },
      session: true,
    } as PnlRow,
  ],
  symbols: [
    {
      level: 'symbol',
      node_key: `S|${ACCOUNT}|600519|0`,
      fund: 'A001',
      full_account: ACCOUNT,
      market: 'cna',
      ccy: 'CNY',
      trading_day: 20261125,
      symbol: '600519',
      trade_class: 0,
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
      ...FIG0,
      carry: '8000',
      trading: '2100',
      day_pnl: '10100',
      day_net: '10100',
      realized: '19500',
      unrealized: '40600',
      market_value: '1195600',
      cum_realized: '19500',
    } as PnlRow,
    {
      level: 'symbol',
      node_key: `S|${ACCOUNT}|000001|0`,
      fund: 'A001',
      full_account: ACCOUNT,
      market: 'cna',
      ccy: 'CNY',
      trading_day: 20261125,
      symbol: '000001',
      trade_class: 0,
      q_open: 0,
      qty: 0,
      ...FIG0,
    } as PnlRow,
  ],
  lots: [],
  cash: [],
}

/** The account's days: the Monday before, with its summary. */
const DAYS: PnlAccountDaysAnswer = {
  fund: 'A001',
  full_account: ACCOUNT,
  market: 'cna',
  ccy: 'CNY',
  as_of_us: 1795588145000000,
  from_day: 20261024,
  to_day: 20261124,
  days: [
    {
      trading_day: 20261124,
      session: true,
      session_source: 'position',
      revision: 0,
      version: 1,
      accounts: null,
      figures: { ...FIG0, unrealized: '50000', market_value: '1700000' },
      intraday: { realized: '0', unrealized: '0', partial: false },
      cash: { transfers: '2000000', flows: '-1650000', cash: '350000' },
      drawdown: null,
      derived: [],
    },
  ],
}

function render(lang: Lang = 'zh-CN') {
  const client = new QueryClient()
  // The page's own read, as kunlun-system answered it (the page is not signed in, so it only
  // reads the cache).
  client.setQueryData(['pnl.account_detail', { full_account: ACCOUNT }], DETAIL)
  return renderToStaticMarkup(
    <QueryClientProvider client={client}>
      <I18nProvider initial={lang}>
        <PnlAccountDetail account={ACCOUNT} />
      </I18nProvider>
    </QueryClientProvider>
  )
}

const text = (html: string) =>
  html
    .replace(/<[^>]+>/g, ' ')
    .replace(/&amp;/g, '&')
    .replace(/\s+/g, ' ')
    .trim()

describe('account PnL page', () => {
  beforeEach(() => {
    // Three minutes after the figures were taken.
    vi.useFakeTimers()
    vi.setSystemTime(Math.floor(1795588145000000 / 1000) + 3 * 60_000)
    days.read = { data: DAYS, error: null, isFetching: false }
  })

  afterEach(() => {
    vi.useRealTimers()
  })

  it('shows the account board above the page as it was', () => {
    const s = text(render())
    expect(s).toContain('账户盈亏 · A0010000004')
    expect(s).toContain('按市场与币种分列；不同币种的金额从不相加，也不换算。')
    // Today's summary: the trading App's sixteen cells of the account.
    expect(s).toContain('A 股')
    expect(s).toContain('最新交易日：2026/11/25 (三)．上次更新：3 分钟前')
    expect(s).toContain('资金 864,500.00')
    expect(s).toContain('总市值 1,195,600.00')
    expect(s).toContain('至昨未实现 50,000.00')
    expect(s).toContain('当日未实现 2,100.00')
    expect(s).toContain('当日已实现 0.00')
    expect(s).toContain('至今盈亏 60,100.00')
    expect(s).toContain('% 3.01%')
    expect(s).not.toContain('银行转移损益')
    expect(s).toContain('当日盈亏走势')
    // The trend of the account's days.
    expect(s).toContain('每日走势')
    expect(s).toContain('至昨已实现')
    expect(s).toContain('交易损益')
    expect(s).toContain('累计已实现')
    // The account's positions: one track per line, the closed one left out.
    expect(s).toContain('账户持仓（按商品）')
    expect(s).toContain('共 1 个商品')
    expect(s).toContain('显示已平仓')
    expect(s).not.toContain('账户数')
    expect(s).toContain('600519 7 100% 1,195,600.00 1650.00')
    // What the page showed before stays below the board.
    const board = s.indexOf('最新交易日')
    for (const below of [
      '未实现损益',
      '持仓市值',
      '已实现损益（FIFO，含费税）',
    ]) {
      expect(s.indexOf(below)).toBeGreaterThan(board)
    }
  })

  it('keeps the rest when kunlun-system does not know the days of an account', () => {
    days.read = {
      data: undefined,
      error: {
        kind: 'server',
        message: 'unsupported_message',
        retriable: false,
        code: 4004,
        error: {
          code: 4004,
          slug: 'unsupported_message',
          retriable: false,
          reason: null,
          message: 'unsupported_message',
        },
      },
      isFetching: false,
    }
    const s = text(render())
    expect(s).toContain('服务器尚未提供每日走势')
    expect(s).toContain('至今盈亏 60,100.00')
    expect(s).toContain('账户持仓（按商品）')
    const en = text(render('en'))
    expect(en).toContain('The server does not provide the daily trend yet')
    expect(en).toContain(
      'Latest trading day: 2026/11/25 (Wed) · Updated 3 minutes ago'
    )
  })
})
