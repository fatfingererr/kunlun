import { useState } from 'react'
import { Info } from 'lucide-react'
import { useT } from '@/i18n/provider'
import {
  LIST_STATES,
  announcementText,
  codeText,
  listParams,
  severityTone,
  stateTone,
} from '@/lib/announcements'
import { errorCode } from '@/lib/errors'
import { formatUs } from '@/lib/time'
import type {
  AnnouncementSchedule,
  AnnouncementView,
  AnnouncementWindow,
  Lang,
} from '@/lib/types'
import { useManagerList } from '@/hooks/use-manager'
import { Alert, AlertTitle } from '@/components/ui/alert'
import { Input } from '@/components/ui/input'
import {
  Sheet,
  SheetContent,
  SheetDescription,
  SheetHeader,
  SheetTitle,
} from '@/components/ui/sheet'
import { ToneBadge } from '@/components/badges'
import { JsonBlock, KeyValues, OptionSelect } from '@/components/fields'
import { PageShell } from '@/components/layout/page-shell'
import { SimpleTable, type Column } from '@/components/simple-table'

type T = ReturnType<typeof useT>['t']

/**
 * The system announcements page (系统公告), read only and the same for every role: the
 * announcements kunlun-system keeps (also those that ended or expired, for
 * `[announcements] keep_days`), newest first, filtered by state and creation date, with every
 * detail of one in a side sheet. Announcements are sent and ended only on the system service's
 * host.
 */
export function Announcements() {
  const { t } = useT()
  const [state, setState] = useState('')
  const [from, setFrom] = useState('')
  const [to, setTo] = useState('')
  const [open, setOpen] = useState<AnnouncementView | null>(null)
  const list = useManagerList<AnnouncementView>(
    'announcement.list',
    listParams({ state, from, to })
  )

  return (
    <PageShell title={t('announce.title')} desc={t('announce.desc')}>
      <div className='mb-3 flex flex-wrap gap-2'>
        <OptionSelect
          value={state}
          onChange={setState}
          allLabel={t('common.all')}
          placeholder={t('common.state')}
          options={LIST_STATES.map((s) => ({
            value: s,
            label: t(`announce.state.${s}` as const),
          }))}
          className='w-auto'
        />
        <Input
          type='date'
          value={from}
          onChange={(e) => setFrom(e.target.value)}
          className='h-9 w-40'
          aria-label={t('common.fromDate')}
        />
        <Input
          type='date'
          value={to}
          onChange={(e) => setTo(e.target.value)}
          className='h-9 w-40'
          aria-label={t('common.toDate')}
        />
      </div>
      <AnnouncementTable
        rows={list.rows}
        loading={list.isLoading}
        error={list.error}
        hasMore={list.hasNextPage}
        loadingMore={list.isFetchingNextPage}
        onLoadMore={() => void list.fetchNextPage()}
        onOpen={setOpen}
      />
      <Sheet open={!!open} onOpenChange={(o) => !o && setOpen(null)}>
        <SheetContent className='w-full overflow-y-auto sm:max-w-2xl'>
          <SheetHeader>
            <SheetTitle>
              {open ? `#${open.id} ${codeText(open.code)}` : ''}
            </SheetTitle>
            <SheetDescription className='font-mono text-xs'>
              {open?.slug}
            </SheetDescription>
          </SheetHeader>
          {open ? (
            <div className='px-4 pb-8'>
              <AnnouncementDetail a={open} />
            </div>
          ) : null}
        </SheetContent>
      </Sheet>
    </PageShell>
  )
}

/** A window as `start – end`, or the start and 即时 for an instant announcement. */
function windowText(
  w: AnnouncementWindow | null | undefined,
  lang: Lang,
  t: T
): string {
  if (!w) return '—'
  const start = formatUs(w.start_us, lang)
  return w.end_us == null
    ? `${start} · ${t('announce.instant')}`
    : `${start} – ${formatUs(w.end_us, lang)}`
}

/** The time rule in words. */
function scheduleText(s: AnnouncementSchedule, lang: Lang, t: T): string {
  if (s.kind === 'once') {
    return s.end_us == null
      ? `${t('announce.instant')} · ${formatUs(s.start_us, lang)}`
      : `${t('announce.once')} · ${formatUs(s.start_us, lang)} – ${formatUs(s.end_us, lang)}`
  }
  const vars = {
    at: s.at,
    minutes: s.minutes,
    from: s.from,
    to: s.to,
    days: t(`announce.days.${s.days}` as const),
  }
  return s.minutes > 0
    ? t('announce.daily', vars)
    : t('announce.dailyInstant', vars)
}

/**
 * The list of the page: the announcements loaded so far with "Load more" while the server has
 * more, or a notice when the system service does not have announcements turned on (E4004).
 */
export function AnnouncementTable({
  rows,
  loading,
  error,
  hasMore,
  loadingMore,
  onLoadMore,
  onOpen,
}: {
  rows: AnnouncementView[]
  loading?: boolean
  error?: unknown
  hasMore?: boolean
  loadingMore?: boolean
  onLoadMore?: () => void
  onOpen?: (a: AnnouncementView) => void
}) {
  const { t, lang } = useT()
  if (errorCode(error) === 4004) {
    return (
      <Alert data-not-served=''>
        <Info />
        <AlertTitle className='line-clamp-none'>
          {t('announce.notServed')}
        </AlertTitle>
      </Alert>
    )
  }
  const columns: Column<AnnouncementView>[] = [
    {
      id: 'id',
      header: t('announce.col.id'),
      cell: (r) => <span className='font-mono'>#{r.id}</span>,
    },
    {
      id: 'window',
      header: t('announce.col.window'),
      cell: (r) => windowText(r.window, lang, t),
    },
    {
      id: 'code',
      header: t('announce.col.code'),
      cell: (r) => (
        <span title={r.slug}>
          <span className='font-mono'>{codeText(r.code)}</span>{' '}
          <span className='text-xs text-muted-foreground'>{r.slug}</span>
        </span>
      ),
    },
    {
      id: 'category',
      header: t('announce.col.category'),
      cell: (r) => t(`announce.cat.${r.category}` as const),
    },
    {
      id: 'severity',
      header: t('announce.col.severity'),
      cell: (r) => (
        <ToneBadge tone={severityTone(r.severity)}>
          {t(`announce.sev.${r.severity}` as const)}
        </ToneBadge>
      ),
    },
    {
      id: 'audience',
      header: t('announce.col.audience'),
      cell: (r) => t(`announce.audience.${r.audience}` as const),
    },
    {
      id: 'state',
      header: t('common.state'),
      cell: (r) => (
        <ToneBadge tone={stateTone(r.state)}>
          {t(`announce.state.${r.state}` as const)}
        </ToneBadge>
      ),
    },
    {
      id: 'text',
      header: t('announce.col.text'),
      cell: (r) => {
        const text = announcementText(r, lang)
        return (
          <span className='block max-w-md truncate' title={text}>
            {text}
          </span>
        )
      },
    },
    {
      id: 'by',
      header: t('announce.col.createdBy'),
      cell: (r) => <span className='font-mono text-xs'>{r.created_by}</span>,
    },
  ]
  return (
    <SimpleTable
      columns={columns}
      rows={rows}
      rowKey={(r) => String(r.id)}
      loading={loading}
      error={error}
      onRowClick={onOpen}
      hasMore={hasMore}
      loadingMore={loadingMore}
      onLoadMore={onLoadMore}
    />
  )
}

/** Every detail of one announcement: its code, rule, window, sender, end and both texts. */
export function AnnouncementDetail({ a }: { a: AnnouncementView }) {
  const { t, lang } = useT()
  const endReason =
    a.end_reason === 'restart'
      ? t('announce.endReason.restart')
      : (a.end_reason ?? null)
  const params = a.params && Object.keys(a.params).length > 0 ? a.params : null
  return (
    <div className='space-y-4'>
      <KeyValues
        items={[
          [
            t('announce.col.id'),
            <span key='i' className='font-mono'>
              #{a.id}
            </span>,
          ],
          [t('announce.rev'), a.rev],
          [
            t('announce.col.code'),
            <span key='c' className='font-mono'>
              {codeText(a.code)} {a.slug}
            </span>,
          ],
          [
            t('announce.col.category'),
            t(`announce.cat.${a.category}` as const),
          ],
          [
            t('announce.col.severity'),
            <ToneBadge key='s' tone={severityTone(a.severity)}>
              {t(`announce.sev.${a.severity}` as const)}
            </ToneBadge>,
          ],
          [
            t('announce.col.audience'),
            t(`announce.audience.${a.audience}` as const),
          ],
          [
            t('common.state'),
            <ToneBadge key='st' tone={stateTone(a.state)}>
              {t(`announce.state.${a.state}` as const)}
            </ToneBadge>,
          ],
          [t('announce.schedule'), scheduleText(a.schedule, lang, t)],
          [t('announce.col.window'), windowText(a.window, lang, t)],
          ...(a.window?.occ
            ? ([[t('announce.occ'), a.window.occ]] as [
                React.ReactNode,
                React.ReactNode,
              ][])
            : []),
          [
            t('announce.untilRestart'),
            a.until_restart ? t('common.yes') : t('common.no'),
          ],
          [t('common.created'), formatUs(a.created_us, lang)],
          [
            t('announce.col.createdBy'),
            <span key='b' className='font-mono text-xs'>
              {a.created_by}
            </span>,
          ],
          ...(a.ended_us != null
            ? ([
                [t('announce.endedAt'), formatUs(a.ended_us, lang)],
                [t('announce.endReason'), endReason ?? '—'],
                [
                  t('announce.endedBy'),
                  <span key='e' className='font-mono text-xs'>
                    {a.ended_by ?? '—'}
                  </span>,
                ],
              ] as [React.ReactNode, React.ReactNode][])
            : []),
        ]}
      />
      {(['zh-CN', 'en'] as const).map((l) => (
        <section key={l}>
          <h4 className='mb-1 font-medium'>
            {t(`announce.text.${l}` as const)}
          </h4>
          <p
            className='rounded-md bg-muted p-3 text-sm whitespace-pre-line'
            data-lang={l}
          >
            {a.texts?.[l]?.trim() || '—'}
          </p>
        </section>
      ))}
      {params ? (
        <section>
          <h4 className='mb-1 font-medium'>{t('announce.params')}</h4>
          <JsonBlock value={params} />
        </section>
      ) : null}
    </div>
  )
}
