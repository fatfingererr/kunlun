import { useState } from 'react'
import { Link, useNavigate } from '@tanstack/react-router'
import { ChevronRight } from 'lucide-react'
import { useT } from '@/i18n/provider'
import {
  formatPct,
  poolFigures,
  riskListLines,
  type RiskListLine,
} from '@/lib/risk'
import { formatUs } from '@/lib/time'
import type { Market, RiskSummary } from '@/lib/types'
import { useCcyName } from '@/hooks/use-ccy-name'
import { useFundColumn } from '@/hooks/use-fund-column'
import { useManagerList } from '@/hooks/use-manager'
import { Button } from '@/components/ui/button'
import { Input } from '@/components/ui/input'
import { FundSelect, OptionSelect } from '@/components/fields'
import { PageShell } from '@/components/layout/page-shell'
import { SimpleTable, type Column } from '@/components/simple-table'
import { Figure, MarketModeBadge, PendingSyncBadge, SourceBadge } from './parts'

const CURRENCIES = ['CNY', 'USD', 'HKD', 'EUR', 'JPY']
const MARKETS: Market[] = ['cna', 'fx']

/**
 * The risk settings of the accounts: one line per account and currency with the baseline cash,
 * the day limit, its estimated use and what remains, the inventory levels per market and the
 * last change. `fund` fixes the fund.
 */
export function RiskList({
  fund,
  initialFund,
  initialSearch,
}: {
  fund?: string
  initialFund?: string
  initialSearch?: string
}) {
  const { t, lang } = useT()
  const ccyName = useCcyName()
  const navigate = useNavigate()
  const [fundFilter, setFundFilter] = useState(initialFund ?? '')
  const [ccy, setCcy] = useState('')
  const [market, setMarket] = useState('')
  const [search, setSearch] = useState(initialSearch ?? '')
  const list = useManagerList<RiskSummary>('risk.list', {
    fund: fund ?? fundFilter,
    ccy,
    market,
    search: search.trim(),
  })
  const lines = riskListLines(list.rows, ccy || undefined)
  const fundColumn = useFundColumn<RiskListLine>((l) => l.summary.fund_code)
  const day = list.rows.find((r) => r.day)?.day

  const levels = (s: RiskSummary) =>
    s.markets.length === 0 ? (
      '—'
    ) : (
      <div className='flex flex-wrap gap-x-3 gap-y-1'>
        {s.markets.map((m) => (
          <span key={m.market} className='inline-flex items-center gap-1'>
            <span className='text-muted-foreground'>
              {t(`market.${m.market}`)}
            </span>
            <span className='font-mono'>
              {m.adjusted > 0
                ? t('risk.levelsCount', { n: m.levels, m: m.adjusted })
                : m.levels}
            </span>
            <MarketModeBadge
              off={m.market_off}
              className='px-1 py-0 text-[10px]'
            />
          </span>
        ))}
      </div>
    )

  const columns: Column<RiskListLine>[] = [
    {
      id: 'account',
      header: t('common.account'),
      cell: (l) => (
        <Link
          to='/risk/$account'
          params={{ account: l.summary.full_account }}
          className='font-mono font-medium underline-offset-4 hover:underline'
          onClick={(e) => e.stopPropagation()}
        >
          {l.summary.full_account}
        </Link>
      ),
    },
    {
      id: 'name',
      header: t('common.name'),
      cell: (l) => l.summary.name || '—',
    },
    ...fundColumn,
    {
      id: 'ccy',
      header: t('common.currency'),
      cell: (l) => (l.pool ? ccyName(l.pool.ccy) : '—'),
    },
    {
      id: 'base',
      header: t('risk.baseCash'),
      className: 'text-end',
      cell: (l) => {
        if (!l.pool) return '—'
        const f = poolFigures(l.pool)
        return f.base === null ? (
          <PendingSyncBadge />
        ) : (
          <Figure value={f.base} ccy={l.pool.ccy} />
        )
      },
    },
    {
      id: 'limit',
      header: t('risk.limit'),
      className: 'text-end',
      cell: (l) => {
        if (!l.pool) return '—'
        const f = poolFigures(l.pool)
        return (
          <div className='flex items-center justify-end gap-2'>
            {f.limit !== null ? (
              <Figure value={f.limit} ccy={l.pool.ccy} />
            ) : null}
            <span className='font-mono text-xs text-muted-foreground'>
              ({f.pctBp === null ? '—' : `${formatPct(f.pctBp)}%`})
            </span>
            <SourceBadge source={l.pool.source} />
          </div>
        )
      },
    },
    {
      id: 'used',
      header: t('risk.usedRemaining'),
      className: 'text-end',
      cell: (l) => {
        if (!l.pool) return '—'
        const f = poolFigures(l.pool)
        return (
          <span>
            <Figure value={f.used} ccy={l.pool.ccy} />
            <span className='mx-1 text-muted-foreground'>/</span>
            <Figure value={f.remaining} ccy={l.pool.ccy} warnNegative />
          </span>
        )
      },
    },
    {
      id: 'levels',
      header: t('risk.levels'),
      cell: (l) => (l.first ? levels(l.summary) : null),
    },
    {
      id: 'last',
      header: t('risk.lastChange'),
      cell: (l) => {
        if (!l.first) return null
        const s = l.summary
        if (!s.last_change_us) return '—'
        const who = s.last_change_by
          ? s.last_change_by.display_name || s.last_change_by.username
          : t('risk.system')
        return (
          <span className='text-xs'>
            {formatUs(s.last_change_us, lang)}
            <span className='ms-1 text-muted-foreground'>{who}</span>
          </span>
        )
      },
    },
    {
      id: 'open',
      header: '',
      cell: (l) =>
        l.first ? (
          <Button asChild variant='ghost' size='icon' className='size-8'>
            <Link
              to='/risk/$account'
              params={{ account: l.summary.full_account }}
              title={t('risk.settings')}
              onClick={(e) => e.stopPropagation()}
            >
              <ChevronRight className='size-4' />
            </Link>
          </Button>
        ) : null,
    },
  ]

  return (
    <>
      <div className='mb-3 flex flex-wrap items-center gap-2'>
        {!fund ? (
          <FundSelect value={fundFilter} onChange={setFundFilter} allowAll />
        ) : null}
        <OptionSelect
          value={ccy}
          onChange={setCcy}
          allLabel={`${t('common.currency')}: ${t('common.all')}`}
          options={CURRENCIES.map((c) => ({ value: c, label: ccyName(c) }))}
        />
        <OptionSelect
          value={market}
          onChange={setMarket}
          allLabel={`${t('common.market')}: ${t('common.all')}`}
          options={MARKETS.map((m) => ({ value: m, label: t(`market.${m}`) }))}
        />
        <Input
          value={search}
          onChange={(e) => setSearch(e.target.value)}
          placeholder={t('accounts.searchHint')}
          className='h-9 w-56'
        />
        {day ? (
          <span className='ms-auto text-sm text-muted-foreground'>
            {t('risk.day', { day })}
          </span>
        ) : null}
      </div>
      <SimpleTable
        columns={columns}
        rows={lines}
        rowKey={(l) => `${l.summary.full_account}|${l.pool?.ccy ?? ''}`}
        loading={list.isLoading}
        error={list.error}
        onRowClick={(l) =>
          void navigate({
            to: '/risk/$account',
            params: { account: l.summary.full_account },
          })
        }
        hasMore={list.hasNextPage}
        loadingMore={list.isFetchingNextPage}
        onLoadMore={() => void list.fetchNextPage()}
      />
    </>
  )
}

export function Risk({
  initialFund,
  initialSearch,
}: {
  initialFund?: string
  initialSearch?: string
}) {
  const { t } = useT()
  return (
    <PageShell title={t('risk.title')} desc={t('risk.desc')}>
      <RiskList initialFund={initialFund} initialSearch={initialSearch} />
    </PageShell>
  )
}
