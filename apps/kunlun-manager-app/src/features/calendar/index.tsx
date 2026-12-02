import { Copy, Loader2, RefreshCw } from 'lucide-react'
import { toast } from 'sonner'
import { useT } from '@/i18n/provider'
import { useSession } from '@/stores/session'
import {
  CALENDAR_REFRESH_MS,
  adminCommands,
  alertNote,
  alertText,
  crossCheckTone,
  highestAlertLevel,
  joinDates,
  levelTone,
  literalText,
  outcomeTone,
  shortHash,
  stateTone,
  weekdayOf,
  yearRows,
  type AdminCommand,
} from '@/lib/calendar'
import { formatUs } from '@/lib/time'
import type {
  CalendarAlert,
  CalendarOverride,
  CalendarPending,
  CalendarStatus,
  CalendarYearStatus,
} from '@/lib/types'
import { cn } from '@/lib/utils'
import { useManagerQuery } from '@/hooks/use-manager'
import { Button } from '@/components/ui/button'
import {
  Card,
  CardContent,
  CardDescription,
  CardHeader,
  CardTitle,
} from '@/components/ui/card'
import { ToneBadge } from '@/components/badges'
import { ErrorAlert } from '@/components/error-alert'
import { KeyValues } from '@/components/fields'
import { PageShell } from '@/components/layout/page-shell'
import { SimpleTable, type Column } from '@/components/simple-table'

/**
 * The read-only trading calendar page, for admins and managers: kunlun-quote's A-share calendar
 * status, read every minute and on Refresh. While kunlun-quote does not answer (E6103) the page
 * keeps the last status it received and says from when. Admins also see the commands that
 * change the calendar on the quote host; the page itself changes nothing.
 */
export function TradingCalendar() {
  const { t, lang } = useT()
  const user = useSession((s) => s.login?.session.user)
  const q = useManagerQuery<CalendarStatus>('calendar.status', undefined, {
    refetchInterval: CALENDAR_REFRESH_MS,
  })
  const s = q.data
  // A read is retried before it fails; the page reports the first failed attempt already.
  const failure = q.error ?? q.failureReason

  return (
    <PageShell
      title={t('calendar.title')}
      desc={t('calendar.desc')}
      actions={
        <Button variant='outline' onClick={() => void q.refetch()}>
          <RefreshCw className={cn(q.isFetching && 'animate-spin')} />
          {t('common.refresh')}
        </Button>
      }
    >
      {failure ? (
        <div className='mb-4 space-y-2'>
          {s ? (
            <p className='text-sm font-medium text-amber-700 dark:text-amber-300'>
              {t('calendar.unavailable', { time: formatUs(s.as_of_us, lang) })}
            </p>
          ) : null}
          <ErrorAlert error={failure} />
        </div>
      ) : null}
      {s ? (
        <CalendarView
          status={s}
          isAdmin={user?.role === 'admin'}
          actor={user?.username}
        />
      ) : q.isLoading ? (
        <Loader2 className='mx-auto animate-spin text-muted-foreground' />
      ) : null}
    </PageShell>
  )
}

function Section({
  title,
  children,
}: {
  title: React.ReactNode
  children: React.ReactNode
}) {
  return (
    <section>
      <h3 className='mb-2 font-medium'>{title}</h3>
      {children}
    </section>
  )
}

function Dates({ dates }: { dates: string[] }) {
  const { lang } = useT()
  if (dates.length === 0) return <>—</>
  return <span className='font-mono text-xs'>{joinDates(lang, dates)}</span>
}

/** The eight blocks of the page, top to bottom. */
function CalendarView({
  status: s,
  isAdmin,
  actor,
}: {
  status: CalendarStatus
  isAdmin: boolean
  actor?: string
}) {
  const { t, lang } = useT()
  const level = highestAlertLevel(s.alerts)

  const yearCols: Column<CalendarYearStatus>[] = [
    {
      id: 'year',
      header: t('calendar.year'),
      cell: (r) => <span className='font-mono'>{r.year}</span>,
    },
    {
      id: 'state',
      header: t('common.state'),
      cell: (r) => (
        <div className='space-y-1'>
          <ToneBadge tone={stateTone(r.state)}>
            {literalText(lang, 'state', r.state)}
          </ToneBadge>
          {r.provisional?.length ? (
            <p className='text-xs text-muted-foreground'>
              {t('calendar.provisional', {
                dates: joinDates(lang, r.provisional),
              })}
            </p>
          ) : null}
        </div>
      ),
    },
    {
      id: 'revision',
      header: t('calendar.version'),
      cell: (r) => r.revision ?? '—',
      className: 'text-end',
    },
    {
      id: 'source',
      header: t('calendar.source'),
      cell: (r) => (
        <div className='space-y-0.5'>
          <p title={r.notice_title}>{literalText(lang, 'source', r.source)}</p>
          {r.replaced_source ? (
            <p className='text-xs text-muted-foreground'>
              {t('calendar.replaced', {
                source: literalText(lang, 'source', r.replaced_source),
              })}
            </p>
          ) : null}
        </div>
      ),
    },
    {
      id: 'holidays',
      header: t('calendar.holidayCount'),
      cell: (r) => r.holiday_count ?? '—',
      className: 'text-end',
    },
    {
      id: 'check',
      header: t('calendar.crossCheck'),
      cell: (r) =>
        r.cross_check ? (
          <ToneBadge tone={crossCheckTone(r.cross_check)}>
            {literalText(lang, 'crossCheck', r.cross_check)}
          </ToneBadge>
        ) : (
          '—'
        ),
    },
    {
      id: 'applied',
      header: t('calendar.appliedAt'),
      cell: (r) => formatUs(r.applied_us, lang),
    },
    {
      id: 'decided',
      header: t('calendar.decidedBy'),
      cell: (r) => literalText(lang, 'decidedBy', r.decided_by),
    },
  ]

  const pendingCols: Column<CalendarPending>[] = [
    {
      id: 'year',
      header: t('calendar.year'),
      cell: (p) => <span className='font-mono'>{p.year}</span>,
    },
    {
      id: 'revision',
      header: t('calendar.version'),
      cell: (p) => p.revision,
      className: 'text-end',
    },
    {
      id: 'reason',
      header: t('common.reason'),
      cell: (p) => literalText(lang, 'reason', p.reason),
    },
    {
      id: 'check',
      header: t('calendar.crossCheck'),
      cell: (p) =>
        p.cross_check ? (
          <ToneBadge tone={crossCheckTone(p.cross_check)}>
            {literalText(lang, 'crossCheck', p.cross_check)}
          </ToneBadge>
        ) : (
          '—'
        ),
    },
    {
      id: 'added',
      header: t('calendar.added'),
      cell: (p) => <Dates dates={p.added} />,
      className: 'min-w-48 whitespace-normal',
    },
    {
      id: 'removed',
      header: t('calendar.removed'),
      cell: (p) => <Dates dates={p.removed} />,
      className: 'min-w-32 whitespace-normal',
    },
    {
      id: 'created',
      header: t('common.created'),
      cell: (p) => formatUs(p.created_us, lang),
    },
    {
      id: 'notice',
      header: t('calendar.source'),
      cell: (p) => (
        <span title={p.source_url}>
          {p.notice_title || p.source_url || '—'}
        </span>
      ),
      className: 'whitespace-normal',
    },
  ]

  const alertCols: Column<CalendarAlert>[] = [
    {
      id: 'event',
      header: t('calendar.event'),
      cell: (a) => <span title={a.event}>{alertText(lang, a.event)}</span>,
    },
    {
      id: 'level',
      header: t('calendar.level'),
      cell: (a) => (
        <ToneBadge tone={levelTone(a.level)}>
          {literalText(lang, 'level', a.level)}
        </ToneBadge>
      ),
    },
    {
      id: 'since',
      header: t('calendar.since'),
      cell: (a) => formatUs(a.since_us, lang),
    },
    {
      id: 'detail',
      header: t('audit.detail'),
      cell: (a) => {
        const note = alertNote(lang, s, a)
        return (
          <div className='space-y-0.5'>
            {a.detail ? <p>{a.detail}</p> : null}
            {note ? <p className='font-medium'>{note}</p> : null}
            {!a.detail && !note ? '—' : null}
          </div>
        )
      },
      className: 'whitespace-normal',
    },
  ]

  const overrideCols: Column<CalendarOverride>[] = [
    {
      id: 'date',
      header: t('calendar.date'),
      cell: (o) => (
        <span className='font-mono'>
          {o.date} {weekdayOf(o.date, lang)}
        </span>
      ),
    },
    {
      id: 'change',
      header: t('calendar.change'),
      cell: (o) => (
        <ToneBadge tone={o.closed ? 'warn' : 'info'}>
          {o.closed
            ? t('calendar.override.closed')
            : t('calendar.override.opened')}
        </ToneBadge>
      ),
    },
    {
      id: 'reason',
      header: t('common.reason'),
      cell: (o) => o.reason || '—',
      className: 'whitespace-normal',
    },
    { id: 'actor', header: t('common.actor'), cell: (o) => o.actor || '—' },
    {
      id: 'created',
      header: t('common.created'),
      cell: (o) => formatUs(o.created_us, lang),
    },
  ]

  const run = s.last_run
  return (
    <div className='space-y-6'>
      <Card>
        <CardHeader>
          <CardTitle>{t('calendar.summary')}</CardTitle>
        </CardHeader>
        <CardContent>
          <KeyValues
            items={[
              [
                t('calendar.version'),
                <span className='font-mono'>{s.calendar_version}</span>,
              ],
              [t('calendar.appliedAt'), formatUs(s.version_applied_us, lang)],
              [t('calendar.asOf'), formatUs(s.as_of_us, lang)],
              [
                t('calendar.sha256'),
                <span className='font-mono text-xs' title={s.sha256}>
                  {shortHash(s.sha256)}
                </span>,
              ],
              [
                t('calendar.alerts'),
                <ToneBadge tone={levelTone(level)}>
                  {level
                    ? literalText(lang, 'level', level)
                    : t('calendar.noAlerts')}
                </ToneBadge>,
              ],
            ]}
          />
        </CardContent>
      </Card>

      <Section title={t('calendar.years')}>
        <SimpleTable
          columns={yearCols}
          rows={yearRows(s)}
          rowKey={(r) => String(r.year)}
        />
      </Section>

      <Section title={t('calendar.pending')}>
        <SimpleTable
          columns={pendingCols}
          rows={s.pending}
          rowKey={(p) => `${p.year}|${p.revision}`}
          empty={t('calendar.noPending')}
        />
      </Section>

      <Card>
        <CardHeader>
          <CardTitle>{t('calendar.crawl')}</CardTitle>
        </CardHeader>
        <CardContent>
          <KeyValues
            items={[
              [
                t('calendar.lastRun'),
                run ? formatUs(run.started_us, lang) : t('calendar.neverRun'),
              ],
              ...(run
                ? ([
                    [
                      t('calendar.trigger'),
                      literalText(lang, 'trigger', run.trigger),
                    ],
                    [
                      t('calendar.outcome'),
                      <ToneBadge tone={outcomeTone(run.outcome)}>
                        {literalText(lang, 'outcome', run.outcome)}
                      </ToneBadge>,
                    ],
                    [t('calendar.requests'), run.requests],
                    [t('audit.detail'), run.detail || '—'],
                  ] as [React.ReactNode, React.ReactNode][])
                : []),
              [
                t('calendar.nextRun'),
                <div>
                  <p>
                    {s.next_run_us != null
                      ? formatUs(s.next_run_us, lang)
                      : t('calendar.notScheduled')}
                  </p>
                  {s.retry ? (
                    <p className='text-amber-700 dark:text-amber-300'>
                      {t('calendar.retry', {
                        n: s.retry.attempt,
                        time: formatUs(s.retry.next_us, lang),
                      })}
                    </p>
                  ) : null}
                </div>,
              ],
            ]}
          />
        </CardContent>
      </Card>

      <Section title={t('calendar.alerts')}>
        <SimpleTable
          columns={alertCols}
          rows={s.alerts}
          rowKey={(a) => a.event}
          empty={t('calendar.noAlerts')}
        />
      </Section>

      <Section title={t('calendar.overrides')}>
        <SimpleTable
          columns={overrideCols}
          rows={s.overrides}
          rowKey={(o) => String(o.id)}
          empty={t('calendar.noOverrides')}
        />
      </Section>

      <Section title={t('calendar.upcoming')}>
        {s.upcoming_holidays.length > 0 ? (
          <div className='flex flex-wrap gap-2'>
            {s.upcoming_holidays.map((d) => (
              <ToneBadge key={d} tone='muted' className='font-mono'>
                {d} {weekdayOf(d, lang)}
              </ToneBadge>
            ))}
          </div>
        ) : (
          <p className='text-sm text-muted-foreground'>{t('common.noData')}</p>
        )}
      </Section>

      {isAdmin ? <AdminCommands status={s} actor={actor} /> : null}
    </div>
  )
}

/**
 * The admins' block: the commands of kunlun-quote's local admin interface for the current
 * status, to copy and run on the quote host. Nothing here writes.
 */
function AdminCommands({
  status,
  actor,
}: {
  status: CalendarStatus
  actor?: string
}) {
  const { t } = useT()
  const copy = (c: AdminCommand) => {
    void navigator.clipboard?.writeText(c.command).then(() =>
      toast.success(t('common.copied'), {
        description: t('calendar.adminHintBody', { command: c.command }),
      })
    )
  }
  return (
    <Card>
      <CardHeader>
        <CardTitle>{t('calendar.adminHint')}</CardTitle>
        <CardDescription>{t('calendar.adminHintDesc')}</CardDescription>
      </CardHeader>
      <CardContent className='space-y-3'>
        {adminCommands(status, actor).map((c) => (
          <div key={`${c.label}|${c.command}`} className='space-y-1'>
            <p className='text-sm text-muted-foreground'>
              {t(c.label, c.vars)}
            </p>
            <div className='flex items-start gap-2'>
              <code className='flex-1 rounded-md bg-muted px-3 py-2 font-mono text-xs break-all select-all'>
                {c.command}
              </code>
              <Button
                variant='outline'
                size='icon'
                aria-label={t('common.copy')}
                title={t('common.copy')}
                onClick={() => copy(c)}
              >
                <Copy />
              </Button>
            </div>
          </div>
        ))}
      </CardContent>
    </Card>
  )
}
