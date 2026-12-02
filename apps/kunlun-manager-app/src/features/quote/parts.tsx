import { useT } from '@/i18n/provider'
import {
  barLagByTier,
  clockText,
  countUse,
  cumulativeTiers,
  dayRounds,
  delayMinutesText,
  durationText,
  fallbackShare,
  FALLBACK_SHARE_LIMIT,
  marketTone,
  msText,
  outcomeTone,
  pctText,
  primarySource,
  quoteText,
  reasonText,
  requestMs,
  reviseLine,
  reviseTone,
  roundsDay,
  roundTone,
  roundUse,
  sinceText,
  SOURCE_FAILURE_LIMIT,
  SOURCE_MIN_REQUESTS,
  sourceFailureRate,
  sourceRequests,
  sourcesByRank,
  sourceSuccessRate,
  sourceTone,
  symbolReasons,
  symbolState,
  symbolStateTone,
  tierCounts,
  tierText,
  timeUse,
  TIERS,
  shareTone,
  WHAT_IF_CYCLES,
  whatIf,
  type Advice,
  type QuoteTone,
  type Reason,
  type TierStep,
  type WhatIfRow,
} from '@/lib/quote-fetch'
import { formatDay, formatUs } from '@/lib/time'
import type {
  QuoteFetchRecent,
  QuoteFetchRound,
  QuoteFetchSource,
  QuoteFetchStatus,
  QuoteFetchSymbol,
} from '@/lib/types'
import { cn } from '@/lib/utils'
import {
  Card,
  CardContent,
  CardDescription,
  CardHeader,
  CardTitle,
} from '@/components/ui/card'
import { ToneBadge } from '@/components/badges'
import { KeyValues } from '@/components/fields'
import { SimpleTable, type Column } from '@/components/simple-table'

/** Classes of a small badge inside a table cell. */
const SMALL_BADGE = 'px-1.5 py-0 text-[11px]'

const SQUARE: Record<QuoteTone, string> = {
  ok: 'bg-emerald-500',
  warn: 'bg-amber-500',
  bad: 'bg-red-500',
  muted: 'bg-muted-foreground/40',
  info: 'bg-sky-500',
}

const BOX: Record<QuoteTone, string> = {
  ok: 'border-emerald-500/40 bg-emerald-500/5',
  warn: 'border-amber-500/40 bg-amber-500/5',
  bad: 'border-red-500/40 bg-red-500/5',
  muted: 'border-border',
  info: 'border-sky-500/40 bg-sky-500/5',
}

/** A share as a badge in the tone of its use. */
export function UseBadge({
  share,
  tone,
  className,
}: {
  share: number | null
  tone?: QuoteTone
  className?: string
}) {
  return (
    <ToneBadge tone={tone ?? shareTone(share)} className={className}>
      {pctText(share)}
    </ToneBadge>
  )
}

/** What a reason means, for its badge's hover. */
function useReasonHint() {
  const { t } = useT()
  return (r: Reason, s: QuoteFetchSymbol, asOfUs: number) => {
    switch (r.kind) {
      case 'other':
        return t('quote.reason.hint.other', { name: r.name })
      case 'linger':
        return t('quote.reason.hint.linger', {
          time: clockText(s.lingering_until_us, asOfUs),
        })
      default:
        return t(`quote.reason.hint.${r.kind}`)
    }
  }
}

/** Why a symbol is fetched: one small badge per reason, the highest tier first. */
export function ReasonBadges({
  symbol,
  asOfUs,
}: {
  symbol: QuoteFetchSymbol
  asOfUs: number
}) {
  const { lang } = useT()
  const hint = useReasonHint()
  const reasons = symbolReasons(symbol)
  if (reasons.length === 0) return <>—</>
  return (
    <span className='inline-flex flex-wrap gap-1'>
      {reasons.map((r) => (
        <span key={`${r.kind}|${r.name}`} title={hint(r, symbol, asOfUs)}>
          <ToneBadge
            tone={r.tier <= 2 ? 'info' : 'muted'}
            className={SMALL_BADGE}
          >
            {reasonText(lang, r)}
          </ToneBadge>
        </span>
      ))}
    </span>
  )
}

/** A symbol's state: 正常, 等待首抓, 历史补抓中, 代码未知, 无K线 or 已停抓. */
export function StateBadge({ symbol }: { symbol: QuoteFetchSymbol }) {
  const { t } = useT()
  const state = symbolState(symbol)
  return (
    <ToneBadge tone={symbolStateTone(state)} className={SMALL_BADGE}>
      {t(`quote.state.${state}`)}
    </ToneBadge>
  )
}

/** A symbol's last outcome as a small badge; `—` before its first fetch. */
export function OutcomeBadge({
  symbol,
  fallbacks,
}: {
  symbol: QuoteFetchSymbol
  fallbacks: Set<string>
}) {
  const { lang } = useT()
  if (!symbol.last_outcome || symbol.last_outcome === '-') return <>—</>
  return (
    <ToneBadge
      tone={outcomeTone(symbol.last_outcome, symbol.last_source, fallbacks)}
      className={SMALL_BADGE}
    >
      {quoteText(lang, 'outcome', symbol.last_outcome)}
    </ToneBadge>
  )
}

/**
 * A symbol's newest requests, oldest first, as small squares: green with bars, yellow from a
 * fallback, grey without bars, red failed; the hover gives the time, job, source, outcome,
 * duration, the delay behind the slot and the bar age.
 */
export function RecentSquares({
  recent,
  fallbacks,
  asOfUs,
}: {
  recent: QuoteFetchRecent[]
  fallbacks: Set<string>
  asOfUs: number
}) {
  const { t, lang } = useT()
  if (recent.length === 0) return <>—</>
  const title = (r: QuoteFetchRecent) =>
    [
      clockText(r.t_us, asOfUs),
      quoteText(lang, 'job', r.job),
      quoteText(lang, 'sourceName', r.source),
      quoteText(lang, 'outcome', r.outcome),
      msText(r.ms),
      r.late_ms !== null
        ? t('quote.recent.late', { v: msText(r.late_ms) })
        : null,
      r.bar_lag_s !== null
        ? t('quote.recent.lag', { v: durationText(lang, r.bar_lag_s) })
        : null,
    ]
      .filter(Boolean)
      .join(' · ')
  return (
    <span className='inline-flex items-center gap-0.5'>
      {recent.map((r, i) => {
        const text = title(r)
        return (
          <span
            key={`${r.t_us}|${i}`}
            title={text}
            aria-label={text}
            className={cn(
              'inline-block size-2.5 rounded-[2px]',
              SQUARE[outcomeTone(r.outcome, r.source, fallbacks)]
            )}
          />
        )
      })}
    </span>
  )
}

function OverviewCard({
  title,
  items,
}: {
  title: React.ReactNode
  items: [React.ReactNode, React.ReactNode][]
}) {
  return (
    <Card className='gap-3'>
      <CardHeader>
        <CardTitle className='text-base'>{title}</CardTitle>
      </CardHeader>
      <CardContent>
        <KeyValues items={items} />
      </CardContent>
    </Card>
  )
}

/** A label whose hover explains it. */
function Hinted({
  hint,
  children,
}: {
  hint: string
  children: React.ReactNode
}) {
  return (
    <span
      title={hint}
      className='cursor-default underline decoration-muted-foreground/50 decoration-dotted underline-offset-4'
    >
      {children}
    </span>
  )
}

/**
 * The overview: market and rounds, cycle and capacity, time use, sources; then the reasons per
 * highest tier, the bar delay per tier, since when the day's counts run, and the advice.
 */
export function Overview({
  status: s,
  advice,
}: {
  status: QuoteFetchStatus
  advice: Advice
}) {
  const { t, lang } = useT()
  const asOf = s.as_of_us
  const primary = primarySource(s)
  const tu = timeUse(s)
  const { byTier } = tierCounts(s)
  const lags = barLagByTier(s)
  const trips = s.sources.reduce((n, x) => n + x.today.trips, 0)
  const share = fallbackShare(s)
  const stretched = s.capacity.effective_cycle_s > s.settings.cycle_s
  const revise = reviseLine(lang, s)

  return (
    <div className='space-y-4'>
      <div className='grid gap-4 md:grid-cols-2 xl:grid-cols-4'>
        <OverviewCard
          title={t('quote.overview.market')}
          items={[
            [
              t('quote.overview.state'),
              <ToneBadge key='s' tone={marketTone(s.state)}>
                {quoteText(lang, 'market', s.state)}
              </ToneBadge>,
            ],
            [
              t('quote.overview.tradingDay'),
              <span key='d' className='font-mono'>
                {formatDay(s.trading_day)}
              </span>,
            ],
            [
              t('quote.overview.round'),
              s.round ? (
                <div key='r'>
                  <p>
                    {t('quote.overview.roundLine', {
                      kind: quoteText(lang, 'round.kind', s.round.kind),
                      at: s.round.at,
                      done: s.round.done,
                      total: s.round.total,
                    })}
                  </p>
                  <p className='text-xs text-muted-foreground'>
                    {t('quote.overview.roundDetail', {
                      spacing: msText(s.round.spacing_ms),
                      late: msText(s.round.late_ms),
                    })}
                  </p>
                </div>
              ) : (
                t('quote.overview.noRound')
              ),
            ],
            [
              t('quote.overview.nextRound'),
              s.next_round
                ? `${quoteText(lang, 'round.kind', s.next_round.kind)} ${clockText(s.next_round.at_us, asOf)}`
                : '—',
            ],
            [t('quote.overview.asOf'), formatUs(asOf, lang)],
          ]}
        />
        <OverviewCard
          title={t('quote.overview.cycle')}
          items={[
            [
              t('quote.overview.cycleLabel'),
              <ToneBadge key='c' tone={stretched ? 'bad' : 'ok'}>
                {t('quote.overview.cycleValue', {
                  cycle: s.settings.cycle_s,
                  effective: s.capacity.effective_cycle_s,
                })}
              </ToneBadge>,
            ],
            [
              t('quote.overview.symbols'),
              <span key='n' className='font-mono'>
                {s.capacity.active} / {s.capacity.symbols}
              </span>,
            ],
            [
              t('quote.overview.countUse'),
              <UseBadge key='u' share={countUse(s)} />,
            ],
            [t('quote.overview.firstQueue'), s.capacity.first_queue],
            [t('quote.overview.historyPending'), s.capacity.history_pending],
            [t('quote.overview.maxActive'), s.today.max_active],
          ]}
        />
        <OverviewCard
          title={t('quote.overview.time')}
          items={[
            [
              t('quote.overview.timeUse'),
              tu.rounds > 0 ? (
                <ToneBadge key='t' tone={shareTone(tu.p95)}>
                  {t('quote.overview.timeUseValue', {
                    p95: pctText(tu.p95),
                    max: pctText(tu.max),
                    n: tu.rounds,
                  })}
                </ToneBadge>
              ) : (
                '—'
              ),
            ],
            [
              t('quote.overview.overruns'),
              <ToneBadge key='o' tone={s.today.overruns > 0 ? 'bad' : 'ok'}>
                {s.today.overruns}
              </ToneBadge>,
            ],
            [
              t('quote.overview.stretched'),
              <span
                key='x'
                className={cn(
                  s.today.stretched_s > 0 && 'text-red-700 dark:text-red-300'
                )}
              >
                {durationText(lang, s.today.stretched_s)}
              </span>,
            ],
            [
              <Hinted key='l' hint={t('quote.overview.percentileHint')}>
                {t('quote.overview.latency')}
              </Hinted>,
              primary
                ? `${msText(primary.today.latency_ms.p50)} / ${msText(primary.today.latency_ms.p95)}`
                : '—',
            ],
            [t('quote.overview.requests'), s.today.requests],
            [
              t('quote.overview.capacityHigh'),
              s.today.capacity_high_us !== null ? (
                <ToneBadge key='h' tone='warn'>
                  {clockText(s.today.capacity_high_us, asOf)}
                </ToneBadge>
              ) : (
                '—'
              ),
            ],
          ]}
        />
        <OverviewCard
          title={t('quote.overview.sources')}
          items={[
            ...sourcesByRank(s).map(
              (src): [React.ReactNode, React.ReactNode] => [
                t('quote.overview.sourceLine', {
                  name: quoteText(lang, 'sourceName', src.name),
                  role: quoteText(lang, 'role', src.role),
                }),
                <ToneBadge key={src.name} tone={sourceTone(src)}>
                  {quoteText(lang, 'breaker', src.breaker.state)}
                </ToneBadge>,
              ]
            ),
            [
              t('quote.overview.fallbackTaken'),
              t('quote.overview.fallbackValue', {
                failed: s.today.fallback.primary_failed,
                paused: s.today.fallback.primary_paused,
              }),
            ],
            [
              t('quote.overview.fallbackShare'),
              <ToneBadge
                key='f'
                tone={
                  share !== null && share > FALLBACK_SHARE_LIMIT ? 'warn' : 'ok'
                }
              >
                {pctText(share)}
              </ToneBadge>,
            ],
            [
              t('quote.overview.trips'),
              <ToneBadge key='t' tone={trips > 0 ? 'warn' : 'ok'}>
                {trips}
              </ToneBadge>,
            ],
            ...(revise === null
              ? []
              : [
                  [
                    <Hinted key='rh' hint={t('quote.overview.reviseHint')}>
                      {t('quote.overview.revise')}
                    </Hinted>,
                    <span key='rv' className='inline-flex items-center gap-1.5'>
                      <span
                        aria-hidden
                        className={cn(
                          'inline-block size-2.5 shrink-0 rounded-[2px]',
                          SQUARE[reviseTone(s.revise)]
                        )}
                      />
                      {revise}
                    </span>,
                  ] as [React.ReactNode, React.ReactNode],
                ]),
          ]}
        />
      </div>
      <Card className='gap-3'>
        <CardContent className='space-y-3'>
          <KeyValues
            items={[
              [
                t('quote.overview.reasons'),
                <span key='r' className='flex flex-wrap gap-x-3 gap-y-1'>
                  {TIERS.map((tier) => (
                    <span key={tier}>
                      {tier === 3
                        ? t('quote.overview.onlyClients')
                        : tierText(lang, tier)}{' '}
                      <span className='font-mono font-medium'>
                        {byTier[tier]}
                      </span>
                    </span>
                  ))}
                </span>,
              ],
              [
                <Hinted key='h' hint={t('quote.overview.barLagHint')}>
                  {t('quote.overview.barLag')}
                </Hinted>,
                <span key='l' className='flex flex-wrap gap-x-3 gap-y-1'>
                  {lags.map((l) => (
                    <span key={l.tier}>
                      {l.tier === 'all'
                        ? t('common.all')
                        : tierText(lang, l.tier)}{' '}
                      <span className='font-medium'>
                        {durationText(lang, l.p95)}
                      </span>
                    </span>
                  ))}
                </span>,
              ],
            ]}
          />
          <p className='text-xs text-muted-foreground'>
            {sinceText(lang, s.today.since_us, asOf)}
          </p>
          <AdviceBlock status={s} advice={advice} />
        </CardContent>
      </Card>
    </div>
  )
}

/**
 * The advice line: enough (with the headroom), near or over the limit (with the count and time
 * use and the shedding order: the 看盘 quota first, then the longer cycles, 900 s last), or a
 * source problem (with the failing source and the fallback share).
 */
export function AdviceBlock({
  status: s,
  advice: a,
}: {
  status: QuoteFetchStatus
  advice: Advice
}) {
  const { t, lang } = useT()
  const cycle = s.settings.cycle_s
  const headline =
    a.kind === 'ok'
      ? t('quote.advice.ok', { cycle })
      : a.kind === 'near'
        ? t('quote.advice.near', { cycle })
        : a.kind === 'over'
          ? t('quote.advice.over', { cycle })
          : t('quote.advice.source')
  const details: string[] = []
  if (a.kind === 'ok' && a.headroom !== null) {
    details.push(t('quote.advice.headroom', { n: a.headroom }))
  }
  if (a.kind === 'source') {
    if (a.source.worst && a.source.failure !== null) {
      details.push(
        t('quote.advice.sourceFailure', {
          source: quoteText(lang, 'sourceName', a.source.worst),
          rate: pctText(a.source.failure),
        })
      )
    }
    if (a.source.fallback !== null) {
      details.push(
        t('quote.advice.sourceFallback', { rate: pctText(a.source.fallback) })
      )
    }
  }
  if (a.kind === 'near' || a.kind === 'over') {
    details.push(
      [
        t('quote.advice.why', {
          count: pctText(a.countUse),
          time: pctText(a.timeUseP95),
        }),
        a.overrun ? t('quote.advice.overrun') : null,
        a.stretched ? t('quote.advice.stretched') : null,
      ]
        .filter(Boolean)
        .join(' · ')
    )
  }
  const cycleStep = (r: WhatIfRow) =>
    t(
      r.cycleS === WHAT_IF_CYCLES[WHAT_IF_CYCLES.length - 1]
        ? 'quote.advice.step.lastCycle'
        : 'quote.advice.step.cycle',
      {
        cycle: r.cycleS,
        use: pctText(r.timeUse),
        delay: delayMinutesText(lang, r.maxDelayS),
      }
    )
  return (
    <div
      className={cn('space-y-1.5 rounded-md border p-3 text-sm', BOX[a.tone])}
    >
      <p className='flex flex-wrap items-center gap-2 font-medium'>
        <ToneBadge tone={a.tone}>{t('quote.advice.title')}</ToneBadge>
        {headline}
      </p>
      {details.map((d) => (
        <p key={d} className='text-muted-foreground'>
          {d}
        </p>
      ))}
      {a.kind === 'near' || a.kind === 'over' ? (
        <div className='space-y-1'>
          <p>{t('quote.advice.steps')}</p>
          <ol className='list-decimal space-y-0.5 ps-5'>
            <li>
              {t('quote.advice.step.quota', {
                n: a.core.symbols,
                use: pctText(a.core.timeUse),
              })}
            </li>
            {a.longer.map((r) => (
              <li key={r.cycleS}>{cycleStep(r)}</li>
            ))}
            {a.longer.length === 0 ? (
              <li>{t('quote.advice.step.longest')}</li>
            ) : null}
          </ol>
        </div>
      ) : null}
    </div>
  )
}

/**
 * The what-if table for 300, 600 and 900 seconds, the time use of the reasons added up from the
 * highest tier, and how the cycle is changed.
 */
export function WhatIf({ status: s }: { status: QuoteFetchStatus }) {
  const { t, lang } = useT()
  const rows = whatIf(s)
  const steps = cumulativeTiers(s)
  const cycleCols: Column<WhatIfRow>[] = [
    {
      id: 'cycle',
      header: t('quote.whatif.cycle'),
      cell: (r) => (
        <span className='flex items-center gap-2'>
          <span className={cn('font-mono', r.current && 'font-semibold')}>
            {t('quote.whatif.cycleValue', { n: r.cycleS })}
          </span>
          {r.current ? (
            <ToneBadge tone='info' className={SMALL_BADGE}>
              {t('quote.whatif.current')}
            </ToneBadge>
          ) : null}
        </span>
      ),
    },
    {
      id: 'capacity',
      header: t('quote.whatif.capacity'),
      cell: (r) => r.capacity,
      className: 'text-end font-mono',
    },
    {
      id: 'count',
      header: t('quote.whatif.countUse'),
      cell: (r) => <UseBadge share={r.countUse} />,
      className: 'text-end',
    },
    {
      id: 'time',
      header: t('quote.whatif.timeUse'),
      cell: (r) => <UseBadge share={r.timeUse} />,
      className: 'text-end',
    },
    {
      id: 'requests',
      header: t('quote.whatif.requests'),
      cell: (r) => r.requestsPerSymbol,
      className: 'text-end font-mono',
    },
    {
      id: 'delay',
      header: t('quote.whatif.maxDelay'),
      cell: (r) => delayMinutesText(lang, r.maxDelayS),
      className: 'text-end',
    },
  ]
  const stepCols: Column<TierStep>[] = [
    {
      id: 'tiers',
      header: t('quote.whatif.cumulative.title'),
      cell: (x) => t(`quote.whatif.cumulative.${x.upTo}`),
    },
    {
      id: 'symbols',
      header: t('quote.whatif.cumulative.symbols'),
      cell: (x) => x.symbols,
      className: 'text-end font-mono',
    },
    ...WHAT_IF_CYCLES.map(
      (c, i): Column<TierStep> => ({
        id: `use${c}`,
        header: t('quote.whatif.cumulative.timeUse', { cycle: c }),
        cell: (x) => <UseBadge share={x.timeUse[i]} />,
        className: 'text-end',
      })
    ),
  ]
  return (
    <Card>
      <CardHeader>
        <CardTitle>{t('quote.whatif.title')}</CardTitle>
        <CardDescription>
          {t('quote.whatif.desc', {
            n: s.capacity.active,
            ms: msText(requestMs(s)),
          })}
        </CardDescription>
      </CardHeader>
      <CardContent className='space-y-4'>
        <SimpleTable
          columns={cycleCols}
          rows={rows}
          rowKey={(r) => String(r.cycleS)}
        />
        <SimpleTable
          columns={stepCols}
          rows={steps}
          rowKey={(x) => String(x.upTo)}
        />
        <p className='text-sm text-muted-foreground'>
          {t('quote.whatif.howTo')}
        </p>
      </CardContent>
    </Card>
  )
}

/** The rounds of the shown day, newest first, with their time use and counts. */
export function RoundsTable({ status: s }: { status: QuoteFetchStatus }) {
  const { t, lang } = useT()
  const day = roundsDay(s)
  const rows = [...dayRounds(s)].reverse()
  const budget = s.capacity.budget_ms
  const columns: Column<QuoteFetchRound>[] = [
    {
      id: 'at',
      header: t('quote.rounds.col.at'),
      cell: (r) => <span className='font-mono'>{r.at}</span>,
    },
    {
      id: 'kind',
      header: t('quote.rounds.col.kind'),
      cell: (r) => quoteText(lang, 'round.kind', r.kind),
    },
    {
      id: 'symbols',
      header: t('quote.rounds.col.symbols'),
      cell: (r) => r.symbols,
      className: 'text-end font-mono',
    },
    {
      id: 'spacing',
      header: t('quote.rounds.col.spacing'),
      cell: (r) => msText(r.spacing_ms),
      className: 'text-end font-mono',
    },
    {
      id: 'need',
      header: t('quote.rounds.col.need'),
      cell: (r) => durationText(lang, r.need_ms / 1000),
      className: 'text-end',
    },
    {
      id: 'use',
      header: t('quote.rounds.col.use'),
      cell: (r) => (
        <UseBadge
          share={roundUse(r, budget)}
          tone={roundTone(r, budget)}
          className={SMALL_BADGE}
        />
      ),
      className: 'text-end',
    },
    {
      id: 'late',
      header: t('quote.rounds.col.late'),
      cell: (r) => msText(r.max_late_ms),
      className: 'text-end font-mono',
    },
    ...(
      [
        ['ok', 'quote.rounds.col.ok'],
        ['unknown', 'quote.rounds.col.unknown'],
        ['empty', 'quote.rounds.col.empty'],
        ['anomaly', 'quote.rounds.col.anomaly'],
        ['fallback', 'quote.rounds.col.fallback'],
        ['skipped', 'quote.rounds.col.skipped'],
      ] as const
    ).map(
      ([field, key]): Column<QuoteFetchRound> => ({
        id: field,
        header: t(key),
        cell: (r) => r[field],
        className: 'text-end font-mono',
      })
    ),
    {
      id: 'overrun',
      header: t('quote.rounds.col.overrun'),
      cell: (r) =>
        r.overrun_skipped > 0 ? (
          <ToneBadge tone='bad' className={SMALL_BADGE}>
            {r.overrun_skipped}
          </ToneBadge>
        ) : (
          0
        ),
      className: 'text-end font-mono',
    },
    {
      id: 'end',
      header: t('quote.rounds.col.end'),
      cell: (r) => quoteText(lang, 'round.end', r.end),
    },
  ]
  return (
    <section className='space-y-2'>
      <div>
        <h3 className='font-medium'>{t('quote.rounds.title')}</h3>
        {day !== null ? (
          <p className='text-xs text-muted-foreground'>
            {t('quote.rounds.ofDay', { day: formatDay(day) })}
            {day !== s.trading_day ? ` ${t('quote.rounds.previousDay')}` : ''}
          </p>
        ) : null}
      </div>
      <SimpleTable
        columns={columns}
        rows={rows}
        rowKey={(r) => `${r.trading_day}|${r.started_us}`}
        empty={t('quote.rounds.empty')}
        className='[&_td]:py-1.5'
      />
    </section>
  )
}

/**
 * The sources in chain order (the primary, then the fallbacks by rank): breaker, pause, trips,
 * today's requests, success, P50 / P95 and clock skew.
 */
export function SourcesTable({ status: s }: { status: QuoteFetchStatus }) {
  const { t, lang } = useT()
  const asOf = s.as_of_us
  const columns: Column<QuoteFetchSource>[] = [
    {
      id: 'name',
      header: t('quote.source.col.name'),
      cell: (x) => (
        <span className='font-medium' title={x.name}>
          {quoteText(lang, 'sourceName', x.name)}
        </span>
      ),
    },
    {
      id: 'role',
      header: t('quote.source.col.role'),
      cell: (x) => quoteText(lang, 'role', x.role),
    },
    {
      id: 'serving',
      header: t('quote.source.col.serving'),
      cell: (x) => (
        <ToneBadge tone={x.serving ? 'ok' : 'muted'} className={SMALL_BADGE}>
          {x.serving ? t('quote.source.serving') : t('quote.source.standby')}
        </ToneBadge>
      ),
    },
    {
      id: 'breaker',
      header: t('quote.source.col.breaker'),
      cell: (x) => (
        <ToneBadge tone={sourceTone(x)} className={SMALL_BADGE}>
          {quoteText(lang, 'breaker', x.breaker.state)}
        </ToneBadge>
      ),
    },
    {
      id: 'consecutive',
      header: t('quote.source.col.consecutive'),
      cell: (x) => x.breaker.consecutive,
      className: 'text-end font-mono',
    },
    {
      id: 'until',
      header: t('quote.source.col.until'),
      cell: (x) => clockText(x.breaker.until_us, asOf),
      className: 'font-mono',
    },
    {
      id: 'trips',
      header: t('quote.source.col.trips'),
      cell: (x) => x.today.trips,
      className: 'text-end font-mono',
    },
    {
      id: 'requests',
      header: t('quote.source.col.requests'),
      cell: (x) => sourceRequests(x),
      className: 'text-end font-mono',
    },
    {
      id: 'success',
      header: t('quote.source.col.success'),
      cell: (x) => {
        const failure = sourceFailureRate(x)
        const failing =
          failure !== null &&
          failure > SOURCE_FAILURE_LIMIT &&
          sourceRequests(x) >= SOURCE_MIN_REQUESTS
        return (
          <span className={cn(failing && 'text-amber-700 dark:text-amber-300')}>
            {pctText(sourceSuccessRate(x))}
          </span>
        )
      },
      className: 'text-end',
    },
    {
      id: 'p50',
      header: 'P50',
      cell: (x) => msText(x.today.latency_ms.p50),
      className: 'text-end font-mono',
    },
    {
      id: 'p95',
      header: 'P95',
      cell: (x) => msText(x.today.latency_ms.p95),
      className: 'text-end font-mono',
    },
    {
      id: 'skew',
      header: t('quote.source.col.skew'),
      cell: (x) => msText(x.clock_skew_ms),
      className: 'text-end font-mono',
    },
    {
      id: 'reason',
      header: t('quote.source.col.lastReason'),
      cell: (x) => (
        <span className='text-xs break-all'>
          {x.breaker.last_reason || '—'}
        </span>
      ),
      className: 'min-w-40 whitespace-normal',
    },
  ]
  return (
    <section className='space-y-2'>
      <h3 className='font-medium'>{t('quote.source.title')}</h3>
      <SimpleTable
        columns={columns}
        rows={sourcesByRank(s)}
        rowKey={(x) => `${x.role}|${x.name}`}
        empty={t('quote.source.empty')}
      />
    </section>
  )
}
