import { Link } from '@tanstack/react-router'
import { useT } from '@/i18n/provider'
import { hasTransferPnl, transferPnlOf } from '@/lib/cost-basis'
import { drawdownCells } from '@/lib/drawdown'
import { costOrZero, hasLiqCostHover, liqCostCell } from '@/lib/liq-cost'
import { formatAmount, formatQty } from '@/lib/money'
import { formatDay, formatMonthDayTimeUs, formatUs } from '@/lib/time'
import type { PnlRow } from '@/lib/types'
import { useCcyName } from '@/hooks/use-ccy-name'
import { useFundColumn } from '@/hooks/use-fund-column'
import { useInstruments } from '@/hooks/use-instruments'
import {
  Tooltip,
  TooltipContent,
  TooltipTrigger,
} from '@/components/ui/tooltip'
import { Amount, Figure } from '@/components/money'
import { SimpleTable, type Column } from '@/components/simple-table'

type Level = 'fund' | 'account' | 'symbol'

const FIGURES = [
  'day_pnl',
  'fee',
  'tax',
  'day_net',
  'realized',
  'unrealized',
  'market_value',
  'cum_realized',
] as const

/**
 * PnL rows as kunlun-position computed them: one row per node, market and currency. The table
 * never adds rows together; rows of different currencies stay separate. Fund rows also show the
 * fund's bank transfer PnL of the day and in total when kunlun-system reports it (on the A-share
 * CNY row). With `drawdown` the max drawdown and the recovery factor of each row
 * (`@/lib/drawdown`) follow the cumulative realized PnL.
 */
export function PnlTable({
  rows,
  level,
  loading,
  error,
  drawdown = false,
}: {
  rows: PnlRow[]
  level: Level
  loading?: boolean
  error?: unknown
  drawdown?: boolean
}) {
  const { t } = useT()
  const ccyName = useCcyName()
  const { label } = useInstruments()
  const fundColumn = useFundColumn<PnlRow>((r) => r.fund ?? r.node_key)
  const key: Column<PnlRow>[] =
    level === 'fund'
      ? [
          ...fundColumn,
          {
            id: 'accounts',
            header: t('pnl.accounts'),
            cell: (r) => r.accounts ?? '—',
            className: 'text-end font-mono',
          },
        ]
      : level === 'account'
        ? [
            {
              id: 'account',
              header: t('common.account'),
              cell: (r) =>
                r.full_account ? (
                  <Link
                    to='/pnl/$account'
                    params={{ account: r.full_account }}
                    className='font-mono underline-offset-4 hover:underline'
                  >
                    {r.full_account}
                  </Link>
                ) : (
                  r.node_key
                ),
            },
          ]
        : [
            {
              id: 'instrument',
              header: t('common.instrument'),
              cell: (r) => label(String(r.symbol ?? r.node_key), r.market),
            },
            {
              id: 'qty',
              header: t('common.qty'),
              cell: (r) => String(r.qty ?? '—'),
              className: 'text-end font-mono',
            },
            {
              id: 'avg',
              header: (
                <HeaderTip tip={t('pnl.avgCostTip')}>
                  {t('pnl.avgCost')}
                </HeaderTip>
              ),
              cell: (r) => (
                <Amount
                  value={costOrZero(r.avg_cost)}
                  ccy={r.ccy}
                  signed={false}
                />
              ),
              className: 'text-end',
            },
            {
              id: 'lc',
              header: (
                <HeaderTip tip={t('pnl.liqCostTip')}>
                  {t('pnl.liqCost')}
                </HeaderTip>
              ),
              cell: (r) => <LiqCost row={r} />,
              className: 'text-end',
            },
            {
              id: 'mark',
              header: t('pnl.mark'),
              cell: (r) => (
                <MarkPrice value={r.mark} ccy={r.ccy} tsUs={r.mark_ts_us} />
              ),
              className: 'text-end',
            },
          ]
  const columns: Column<PnlRow>[] = [
    ...key,
    {
      id: 'market',
      header: t('common.market'),
      cell: (r) => t(`market.${r.market}`),
    },
    { id: 'ccy', header: t('common.currency'), cell: (r) => ccyName(r.ccy) },
    {
      id: 'day',
      header: t('pnl.tradingDay'),
      cell: (r) => formatDay(r.trading_day),
    },
    ...FIGURES.map(
      (f): Column<PnlRow> => ({
        id: f,
        header: t(`pnl.${f}`),
        cell: (r) => (
          <Amount
            value={r[f]}
            ccy={r.ccy}
            signed={f !== 'market_value' && f !== 'fee' && f !== 'tax'}
          />
        ),
        className: 'text-end',
      })
    ),
  ]
  if (drawdown) {
    columns.push(
      {
        id: 'mdd',
        header: <HeaderTip tip={t('pnl.mddTip')}>{t('pnl.mdd')}</HeaderTip>,
        cell: (r) => <Figure text={drawdownCells(r).mdd} />,
        className: 'text-end',
      },
      {
        id: 'recovery',
        header: (
          <HeaderTip tip={t('pnl.recoveryTip')}>{t('pnl.recovery')}</HeaderTip>
        ),
        cell: (r) => {
          const c = drawdownCells(r)
          return <Figure text={c.recovery} sign={c.recoverySign} />
        },
        className: 'text-end',
      }
    )
  }
  if (level === 'fund' && hasTransferPnl(rows)) {
    // The fund's bank transfer PnL is on its A-share CNY row only, beside the accounts' figures.
    for (const part of ['day', 'cum'] as const) {
      columns.push({
        id: `transfer_pnl_${part}`,
        header: (
          <HeaderTip tip={t('pnl.transferPnlTip')}>
            {part === 'day' ? t('pnl.transferPnlDay') : t('pnl.transferPnlCum')}
          </HeaderTip>
        ),
        cell: (r) => {
          const v = transferPnlOf(r)
          return v ? (
            <Amount value={v[part]} ccy={r.ccy} />
          ) : (
            <span className='font-mono'>—</span>
          )
        },
        className: 'text-end',
      })
    }
  }
  return (
    <SimpleTable
      columns={columns}
      rows={rows}
      rowKey={(r) => `${r.node_key}|${r.market}|${r.ccy}`}
      loading={loading}
      error={error}
    />
  )
}

/** A column header whose hover explains the figure. */
export function HeaderTip({
  tip,
  children,
}: {
  tip: string
  children: React.ReactNode
}) {
  return (
    <Tooltip>
      <TooltipTrigger asChild>
        <span className='cursor-default underline decoration-muted-foreground/50 decoration-dotted underline-offset-4'>
          {children}
        </span>
      </TooltipTrigger>
      <TooltipContent className='max-w-xs'>{tip}</TooltipContent>
    </Tooltip>
  )
}

/**
 * The liquidation cost of a symbol row: the LC of the running round, or, muted on a flat row, the
 * LC of the round that ended on the trading day; 0 without either. Hovering it shows the closed
 * quantity, the start day of the round and the LC of a round that ended earlier on the trading day.
 */
function LiqCost({ row }: { row: PnlRow }) {
  const { t } = useT()
  const cell = liqCostCell(row)
  const figure = (
    <Amount
      value={costOrZero(cell.value)}
      ccy={row.ccy}
      signed={false}
      className={cell.ended ? 'text-muted-foreground' : undefined}
    />
  )
  if (!hasLiqCostHover(cell)) return figure
  const qty = formatQty(cell.closedQty ?? 0)
  const lines: string[] = []
  if (cell.ended) {
    lines.push(t('pnl.liqEnded', { qty }))
  } else if (cell.value !== undefined) {
    lines.push(t('pnl.liqClosedQty', { qty }))
    if (cell.sinceDay !== undefined) {
      const day =
        cell.sinceDay === 0
          ? t('pnl.heldBeforeTracking')
          : formatDay(cell.sinceDay)
      lines.push(t('pnl.liqSince', { day }))
    }
  }
  if (cell.endedLc !== undefined) {
    lines.push(
      t('pnl.liqEndedPrev', {
        lc: formatAmount(cell.endedLc, row.ccy),
      })
    )
  }
  return (
    <Tooltip>
      <TooltipTrigger asChild>
        <span className='cursor-default underline decoration-muted-foreground/50 decoration-dotted underline-offset-4'>
          {figure}
        </span>
      </TooltipTrigger>
      <TooltipContent>
        {lines.map((l) => (
          <div key={l}>{l}</div>
        ))}
      </TooltipContent>
    </Tooltip>
  )
}

/** A mark price; hovering it shows the time of its source price (`11/5 14:55`). */
export function MarkPrice({
  value,
  ccy,
  tsUs,
}: {
  value?: string | null
  ccy: string
  tsUs?: number | null
}) {
  const { t } = useT()
  const price = <Amount value={value ?? undefined} ccy={ccy} signed={false} />
  if (value == null || !tsUs) return price
  return (
    <Tooltip>
      <TooltipTrigger asChild>
        <span className='cursor-default underline decoration-muted-foreground/50 decoration-dotted underline-offset-4'>
          {price}
        </span>
      </TooltipTrigger>
      <TooltipContent>
        {t('pnl.markTime', { time: formatMonthDayTimeUs(tsUs) })}
      </TooltipContent>
    </Tooltip>
  )
}

/** "As of …, trading days …" under a PnL table. */
export function AsOf({ asOfUs }: { asOfUs?: number }) {
  const { t, lang } = useT()
  if (!asOfUs) return null
  return (
    <p className='text-xs text-muted-foreground'>
      {t('pnl.asOf', { time: formatUs(asOfUs, lang) })}
    </p>
  )
}
