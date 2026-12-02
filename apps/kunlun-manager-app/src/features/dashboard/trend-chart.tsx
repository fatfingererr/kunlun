import { useMemo, useState } from 'react'
import {
  Bar,
  BarChart,
  CartesianGrid,
  Cell,
  ComposedChart,
  Line,
  LineChart,
  ReferenceLine,
  ResponsiveContainer,
  Tooltip,
  XAxis,
  YAxis,
  type DotItemDotProps,
  type TooltipContentProps,
} from 'recharts'
import { useT } from '@/i18n/provider'
import {
  chartKind,
  metricUnit,
  PART_TEXT,
  pointHover,
  TO_DATE_PARTS,
  type ChartRow,
  type Metric,
  type ToDatePart,
  type TrendPoint,
} from '@/lib/fund-days'
import type { Lang } from '@/lib/types'
import { cn } from '@/lib/utils'

/** Colour of a gain (red) and of a loss (green), the A-share convention of the figures. */
const GAIN = '#dc2626'
const LOSS = '#16a34a'
const LINE = 'var(--chart-1)'
/** The line and the markers of the total `至今盈亏` over its stacked parts. */
const TOTAL = 'var(--foreground)'

/** Fill opacity of a bar of a figure of the day: an ended day, today (outlined, dashed). */
const BAR_OPACITY = { final: 0.85, live: 0.25 }

/**
 * Fill opacity of the two stacked parts of `至今盈亏`: `累计已实现` solid, `未实现` lighter; today's
 * fainter still and outlined, dashed.
 */
const PART_OPACITY: Record<ToDatePart, { final: number; live: number }> = {
  cumRealized: { final: 0.85, live: 0.3 },
  unrealized: { final: 0.35, live: 0.12 },
}

/** Lines with at most this many points draw a dot on each. */
const DOTS_UP_TO = 40

/**
 * The ticks of the value axis: percentages (the amounts are drawn over that day's `初始资金`),
 * the recovery factor as it is.
 */
function axisText(metric: Metric, lang: Lang) {
  if (metricUnit(metric) === 'centi') return (v: number) => String(v)
  const f = new Intl.NumberFormat(lang === 'zh-CN' ? 'zh-CN' : 'en', {
    maximumFractionDigits: 4,
  })
  return (v: number) => `${f.format(v || 0)}%`
}

/** The fill of one bar: red for a value of zero or above, green below; today's outlined, dashed. */
function barCell(
  key: number,
  value: number | null | undefined,
  live: boolean,
  opacity: { final: number; live: number }
) {
  const color = (value ?? 0) < 0 ? LOSS : GAIN
  return (
    <Cell
      key={key}
      fill={color}
      fillOpacity={live ? opacity.live : opacity.final}
      stroke={live ? color : undefined}
      strokeDasharray={live ? '3 2' : undefined}
    />
  )
}

/**
 * The chart of one figure of the trend: bars for a figure of the day (red above zero, green
 * below); for `至今盈亏` its two parts as bars stacked by sign from zero (`累计已实现` solid, `未实现`
 * lighter, each red or green by its own sign) with the total drawn over them as a line with
 * markers; a line otherwise. An amount is drawn as its percentage of that day's `初始资金`
 * (`chartRows`). Today's point is drawn hollow (dashed bars, an open dot); a day
 * without the figure is left empty. Every chart of one `syncId` shows the same day while the
 * pointer is over one of them; the chart under the pointer shows the whole hover of that day
 * (`pointHover`), the others (`compact`) its day and figure only. With `fill` the chart takes the
 * whole of its positioned parent instead of `height`.
 */
export function TrendChart({
  metric,
  rows,
  points,
  height,
  fill = false,
  compact = false,
  syncId,
  ccy,
  ddFrom,
}: {
  metric: Metric
  rows: ChartRow[]
  points: TrendPoint[]
  height?: number
  fill?: boolean
  compact?: boolean
  syncId?: string
  ccy: string
  ddFrom: number | null
}) {
  const { lang } = useT()
  const [hovered, setHovered] = useState(false)
  const byDay = useMemo(() => new Map(points.map((p) => [p.day, p])), [points])
  const tick = axisText(metric, lang)
  const kind = chartKind(metric)

  const tooltip = (props: TooltipContentProps) => {
    if (!props.active || !props.payload?.length) return null
    const row = props.payload[0]?.payload as ChartRow | undefined
    const p = row ? byDay.get(row.day) : undefined
    if (!p) return null
    const lines = pointHover(p, metric, lang, ccy, { ddFrom })
    const shown = compact && !hovered ? lines.slice(0, 2) : lines
    return (
      <div className='rounded-md border bg-popover px-2 py-1 text-xs text-popover-foreground shadow-sm'>
        {shown.map((l, i) => (
          <div
            key={i}
            className={i === 0 ? 'text-muted-foreground' : undefined}
          >
            {l}
          </div>
        ))}
      </div>
    )
  }

  const axes = (
    <>
      <CartesianGrid strokeDasharray='3 3' vertical={false} />
      <XAxis
        dataKey='label'
        hide={compact}
        fontSize={11}
        tickLine={false}
        axisLine={false}
        interval='preserveStartEnd'
        minTickGap={16}
      />
      <YAxis
        fontSize={11}
        tickLine={false}
        axisLine={false}
        width={compact ? 44 : 64}
        tickFormatter={tick}
        tickCount={compact ? 3 : 5}
      />
      <Tooltip
        content={tooltip}
        isAnimationActive={false}
        allowEscapeViewBox={{ x: false, y: true }}
      />
    </>
  )

  /** The dots of a line of `color`: today's open, the others small while there are few. */
  const dots = (color: string) => {
    const dotOf = (props: DotItemDotProps) => {
      const { cx, cy, index, value } = props
      const row = rows[index]
      if (cx == null || cy == null || value == null || !row) {
        return <g key={`d${index}`} />
      }
      if (row.live) {
        return (
          <circle
            key={`d${index}`}
            cx={cx}
            cy={cy}
            r={4}
            fill='var(--background)'
            stroke={color}
            strokeWidth={2}
          />
        )
      }
      return rows.length <= DOTS_UP_TO ? (
        <circle key={`d${index}`} cx={cx} cy={cy} r={2} fill={color} />
      ) : (
        <g key={`d${index}`} />
      )
    }
    return dotOf
  }

  return (
    <div
      style={fill ? undefined : { height }}
      className={cn(fill && 'absolute inset-0')}
      onMouseEnter={() => setHovered(true)}
      onMouseLeave={() => setHovered(false)}
    >
      <ResponsiveContainer width='100%' height='100%'>
        {kind === 'bar' ? (
          <BarChart data={rows} syncId={syncId} barCategoryGap={2}>
            {axes}
            <ReferenceLine y={0} stroke='var(--border)' />
            <Bar dataKey={metric} isAnimationActive={false}>
              {rows.map((r) => barCell(r.day, r[metric], r.live, BAR_OPACITY))}
            </Bar>
          </BarChart>
        ) : kind === 'stack' ? (
          <ComposedChart
            data={rows}
            syncId={syncId}
            stackOffset='sign'
            barCategoryGap={2}
          >
            {axes}
            <ReferenceLine y={0} stroke='var(--border)' />
            {TO_DATE_PARTS.map((part) => (
              <Bar
                key={part}
                dataKey={part}
                stackId={metric}
                isAnimationActive={false}
              >
                {rows.map((r) =>
                  barCell(r.day, r[part], r.live, PART_OPACITY[part])
                )}
              </Bar>
            ))}
            <Line
              type='linear'
              dataKey={metric}
              stroke={TOTAL}
              strokeOpacity={0.7}
              strokeWidth={1.5}
              dot={dots(TOTAL)}
              activeDot={{ r: 4, fill: TOTAL }}
              connectNulls={false}
              isAnimationActive={false}
            />
          </ComposedChart>
        ) : (
          <LineChart data={rows} syncId={syncId}>
            {axes}
            <Line
              type='linear'
              dataKey={metric}
              stroke={LINE}
              strokeWidth={2}
              dot={dots(LINE)}
              activeDot={{ r: 4 }}
              connectNulls={false}
              isAnimationActive={false}
            />
          </LineChart>
        )}
      </ResponsiveContainer>
    </div>
  )
}

/** A swatch of a part of `至今盈亏`: its red and its green at the part's opacity. */
function PartSwatch({ opacity }: { opacity: number }) {
  return (
    <span className='inline-flex overflow-hidden rounded-sm'>
      <span
        className='inline-block size-2.5'
        style={{ backgroundColor: GAIN, opacity }}
      />
      <span
        className='inline-block size-2.5'
        style={{ backgroundColor: LOSS, opacity }}
      />
    </span>
  )
}

/** The legend of the `至今盈亏` chart: its two stacked parts and the line of the total. */
export function ToDateLegend() {
  const { t } = useT()
  return (
    <span className='inline-flex flex-wrap items-center gap-x-3 gap-y-1 text-xs text-muted-foreground'>
      {TO_DATE_PARTS.map((part) => (
        <span key={part} className='inline-flex items-center gap-1'>
          <PartSwatch opacity={PART_OPACITY[part].final} />
          {t(PART_TEXT[part])}
        </span>
      ))}
      <span className='inline-flex items-center gap-1'>
        <span
          className='inline-block h-0.5 w-3 rounded-full'
          style={{ backgroundColor: TOTAL, opacity: 0.7 }}
        />
        {t('board.toDate')}
      </span>
    </span>
  )
}
