import { QueryClient, QueryClientProvider } from '@tanstack/react-query'
import { renderToStaticMarkup } from 'react-dom/server'
import { describe, expect, it, vi } from 'vitest'
import { I18nProvider } from '@/i18n/provider'
import type { Lang, PnlRow } from '@/lib/types'
import { FundPnlCard } from '@/features/dashboard/fund-pnl-card'
import { PnlTable } from './pnl-table'

vi.mock('@tanstack/react-router', async (original) => ({
  ...(await original<typeof import('@tanstack/react-router')>()),
  Link: ({ children }: { children?: React.ReactNode }) => <a>{children}</a>,
}))

const FIGURES = {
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
    .replace(/<[^>]+>/g, '')
    .replace(/&amp;/g, '&')
    .trim()

/** The header texts and, per body row, the cells (text and markup) of the first table. */
function parse(markup: string) {
  const rows = [...markup.matchAll(/<tr[^>]*>(.*?)<\/tr>/g)].map((m) =>
    [...m[1].matchAll(/<t[hd][^>]*>(.*?)<\/t[hd]>/g)].map((c) => c[1])
  )
  const [head, ...body] = rows
  const headers = head.map(text)
  const col = (name: string) => {
    const i = headers.indexOf(name)
    expect(i, name).toBeGreaterThanOrEqual(0)
    return i
  }
  const cell = (row: number, name: string) => text(body[row][col(name)])
  const html = (row: number, name: string) => body[row][col(name)]
  return { headers, cell, html }
}

const GAIN = 'text-red-600'
const LOSS = 'text-green-600'

describe('the PnL tables', () => {
  it('show the max drawdown and recovery factor of each position after the cumulative realized PnL', () => {
    const base = {
      ...FIGURES,
      level: 'symbol',
      full_account: 'A0010000001',
      market: 'cna',
      ccy: 'CNY',
    } as const
    const rows: PnlRow[] = [
      // Held, during the day: the round started at 0, P&L to date -1,040.90.
      {
        ...base,
        node_key: 'S|A0010000001|600000',
        symbol: '600000',
        qty: 5000,
        cum_realized: '1464.1',
        unrealized: '-2505',
        dd_since_day: 20261113,
        dd_base: '0',
        dd_peak: '5459.1',
        mdd: '6500',
        mdd_capital: '1000000',
      },
      // Bought again a moment ago: a drawdown of 3.03 rounds to 0.00%.
      {
        ...base,
        node_key: 'S|A0010000001|600001',
        symbol: '600001',
        qty: 3000,
        cum_realized: '1429.1',
        unrealized: '-3.03',
        dd_since_day: 20261119,
        dd_base: '1429.1',
        dd_peak: '1429.1',
        mdd: '3.03',
        mdd_capital: '1000000',
      },
      // Flat: its round ended on the trading day.
      {
        ...base,
        node_key: 'S|A0010000001|600002',
        symbol: '600002',
        qty: 0,
        cum_realized: '1429.1',
        mdd_capital: '1000000',
        ended_mdd: '6000',
        ended_round_pnl: '1429.1',
      },
      // Held but not measured yet (or a position service without drawdowns).
      {
        ...base,
        node_key: 'S|A0010000001|600003',
        symbol: '600003',
        qty: 100,
        mdd_capital: '1000000',
      },
      // Without a cash record: no percentage, the recovery factor by amount.
      {
        ...base,
        node_key: 'S|A0010000001|600004',
        symbol: '600004',
        qty: 100,
        unrealized: '-3.03',
        dd_since_day: 20261119,
        dd_base: '0',
        dd_peak: '0',
        mdd: '3.03',
      },
      // A gain since the round started.
      {
        ...base,
        node_key: 'S|A0010000001|600005',
        symbol: '600005',
        qty: 200,
        unrealized: '5459.1',
        dd_since_day: 20261113,
        dd_base: '0',
        dd_peak: '5459.1',
        mdd: '6000',
        mdd_capital: '1000000',
      },
    ]
    const t = parse(render(<PnlTable rows={rows} level='symbol' drawdown />))
    const realized = t.headers.indexOf('累计已实现损益')
    expect(t.headers.slice(realized, realized + 3)).toEqual([
      '累计已实现损益',
      '最大回撤',
      '恢复因子',
    ])
    expect(t.headers).toHaveLength(realized + 3)
    const shown = rows.map((_, i) => [
      t.cell(i, '最大回撤'),
      t.cell(i, '恢复因子'),
    ])
    expect(shown).toEqual([
      ['0.65%', '-0.16'],
      ['0.00%', '0.00'],
      ['0.00%', '0.00'],
      ['—', '—'],
      ['—', '-1.00'],
      ['0.60%', '0.91'],
    ])
    // The max drawdown in the default colour, the recovery factor red for a gain, green for a loss.
    for (let i = 0; i < rows.length; i++) {
      expect(t.html(i, '最大回撤')).not.toMatch(/text-(red|green)-600/)
    }
    expect(t.html(0, '恢复因子')).toContain(LOSS)
    expect(t.html(4, '恢复因子')).toContain(LOSS)
    expect(t.html(5, '恢复因子')).toContain(GAIN)
    for (const i of [1, 2, 3]) {
      expect(t.html(i, '恢复因子')).not.toMatch(/text-(red|green)-600/)
    }
  })

  it("show an account's drawdown over its P&L since the start day", () => {
    const rows: PnlRow[] = [
      {
        ...FIGURES,
        level: 'account',
        node_key: 'A|A0010000001',
        fund: 'A001',
        full_account: 'A0010000001',
        market: 'cna',
        ccy: 'CNY',
        cum_realized: '1429.1',
        unrealized: '-303.03',
        dd_since_day: 20261113,
        dd_base: '0',
        dd_peak: '5459.1',
        mdd: '6000',
        mdd_capital: '1000000',
      },
      // A position service without drawdowns.
      {
        ...FIGURES,
        level: 'account',
        node_key: 'A|A0010000002',
        fund: 'A001',
        full_account: 'A0010000002',
        market: 'cna',
        ccy: 'CNY',
      },
    ]
    const t = parse(render(<PnlTable rows={rows} level='account' drawdown />))
    expect([t.cell(0, '最大回撤'), t.cell(0, '恢复因子')]).toEqual([
      '0.60%',
      '0.19',
    ])
    expect(t.html(0, '恢复因子')).toContain(GAIN)
    expect([t.cell(1, '最大回撤'), t.cell(1, '恢复因子')]).toEqual(['—', '—'])

    const en = parse(
      render(<PnlTable rows={rows} level='account' drawdown />, 'en')
    )
    const realized = en.headers.indexOf('Cum. realized')
    expect(en.headers.slice(realized + 1)).toEqual([
      'Max drawdown',
      'Recovery factor',
    ])
    expect(en.cell(0, 'Recovery factor')).toBe('0.19')
  })

  it("show a fund's drawdown before its bank transfer PnL", () => {
    const fund = {
      ...FIGURES,
      level: 'fund',
      fund: 'A001',
      node_key: 'F|A001',
      accounts: 2,
    } as const
    const rows: PnlRow[] = [
      {
        ...fund,
        market: 'cna',
        ccy: 'CNY',
        cum_realized: '6000',
        dd_since_day: 20261112,
        dd_base: '0',
        dd_peak: '6000',
        mdd: '1500',
        mdd_capital: '3000000',
        transfer_pnl: { day: '0', cum: '-656.24' },
      },
      // No drawdown since the start day.
      {
        ...fund,
        market: 'fx',
        ccy: 'USD',
        cum_realized: '112',
        dd_since_day: 20261112,
        dd_base: '100',
        dd_peak: '112',
        mdd: '0',
        mdd_capital: '50000',
      },
    ]
    const t = parse(render(<PnlTable rows={rows} level='fund' drawdown />))
    const realized = t.headers.indexOf('累计已实现损益')
    expect(t.headers.slice(realized + 1)).toEqual([
      '最大回撤',
      '恢复因子',
      '当日银行转移损益',
      '累计银行转移损益',
    ])
    expect([t.cell(0, '最大回撤'), t.cell(0, '恢复因子')]).toEqual([
      '0.05%',
      '4.00',
    ])
    expect([t.cell(1, '最大回撤'), t.cell(1, '恢复因子')]).toEqual([
      '0.00%',
      '0.00',
    ])
  })

  it('leave the columns out unless asked, as on the dashboard', () => {
    const row: PnlRow = {
      ...FIGURES,
      level: 'fund',
      fund: 'A001',
      node_key: 'F|A001',
      market: 'cna',
      ccy: 'CNY',
      dd_since_day: 20261112,
      dd_base: '0',
      dd_peak: '0',
      mdd: '0',
      mdd_capital: '1000000',
    }
    const plain = render(<PnlTable rows={[row]} level='fund' />)
    expect(plain).toContain('累计已实现损益')
    expect(plain).not.toContain('最大回撤')
    expect(plain).not.toContain('恢复因子')

    const dashboard = render(
      <FundPnlCard
        pnl={{
          data: { as_of_us: 0, trading_days: {}, rows: [row] },
          isLoading: false,
          error: null,
        }}
      />
    )
    expect(dashboard).toContain('累计已实现损益')
    expect(dashboard).not.toContain('最大回撤')
    expect(dashboard).not.toContain('恢复因子')
  })
})
