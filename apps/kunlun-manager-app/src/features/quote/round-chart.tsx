import {
  Bar,
  BarChart,
  CartesianGrid,
  Cell,
  ReferenceLine,
  ResponsiveContainer,
  Tooltip,
  XAxis,
  YAxis,
} from 'recharts'
import { useT } from '@/i18n/provider'
import {
  durationText,
  msText,
  quoteText,
  roundPoints,
  roundsDay,
  type QuoteTone,
  type RoundPoint,
} from '@/lib/quote-fetch'
import { formatDay } from '@/lib/time'
import type { QuoteFetchStatus } from '@/lib/types'
import {
  Card,
  CardContent,
  CardDescription,
  CardHeader,
  CardTitle,
} from '@/components/ui/card'

/** Bar colours of the use tones, those of the tone badges (green, amber, red; sky otherwise). */
const TONE_FILL: Record<QuoteTone, string> = {
  ok: '#10b981',
  warn: '#f59e0b',
  bad: '#ef4444',
  muted: 'var(--muted-foreground)',
  info: '#0ea5e9',
}

/**
 * The time use of each round of the shown day (today, or the previous trading day before today's
 * first round): the time its requests needed as a share of the round budget, one bar per round,
 * with lines at 85 % and 100 %. A regular round has the tone of its use (red when it ran past a
 * boundary); a sweep, which the time use of the overview leaves out, is blue. The rounds table
 * lists the same rounds with their figures.
 */
export function RoundChart({ status: s }: { status: QuoteFetchStatus }) {
  const { t, lang } = useT()
  const points = roundPoints(s)
  const day = roundsDay(s)
  const top = Math.max(110, ...points.map((p) => Math.ceil(p.use / 10) * 10))
  return (
    <Card>
      <CardHeader>
        <CardTitle>{t('quote.chart.title')}</CardTitle>
        <CardDescription>
          {t('quote.chart.desc', {
            day: formatDay(day ?? s.trading_day),
            budget: durationText(lang, s.capacity.budget_ms / 1000),
          })}
        </CardDescription>
      </CardHeader>
      <CardContent>
        {points.length === 0 ? (
          <p className='text-sm text-muted-foreground'>
            {t('quote.rounds.empty')}
          </p>
        ) : (
          <div className='h-64'>
            <ResponsiveContainer width='100%' height='100%'>
              <BarChart data={points} barCategoryGap={2}>
                <CartesianGrid strokeDasharray='3 3' vertical={false} />
                <XAxis
                  dataKey='label'
                  fontSize={12}
                  tickLine={false}
                  axisLine={false}
                  interval='preserveStartEnd'
                  minTickGap={16}
                />
                <YAxis
                  fontSize={12}
                  tickLine={false}
                  axisLine={false}
                  width={48}
                  domain={[0, top]}
                  tickFormatter={(v) => `${v}%`}
                />
                <Tooltip
                  cursor={{ fill: 'var(--muted)', opacity: 0.4 }}
                  content={({ active, payload }) => {
                    const p = payload?.[0]?.payload as RoundPoint | undefined
                    if (!active || !p) return null
                    return (
                      <div className='rounded-md border bg-popover px-3 py-2 text-xs text-popover-foreground shadow-sm'>
                        <p className='font-medium'>
                          {p.round.at} ·{' '}
                          {quoteText(lang, 'round.kind', p.round.kind)}
                        </p>
                        <p>
                          {t('quote.chart.use')} {p.use}%
                        </p>
                        <p className='text-muted-foreground'>
                          {t('quote.rounds.col.need')}{' '}
                          {durationText(lang, p.round.need_ms / 1000)} ·{' '}
                          {t('quote.rounds.col.symbols')} {p.round.symbols} ·{' '}
                          {t('quote.rounds.col.late')}{' '}
                          {msText(p.round.max_late_ms)}
                        </p>
                      </div>
                    )
                  }}
                />
                <ReferenceLine
                  y={85}
                  stroke='#f59e0b'
                  strokeDasharray='4 4'
                  label={{
                    value: '85%',
                    position: 'insideTopLeft',
                    fontSize: 11,
                  }}
                />
                <ReferenceLine
                  y={100}
                  stroke='#ef4444'
                  strokeDasharray='4 4'
                  label={{
                    value: '100%',
                    position: 'insideTopLeft',
                    fontSize: 11,
                  }}
                />
                <Bar
                  dataKey='use'
                  name={t('quote.chart.use')}
                  radius={[4, 4, 0, 0]}
                  isAnimationActive={false}
                >
                  {points.map((p) => (
                    <Cell
                      key={p.key}
                      fill={TONE_FILL[p.kind === 'regular' ? p.tone : 'info']}
                    />
                  ))}
                </Bar>
              </BarChart>
            </ResponsiveContainer>
          </div>
        )}
      </CardContent>
    </Card>
  )
}
