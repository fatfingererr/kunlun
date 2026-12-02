import { useState } from 'react'
import { ChevronDown, ChevronRight, Loader2 } from 'lucide-react'
import { useT } from '@/i18n/provider'
import type { BoardToday, SummaryKey } from '@/lib/fund-board'
import type { PnlRow } from '@/lib/types'
import { BOARD_MARKETS } from '@/hooks/use-board-prefs'
import { usePnlSeries } from '@/hooks/use-pnl-series'
import { Card, CardContent } from '@/components/ui/card'
import {
  Collapsible,
  CollapsibleContent,
  CollapsibleTrigger,
} from '@/components/ui/collapsible'
import { Tabs, TabsContent, TabsList, TabsTrigger } from '@/components/ui/tabs'
import { ErrorAlert } from '@/components/error-alert'
import { IntradayChart } from './sole-fund-pnl'
import { TodaySummary } from './today-summary'

/**
 * The frame of a PnL board (a fund's on the dashboard, an account's on its PnL page): `header`,
 * then per market tab (A-shares) three cards, today's `summary`, the daily `trend` and the
 * symbol `table`.
 */
export function BoardLayout({
  header,
  market,
  onMarket,
  summary,
  trend,
  table,
}: {
  header?: React.ReactNode
  market: string
  onMarket: (v: string) => void
  summary: React.ReactNode
  trend: React.ReactNode
  table: React.ReactNode
}) {
  const { t } = useT()
  return (
    <div className='space-y-4'>
      {header}
      <Tabs value={market} onValueChange={onMarket}>
        <TabsList>
          {BOARD_MARKETS.map((m) => (
            <TabsTrigger key={m} value={m}>
              {t(`market.${m}`)}
            </TabsTrigger>
          ))}
        </TabsList>
        {BOARD_MARKETS.map((m) => (
          <TabsContent key={m} value={m} className='space-y-4'>
            <Card className='py-4'>
              <CardContent className='space-y-4 px-4'>{summary}</CardContent>
            </Card>
            <Card className='py-4'>
              <CardContent className='px-4'>{trend}</CardContent>
            </Card>
            <Card className='py-4'>
              <CardContent className='px-4'>{table}</CardContent>
            </Card>
          </TabsContent>
        ))}
      </Tabs>
    </div>
  )
}

/**
 * The card of today: the read's error, a spinner while it loads, `emptyText` without PnL yet,
 * else the summary (the cells of `keys`), and under it the node's day net PnL sampled on this
 * computer (`当日盈亏走势`, kept under `seriesKey`: the fund code or the account).
 */
export function TodayBlock({
  today,
  asOfUs,
  ccy,
  keys,
  error,
  loading,
  seriesKey,
  emptyText,
}: {
  today: BoardToday | null
  asOfUs: number | undefined
  ccy: string
  keys?: readonly SummaryKey[]
  error?: unknown
  loading?: boolean
  seriesKey: string
  emptyText: string
}) {
  return (
    <>
      {error ? <ErrorAlert error={error} /> : null}
      {loading ? (
        <Loader2 className='size-5 animate-spin text-muted-foreground' />
      ) : null}
      {today?.empty && !loading ? (
        <p className='text-sm text-muted-foreground'>{emptyText}</p>
      ) : null}
      {today && !today.empty ? (
        <TodaySummary
          figures={today.figures}
          tradingDay={today.tradingDay}
          asOfUs={asOfUs}
          ccy={ccy}
          keys={keys}
        />
      ) : null}
      <IntradaySection
        seriesKey={seriesKey}
        rows={today?.rows}
        asOfUs={asOfUs}
      />
    </>
  )
}

/**
 * The day net PnL of a fund or an account sampled on this computer (`当日盈亏走势`), collapsible,
 * collapsed at first; every answer of today is sampled whether it is open or not.
 */
export function IntradaySection({
  seriesKey,
  rows,
  asOfUs,
}: {
  seriesKey: string
  rows: PnlRow[] | undefined
  asOfUs: number | undefined
}) {
  const { t } = useT()
  const series = usePnlSeries(seriesKey, rows, asOfUs)
  const [open, setOpen] = useState(false)
  return (
    <Collapsible open={open} onOpenChange={setOpen}>
      <CollapsibleTrigger className='inline-flex items-center gap-1 text-sm font-medium'>
        {open ? (
          <ChevronDown className='size-4' />
        ) : (
          <ChevronRight className='size-4' />
        )}
        {t('dashboard.intraday')}
      </CollapsibleTrigger>
      <CollapsibleContent className='space-y-2 pt-2'>
        <p className='text-xs text-muted-foreground'>
          {t('dashboard.intradayNote')}
        </p>
        <IntradayChart rows={rows ?? []} series={series} />
      </CollapsibleContent>
    </Collapsible>
  )
}
