import { useMemo, useState } from 'react'
import { Loader2, RefreshCw } from 'lucide-react'
import { useT } from '@/i18n/provider'
import {
  advise,
  clockText,
  durationText,
  fallbackNames,
  filterSymbols,
  isNotServed,
  msText,
  newestBar,
  pctText,
  QUOTE_FETCH_MARKET,
  QUOTE_FETCH_OP,
  quoteText,
  refreshInterval,
  shortClockText,
  SYMBOL_STATES,
  symbolSuccessRate,
  tierText,
  TIERS,
  type SymbolSort,
  type SymbolState,
} from '@/lib/quote-fetch'
import { formatUs } from '@/lib/time'
import type { QuoteFetchStatus, QuoteFetchSymbol } from '@/lib/types'
import { cn } from '@/lib/utils'
import { useInstruments } from '@/hooks/use-instruments'
import { useManagerQuery } from '@/hooks/use-manager'
import { Button } from '@/components/ui/button'
import { Input } from '@/components/ui/input'
import { Label } from '@/components/ui/label'
import { Switch } from '@/components/ui/switch'
import { ErrorAlert } from '@/components/error-alert'
import { OptionSelect } from '@/components/fields'
import { PageShell } from '@/components/layout/page-shell'
import { SimpleTable, type Column } from '@/components/simple-table'
import {
  OutcomeBadge,
  Overview,
  ReasonBadges,
  RecentSquares,
  RoundsTable,
  SourcesTable,
  StateBadge,
  WhatIf,
} from './parts'
import { RoundChart } from './round-chart'

/** Rows the schedule table shows at first and adds with every "Load more". */
const PAGE_ROWS = 100

const SORTS: SymbolSort[] = ['tier', 'next', 'symbol']

/**
 * The quote subscriptions page (行情订阅), for admins: how kunlun-quote fetches the A-share bars,
 * read every 15 s and on 重新读取 (`quote.fetch_status`). From top to bottom: the overview with
 * the advice, the cycle what-if, the time use per round, the schedule of every symbol, the rounds
 * and the source health. While kunlun-quote does not answer (E6103) the page keeps the last status
 * and says from when; when the server does not provide the status (E4004) it says so and stops
 * reading until 重新读取. Nothing here changes the fetching.
 */
export function QuoteSubscriptions() {
  const { t, lang } = useT()
  const q = useManagerQuery<QuoteFetchStatus>(
    QUOTE_FETCH_OP,
    { market: QUOTE_FETCH_MARKET },
    { refetchInterval: (query) => refreshInterval(query.state.error) }
  )
  const s = q.data
  // A read is retried before it fails; the page reports the first failed attempt already.
  const failure = q.error ?? q.failureReason
  const notServed = isNotServed(failure)

  return (
    <PageShell
      title={t('quote.title')}
      desc={t('quote.desc')}
      actions={
        <>
          <span className='self-center text-xs text-muted-foreground'>
            {t('quote.autoRefresh')}
          </span>
          <Button variant='outline' onClick={() => void q.refetch()}>
            <RefreshCw className={cn(q.isFetching && 'animate-spin')} />
            {t('quote.reload')}
          </Button>
        </>
      }
    >
      {failure ? (
        <div className='mb-4 space-y-2'>
          {notServed ? (
            <p className='text-sm font-medium text-amber-700 dark:text-amber-300'>
              {t('quote.not_served')}
            </p>
          ) : s ? (
            <p className='text-sm font-medium text-amber-700 dark:text-amber-300'>
              {t('quote.unavailable', { time: formatUs(s.as_of_us, lang) })}
            </p>
          ) : null}
          <ErrorAlert error={failure} />
        </div>
      ) : null}
      {s && !notServed ? (
        <QuoteView status={s} />
      ) : q.isLoading ? (
        <Loader2 className='mx-auto animate-spin text-muted-foreground' />
      ) : null}
    </PageShell>
  )
}

/** The six blocks of the page, top to bottom. */
function QuoteView({ status: s }: { status: QuoteFetchStatus }) {
  const advice = useMemo(() => advise(s), [s])
  return (
    <div className='space-y-6'>
      <Overview status={s} advice={advice} />
      <WhatIf status={s} />
      <RoundChart status={s} />
      <ScheduleTable status={s} />
      <RoundsTable status={s} />
      <SourcesTable status={s} />
    </div>
  )
}

/**
 * Every symbol active since kunlun-quote started, searchable by code or name, filtered by tier,
 * state and anomalies, sorted by tier, next fetch or code, shown page by page.
 */
function ScheduleTable({ status: s }: { status: QuoteFetchStatus }) {
  const { t, lang } = useT()
  const { label, find } = useInstruments()
  const [search, setSearch] = useState('')
  const [tier, setTier] = useState('')
  const [state, setState] = useState('')
  const [anomalies, setAnomalies] = useState(false)
  const [sort, setSort] = useState<SymbolSort>('tier')
  const [shown, setShown] = useState(PAGE_ROWS)
  const asOf = s.as_of_us
  const fallbacks = useMemo(() => fallbackNames(s), [s])
  const matched = useMemo(
    () =>
      filterSymbols(
        s.symbols,
        {
          search,
          tier: tier ? Number(tier) : null,
          state: (state || null) as SymbolState | null,
          anomalies,
        },
        sort,
        (symbol) => find(symbol)?.name
      ),
    [s.symbols, search, tier, state, anomalies, sort, find]
  )
  const reset =
    <T,>(set: (v: T) => void) =>
    (v: T) => {
      set(v)
      setShown(PAGE_ROWS)
    }

  const columns: Column<QuoteFetchSymbol>[] = [
    {
      id: 'instrument',
      header: t('quote.col.instrument'),
      cell: (r) => <span className='font-medium'>{label(r.symbol)}</span>,
    },
    {
      id: 'reasons',
      header: t('quote.col.reasons'),
      cell: (r) => <ReasonBadges symbol={r} asOfUs={asOf} />,
    },
    {
      id: 'state',
      header: t('quote.col.state'),
      cell: (r) => <StateBadge symbol={r} />,
    },
    {
      id: 'last',
      header: t('quote.col.lastFetch'),
      cell: (r) => clockText(r.last_fetch_us, asOf),
      className: 'font-mono',
    },
    {
      id: 'source',
      header: t('quote.col.source'),
      cell: (r) => quoteText(lang, 'sourceName', r.last_source),
    },
    {
      id: 'outcome',
      header: t('quote.col.outcome'),
      cell: (r) => <OutcomeBadge symbol={r} fallbacks={fallbacks} />,
    },
    {
      id: 'ms',
      header: t('quote.col.ms'),
      cell: (r) => msText(r.recent[r.recent.length - 1]?.ms),
      className: 'text-end font-mono',
    },
    {
      id: 'next',
      header: t('quote.col.nextFetch'),
      cell: (r) => {
        if (r.next_fetch_us === null) return '—'
        const time = clockText(r.next_fetch_us, asOf)
        return r.next_fetch_estimated ? t('quote.approx', { time }) : time
      },
      className: 'font-mono',
    },
    {
      id: 'bar',
      header: t('quote.col.newestBar'),
      cell: (r) => {
        const bar = newestBar(r, asOf)
        if (!bar) return '—'
        return (
          <span>
            <span className='font-mono'>{shortClockText(bar.endUs, asOf)}</span>{' '}
            <span className='text-muted-foreground'>
              (
              {bar.forming
                ? t('quote.forming')
                : durationText(lang, bar.delayS)}
              )
            </span>
          </span>
        )
      },
    },
    {
      id: 'success',
      header: t('quote.col.successRate'),
      cell: (r) => {
        const rate = symbolSuccessRate(r)
        return rate === null
          ? '—'
          : t('quote.successValue', {
              rate: pctText(rate),
              n: r.today.fetches,
            })
      },
      className: 'text-end',
    },
    {
      id: 'avg',
      header: t('quote.col.avgMs'),
      cell: (r) => msText(r.today.avg_ms),
      className: 'text-end font-mono',
    },
    {
      id: 'recent',
      header: t('quote.col.recent'),
      cell: (r) => (
        <RecentSquares recent={r.recent} fallbacks={fallbacks} asOfUs={asOf} />
      ),
    },
  ]

  return (
    <section className='space-y-3'>
      <div>
        <h3 className='font-medium'>{t('quote.schedule.title')}</h3>
        <p className='text-xs text-muted-foreground'>
          {t('quote.schedule.hint')}
        </p>
      </div>
      <div className='flex flex-wrap items-center gap-2'>
        <Input
          value={search}
          onChange={(e) => reset(setSearch)(e.target.value)}
          placeholder={t('quote.schedule.searchHint')}
          className='h-9 w-56'
        />
        <OptionSelect
          value={tier}
          onChange={reset(setTier)}
          allLabel={`${t('quote.schedule.reason')}: ${t('common.all')}`}
          options={TIERS.map((x) => ({
            value: String(x),
            label: `${t('quote.schedule.reason')}: ${tierText(lang, x)}`,
          }))}
        />
        <OptionSelect
          value={state}
          onChange={reset(setState)}
          allLabel={`${t('quote.col.state')}: ${t('common.all')}`}
          options={SYMBOL_STATES.map((x) => ({
            value: x,
            label: `${t('quote.col.state')}: ${t(`quote.state.${x}`)}`,
          }))}
        />
        <OptionSelect
          value={sort}
          onChange={(v) => setSort(v as SymbolSort)}
          options={SORTS.map((x) => ({
            value: x,
            label: t(`quote.schedule.sort.${x}`),
          }))}
        />
        <Label className='flex items-center gap-2 font-normal'>
          <Switch checked={anomalies} onCheckedChange={reset(setAnomalies)} />
          {t('quote.schedule.anomalies')}
        </Label>
        <span className='ms-auto text-xs text-muted-foreground'>
          {t('quote.schedule.count', {
            shown: Math.min(shown, matched.length),
            matched: matched.length,
            total: s.symbols.length,
          })}
        </span>
      </div>
      <SimpleTable
        columns={columns}
        rows={matched.slice(0, shown)}
        rowKey={(r) => r.symbol}
        empty={t('quote.schedule.empty')}
        hasMore={matched.length > shown}
        onLoadMore={() => setShown((n) => n + PAGE_ROWS)}
        className='[&_td]:py-1.5'
      />
    </section>
  )
}
