import { useMemo, useState } from 'react'
import { Loader2 } from 'lucide-react'
import { useT } from '@/i18n/provider'
import {
  axisLabel,
  chartRows,
  drawdownFrom,
  LARGE_METRICS,
  RANGES,
  shownSmallMetrics,
  UNDER_DAY_PNL,
  type Metric,
  type TrendPoint,
  type TrendRange,
} from '@/lib/fund-days'
import { cn } from '@/lib/utils'
import { Button } from '@/components/ui/button'
import {
  Dialog,
  DialogContent,
  DialogDescription,
  DialogHeader,
  DialogTitle,
} from '@/components/ui/dialog'
import { ErrorAlert } from '@/components/error-alert'
import { HeaderTip } from '@/features/pnl/pnl-table'
import { FIGURE_TEXT } from './labels'
import { ToDateLegend, TrendChart } from './trend-chart'

/** The charts of one grid hover alike. */
const SYNC_ID = 'fund-days'

/** The two large figures: `当日盈亏` on the left, `至今盈亏` on the right. */
const [DAY_PNL, TO_DATE] = LARGE_METRICS

/** Heights of `当日盈亏` and of `交易损益` under it; `至今盈亏` takes the height of the two. */
const DAY_PNL_HEIGHT = 220
const UNDER_HEIGHT = 150

/**
 * The daily trend of a fund or an account (`@/lib/fund-days`), one point per trading day of the
 * range, today's hollow (`盘中`), every date as month and day (`11/13`), every amount as its
 * percentage of that day's `初始资金` (`% = 金额 ÷ 当日初始资金` in the heading):
 *
 * - large, on the left `当日盈亏` and right under it `交易损益` (`UNDER_DAY_PNL`), on the right
 *   `至今盈亏` as the stacked bars of `累计已实现` and `未实现` with its total marked, as tall as the
 *   two on the left (one column on a narrow window);
 * - small, the other figures of the summary in the summary's order (without those of
 *   `HIDDEN_METRICS` and of `omit`; no small row at all when none is left); a click on one
 *   opens it large.
 *
 * The charts hover alike. The range (`近 20`, `近 60`, `近 120`, `全部`) is the caller's
 * (`onRange`).
 */
export function TrendGrid({
  points,
  range,
  onRange,
  ccy,
  loading,
  error,
  notServed,
  omit,
}: {
  points: TrendPoint[]
  range: TrendRange
  onRange: (r: TrendRange) => void
  ccy: string
  loading?: boolean
  error?: unknown
  notServed?: boolean
  /** Figures that are not the node's (an account's trend leaves out the fund's bank figures). */
  omit?: readonly Metric[]
}) {
  const { t } = useT()
  const [enlarged, setEnlarged] = useState<Metric | null>(null)
  const rows = useMemo(() => chartRows(points), [points])
  const ddFrom = drawdownFrom(points)
  const small = shownSmallMetrics(omit)

  const title = (m: Metric) => {
    const text = FIGURE_TEXT[m]
    return <HeaderTip tip={t(text.tip)}>{t(text.label)}</HeaderTip>
  }

  return (
    <div className='space-y-3'>
      <div className='flex flex-wrap items-center gap-x-4 gap-y-2'>
        <h4 className='text-sm font-medium'>{t('trend.title')}</h4>
        <div className='flex items-center gap-1'>
          <span className='me-1 text-xs text-muted-foreground'>
            {t('trend.rangeLabel')}
          </span>
          {RANGES.map((r) => (
            <Button
              key={r}
              size='sm'
              variant={r === range ? 'default' : 'outline'}
              className='h-7 px-2 text-xs'
              onClick={() => onRange(r)}
              disabled={notServed}
            >
              {r === 'all'
                ? t('trend.rangeAll')
                : t('trend.range', { n: Number(r) })}
            </Button>
          ))}
        </div>
        <span className='inline-flex items-center gap-3 text-xs text-muted-foreground'>
          <span className='inline-flex items-center gap-1'>
            <span className='inline-block size-2.5 rounded-sm bg-red-600/85' />
            {t('trend.final')}
          </span>
          <span className='inline-flex items-center gap-1'>
            <span className='inline-block size-2.5 rounded-sm border border-dashed border-red-600' />
            {t('trend.live')}
          </span>
          <span>{t('trend.tradingOnly')}</span>
          <span>{t('trend.pctNote')}</span>
        </span>
        {loading ? <Loader2 className='size-4 animate-spin' /> : null}
      </div>
      {notServed ? (
        <p className='text-sm text-muted-foreground'>{t('trend.notServed')}</p>
      ) : (
        <>
          {error ? <ErrorAlert error={error} /> : null}
          {!loading && points.length === 0 ? (
            <p className='text-sm text-muted-foreground'>{t('trend.empty')}</p>
          ) : null}
          {points.length === 1 ? (
            <p className='text-xs text-muted-foreground'>
              {t('trend.since', { day: axisLabel(points[0].day) })}
            </p>
          ) : null}
          {points.length > 0 ? (
            <>
              <div className='grid gap-3 md:grid-cols-2'>
                <div className='flex flex-col gap-3'>
                  {[DAY_PNL, UNDER_DAY_PNL].map((m) => (
                    <div key={m} className='rounded-md border p-3'>
                      <div className='mb-1 text-sm'>{title(m)}</div>
                      <TrendChart
                        metric={m}
                        rows={rows}
                        points={points}
                        height={m === DAY_PNL ? DAY_PNL_HEIGHT : UNDER_HEIGHT}
                        syncId={SYNC_ID}
                        ccy={ccy}
                        ddFrom={ddFrom}
                      />
                    </div>
                  ))}
                </div>
                <div className='flex flex-col rounded-md border p-3'>
                  <div className='mb-1 flex flex-wrap items-center justify-between gap-x-3 gap-y-1 text-sm'>
                    {title(TO_DATE)}
                    <ToDateLegend />
                  </div>
                  <div
                    className='relative flex-1'
                    style={{ minHeight: DAY_PNL_HEIGHT }}
                  >
                    <TrendChart
                      metric={TO_DATE}
                      rows={rows}
                      points={points}
                      fill
                      syncId={SYNC_ID}
                      ccy={ccy}
                      ddFrom={ddFrom}
                    />
                  </div>
                </div>
              </div>
              {small.length > 0 ? (
                <div
                  className={cn(
                    'grid grid-cols-2 gap-3',
                    small.length > 2 && 'lg:grid-cols-4'
                  )}
                >
                  {small.map((m) => (
                    <div
                      key={m}
                      role='button'
                      tabIndex={0}
                      title={t('trend.enlarge')}
                      onClick={() => setEnlarged(m)}
                      onKeyDown={(e) => {
                        if (e.key === 'Enter' || e.key === ' ') setEnlarged(m)
                      }}
                      className='cursor-zoom-in rounded-md border p-2 hover:bg-muted/30'
                    >
                      <div className='mb-1 text-xs text-muted-foreground'>
                        {title(m)}
                      </div>
                      <TrendChart
                        metric={m}
                        rows={rows}
                        points={points}
                        height={110}
                        compact
                        syncId={SYNC_ID}
                        ccy={ccy}
                        ddFrom={ddFrom}
                      />
                    </div>
                  ))}
                </div>
              ) : null}
            </>
          ) : null}
        </>
      )}
      <Dialog
        open={enlarged !== null}
        onOpenChange={(open) => (open ? null : setEnlarged(null))}
      >
        <DialogContent className='sm:max-w-4xl'>
          {enlarged ? (
            <>
              <DialogHeader>
                <DialogTitle>{t(FIGURE_TEXT[enlarged].label)}</DialogTitle>
                <DialogDescription>
                  {t(FIGURE_TEXT[enlarged].tip)}
                </DialogDescription>
              </DialogHeader>
              <TrendChart
                metric={enlarged}
                rows={rows}
                points={points}
                height={380}
                ccy={ccy}
                ddFrom={ddFrom}
              />
            </>
          ) : null}
        </DialogContent>
      </Dialog>
    </div>
  )
}
