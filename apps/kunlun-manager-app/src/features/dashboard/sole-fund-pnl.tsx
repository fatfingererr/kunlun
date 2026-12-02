import { useMemo, useState } from 'react'
import {
  CartesianGrid,
  Line,
  LineChart,
  ResponsiveContainer,
  Tooltip,
  XAxis,
  YAxis,
} from 'recharts'
import { useT } from '@/i18n/provider'
import { transferPnlOf } from '@/lib/cost-basis'
import { formatAmount } from '@/lib/money'
import { seriesKey, type FundSeries } from '@/lib/pnl-series'
import { formatMs } from '@/lib/time'
import type { PnlRow } from '@/lib/types'
import { useCcyName } from '@/hooks/use-ccy-name'
import { usePnlSeries } from '@/hooks/use-pnl-series'
import {
  Card,
  CardContent,
  CardDescription,
  CardHeader,
  CardTitle,
} from '@/components/ui/card'
import { ErrorAlert } from '@/components/error-alert'
import { KeyValues, OptionSelect } from '@/components/fields'
import { Amount } from '@/components/money'
import { AsOf, HeaderTip } from '@/features/pnl/pnl-table'
import type { PnlQuery } from './types'

/** Figures under the day net PnL of each tile. */
const DETAIL = [
  'day_pnl',
  'realized',
  'unrealized',
  'market_value',
  'cum_realized',
] as const

/**
 * PnL of a manager's fund as tiles: one tile per market and currency (never added together) and
 * the intraday curve of the day net PnL, sampled on this computer. The dashboard shows it when the
 * system service does not provide the fund's daily PnL (`pnl.fund_board`).
 */
export function SoleFundPnl({
  fund,
  label,
  pnl,
  actions,
}: {
  /** The fund code (rows and the stored curve are keyed by it). */
  fund: string
  /** How the fund is named in the heading. */
  label: string
  pnl: PnlQuery
  /** Controls next to the heading (renaming the fund). */
  actions?: React.ReactNode
}) {
  const { t } = useT()
  const rows = useMemo(
    () => (pnl.data?.rows ?? []).filter((r) => (r.fund ?? r.node_key) === fund),
    [pnl.data, fund]
  )

  return (
    <div className='space-y-4'>
      <div className='flex flex-wrap items-start justify-between gap-2'>
        <div>
          <h3 className='text-lg font-semibold'>
            {t('dashboard.soleFundPnl', { fund: label })}
          </h3>
          <p className='text-sm text-muted-foreground'>
            {t('pnl.noCurrencySum')}
          </p>
        </div>
        {actions}
      </div>
      {pnl.error ? <ErrorAlert error={pnl.error} /> : null}
      {!pnl.isLoading && !pnl.error && rows.length === 0 ? (
        <p className='text-sm text-muted-foreground'>{t('dashboard.noPnl')}</p>
      ) : null}
      <div className='grid gap-4 md:grid-cols-2 xl:grid-cols-3'>
        {rows.map((r) => (
          <PnlTile key={seriesKey(r.market, r.ccy)} row={r} />
        ))}
      </div>
      <IntradayCard fund={fund} rows={rows} asOfUs={pnl.data?.as_of_us} />
      <AsOf asOfUs={pnl.data?.as_of_us} />
    </div>
  )
}

function useMarketLabel() {
  const { t } = useT()
  return (market: string) =>
    market === 'cna' || market === 'fx' ? t(`market.${market}`) : market
}

/**
 * The figures of one market and currency; the A-share CNY tile also has the fund's bank transfer
 * PnL of the day and in total, as separate lines (part of the fund's PnL, of no account's).
 */
function PnlTile({ row }: { row: PnlRow }) {
  const { t } = useT()
  const marketLabel = useMarketLabel()
  const ccyName = useCcyName()
  const transfer = transferPnlOf(row)
  const transferItems: [React.ReactNode, React.ReactNode][] = transfer
    ? (['day', 'cum'] as const).map(
        (part): [React.ReactNode, React.ReactNode] => [
          <HeaderTip key={part} tip={t('pnl.transferPnlTip')}>
            {part === 'day' ? t('pnl.transferPnlDay') : t('pnl.transferPnlCum')}
          </HeaderTip>,
          <Amount key={part} value={transfer[part]} ccy={row.ccy} />,
        ]
      )
    : []
  return (
    <Card>
      <CardHeader className='pb-2'>
        <CardDescription>
          {marketLabel(row.market)} · {ccyName(row.ccy)}
          {row.accounts != null
            ? ` · ${t('pnl.accounts')} ${row.accounts}`
            : ''}
        </CardDescription>
        <CardTitle className='text-2xl'>
          <Amount value={row.day_net} ccy={row.ccy} />
          <span className='ms-2 text-sm font-normal text-muted-foreground'>
            {t('pnl.day_net')}
          </span>
        </CardTitle>
      </CardHeader>
      <CardContent>
        <KeyValues
          valueClassName='text-end'
          items={[
            ...DETAIL.map((f): [React.ReactNode, React.ReactNode] => [
              t(`pnl.${f}`),
              <Amount
                key={f}
                value={row[f]}
                ccy={row.ccy}
                signed={f !== 'market_value'}
              />,
            ]),
            ...transferItems,
          ]}
        />
      </CardContent>
    </Card>
  )
}

/** The day net PnL over today in a card, one line per market and currency. */
function IntradayCard({
  fund,
  rows,
  asOfUs,
}: {
  fund: string
  rows: PnlRow[]
  asOfUs?: number
}) {
  const { t } = useT()
  const series = usePnlSeries(fund, rows, asOfUs)
  return (
    <Card>
      <CardHeader>
        <CardTitle>{t('dashboard.intraday')}</CardTitle>
        <CardDescription>{t('dashboard.intradayNote')}</CardDescription>
      </CardHeader>
      <CardContent>
        <IntradayChart rows={rows} series={series} />
      </CardContent>
    </Card>
  )
}

/**
 * The day net PnL over today of the sampled `series` (`usePnlSeries`), one line per market and
 * currency of `rows`, picked one at a time.
 */
export function IntradayChart({
  rows,
  series,
}: {
  rows: PnlRow[]
  series: FundSeries
}) {
  const { t, lang } = useT()
  const marketLabel = useMarketLabel()
  const ccyName = useCcyName()
  const keys = useMemo(
    () => rows.map((r) => ({ key: seriesKey(r.market, r.ccy), row: r })),
    [rows]
  )
  const [choice, setChoice] = useState('')
  const picked = keys.find((k) => k.key === choice) ?? keys[0]
  const points = picked ? (series[picked.key]?.points ?? []) : []
  const ccy = picked?.row.ccy ?? ''
  const time = (ms: number) => formatMs(ms, lang).slice(11, 16)

  return (
    <div className='space-y-2'>
      {keys.length > 1 ? (
        <div className='flex justify-end'>
          <OptionSelect
            value={picked?.key ?? ''}
            onChange={setChoice}
            options={keys.map((k) => ({
              value: k.key,
              label: `${marketLabel(k.row.market)} · ${ccyName(k.row.ccy)}`,
            }))}
            className='w-52 min-w-0'
          />
        </div>
      ) : null}
      {points.length === 0 ? (
        <p className='text-sm text-muted-foreground'>
          {t('dashboard.intradayEmpty')}
        </p>
      ) : (
        <div className='h-64'>
          <ResponsiveContainer width='100%' height='100%'>
            <LineChart data={points}>
              <CartesianGrid strokeDasharray='3 3' vertical={false} />
              <XAxis
                dataKey='t'
                type='number'
                scale='time'
                domain={['dataMin', 'dataMax']}
                tickFormatter={time}
                fontSize={12}
                tickLine={false}
                axisLine={false}
              />
              <YAxis
                fontSize={12}
                tickLine={false}
                axisLine={false}
                width={80}
              />
              <Tooltip
                labelFormatter={(ms) => formatMs(Number(ms), lang)}
                formatter={(v) => [
                  `${formatAmount(String(v), ccy)} ${ccy}`,
                  t('pnl.day_net'),
                ]}
              />
              <Line
                type='monotone'
                dataKey='v'
                stroke='var(--chart-1)'
                strokeWidth={2}
                dot={points.length < 2}
                isAnimationActive={false}
              />
            </LineChart>
          </ResponsiveContainer>
        </div>
      )}
    </div>
  )
}
