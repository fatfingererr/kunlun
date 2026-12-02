import { useMemo, useState } from 'react'
import { Loader2, RefreshCw } from 'lucide-react'
import { useT } from '@/i18n/provider'
import { errorCode } from '@/lib/errors'
import {
  BOARD_NAMES,
  boardCountsText,
  boardName,
  formatInstrumentPrice,
  instrumentLabel,
  instrumentText,
  limitSourceName,
  nextReadAt,
  readyDays,
  retryIntervalMs,
  searchInstruments,
  shanghaiDayNumber,
  statusName,
  todayStatus,
  type InstrumentSet,
} from '@/lib/instruments'
import { formatDecimal, formatQty } from '@/lib/money'
import { formatDay, formatMonthDayTimeUs, formatMs, formatUs } from '@/lib/time'
import type {
  InstrumentDay,
  InstrumentDayStatus,
  InstrumentView,
} from '@/lib/types'
import { cn } from '@/lib/utils'
import {
  isIncompleteRead,
  useInstrumentDays,
  useInstrumentSet,
} from '@/hooks/use-instruments'
import { useNow } from '@/hooks/use-now'
import { Alert, AlertDescription } from '@/components/ui/alert'
import { Button } from '@/components/ui/button'
import { Card, CardContent, CardHeader, CardTitle } from '@/components/ui/card'
import { Input } from '@/components/ui/input'
import { ErrorAlert } from '@/components/error-alert'
import { KeyValues, OptionSelect } from '@/components/fields'
import { PageShell } from '@/components/layout/page-shell'
import { SimpleTable, type Column } from '@/components/simple-table'
import { DayStatusBadge, InstrumentBadges, TodayBadge } from './parts'

/** Rows the instrument table shows at first and adds with every "Load more". */
const PAGE_ROWS = 100

/**
 * The read-only instrument master page (商品档), for admins and managers: today's state, the
 * stored days with their counts and errors, and the instruments of a ready day (the newest by
 * default), searchable by code prefix or name. 「重新读取」 asks kunlun-system again; a new fetch
 * from the data sources is started only on the quote host.
 */
export function InstrumentMaster() {
  const { t, lang } = useT()
  const days = useInstrumentDays()
  const head = days.data
  const ready = readyDays(head?.days)
  const [picked, setPicked] = useState<number | null>(null)
  const selected =
    ready.find((d) => d.trading_day === picked) ?? ready[0] ?? null
  const set = useInstrumentSet(selected?.trading_day, selected?.rev)
  // A read is retried before it fails; the page reports the first failed attempt already.
  const failure = days.error ?? days.failureReason
  const notServed = errorCode(failure) === 4004

  const reload = () => {
    void days.refetch()
    if (selected) void set.refetch()
  }

  return (
    <PageShell
      title={t('instrument.title')}
      desc={t('instrument.desc')}
      actions={
        <Button variant='outline' onClick={reload}>
          <RefreshCw
            className={cn(
              (days.isFetching || set.isFetching) && 'animate-spin'
            )}
          />
          {t('instrument.reload')}
        </Button>
      }
    >
      {failure ? (
        <div className='mb-4 space-y-2'>
          {notServed ? (
            <p className='text-sm font-medium text-amber-700 dark:text-amber-300'>
              {t('instrument.notServed')}
            </p>
          ) : null}
          <ErrorAlert error={failure} />
        </div>
      ) : null}
      {head ? (
        <div className='space-y-6'>
          <TodayCard
            latestDay={head.latest_day}
            latestStatus={head.latest_status ?? null}
            newest={ready[0] ?? null}
            readAtMs={days.dataUpdatedAt}
          />
          <DaysTable
            days={head.days}
            selected={selected?.trading_day ?? null}
            onPick={setPicked}
          />
          <section className='space-y-3'>
            <div className='flex flex-wrap items-center gap-2'>
              <h3 className='me-2 font-medium'>{t('instrument.rowsTitle')}</h3>
              {ready.length > 0 ? (
                <OptionSelect
                  value={String(selected?.trading_day ?? '')}
                  onChange={(v) => setPicked(Number(v))}
                  options={ready.map((d) => ({
                    value: String(d.trading_day),
                    label: t('instrument.dayOption', {
                      day: formatDay(d.trading_day),
                      rev: d.rev,
                      phase: instrumentText(lang, 'phase', d.phase),
                    }),
                  }))}
                  className='w-auto'
                />
              ) : null}
            </div>
            {selected ? (
              <InstrumentRows
                key={`${selected.trading_day}|${selected.rev}`}
                set={set.data}
                loading={set.isLoading}
                error={set.error ?? set.failureReason}
              />
            ) : (
              <p className='text-sm text-muted-foreground'>
                {t('instrument.none')}
              </p>
            )}
          </section>
        </div>
      ) : days.isLoading ? (
        <Loader2 className='mx-auto animate-spin text-muted-foreground' />
      ) : null}
    </PageShell>
  )
}

/**
 * Today's master: today's date in Asia/Shanghai and its state, the newest stored day, the day in
 * use (the newest ready one) and when the window reads again by itself. It keeps its own clock,
 * so the tables below are not drawn again every half minute.
 */
function TodayCard({
  latestDay,
  latestStatus,
  newest,
  readAtMs,
}: {
  latestDay: number
  latestStatus: InstrumentDayStatus | null
  newest: InstrumentDay | null
  readAtMs: number
}) {
  const { t, lang } = useT()
  const now = useNow(true, 30_000)
  const today = shanghaiDayNumber(now)
  const status = todayStatus(latestDay, latestStatus, today)
  const retry = retryIntervalMs(status, now)
  const oldInUse =
    !!newest &&
    newest.trading_day !== today &&
    status !== 'non_trading' &&
    status !== 'unknown'
  return (
    <Card>
      <CardHeader>
        <CardTitle>{t('instrument.summary')}</CardTitle>
      </CardHeader>
      <CardContent className='space-y-3'>
        <KeyValues
          items={[
            [
              t('instrument.todayDate'),
              <span key='d' className='font-mono'>
                {formatDay(today)}
              </span>,
            ],
            [
              t('instrument.todayState'),
              <TodayBadge key='s' status={status} />,
            ],
            [
              t('instrument.latest'),
              latestDay ? (
                <span key='l' className='flex flex-wrap items-center gap-2'>
                  <span className='font-mono'>{formatDay(latestDay)}</span>
                  {latestStatus ? (
                    <DayStatusBadge status={latestStatus} />
                  ) : null}
                </span>
              ) : (
                '—'
              ),
            ],
            [
              t('instrument.inUse'),
              newest
                ? t('instrument.inUseLine', {
                    day: formatDay(newest.trading_day),
                    rev: newest.rev,
                    phase: instrumentText(lang, 'phase', newest.phase),
                    rows: formatDecimal(String(newest.rows), 0),
                  })
                : t('instrument.none'),
            ],
            [
              t('instrument.autoRead'),
              retry
                ? t('instrument.retrying')
                : t('instrument.nextRead', {
                    time: formatMonthDayTimeUs(nextReadAt(now) * 1000),
                  }),
            ],
            [t('instrument.readAt'), formatMs(readAtMs, lang)],
          ]}
        />
        {oldInUse && newest ? (
          <Alert>
            <AlertDescription>
              {t('instrument.oldInUse', { day: formatDay(newest.trading_day) })}
            </AlertDescription>
          </Alert>
        ) : null}
      </CardContent>
    </Card>
  )
}

/** The stored days, newest first; a ready day lists its instruments when clicked. */
function DaysTable({
  days,
  selected,
  onPick,
}: {
  days: InstrumentDay[]
  selected: number | null
  onPick: (day: number) => void
}) {
  const { t, lang } = useT()
  const count = (n: number | null | undefined) =>
    n === null || n === undefined ? '—' : formatDecimal(String(n), 0)
  const columns: Column<InstrumentDay>[] = [
    {
      id: 'day',
      header: t('instrument.col.day'),
      cell: (d) => (
        <span
          className={cn(
            'font-mono',
            d.trading_day === selected && 'font-semibold underline'
          )}
        >
          {formatDay(d.trading_day)}
        </span>
      ),
    },
    {
      id: 'status',
      header: t('instrument.col.status'),
      cell: (d) => <DayStatusBadge status={d.status} />,
    },
    {
      id: 'rev',
      header: t('instrument.col.rev'),
      cell: (d) =>
        d.rev > 0 ? <span className='font-mono'>r{d.rev}</span> : '—',
    },
    {
      id: 'phase',
      header: t('instrument.col.phase'),
      cell: (d) => instrumentText(lang, 'phase', d.phase),
    },
    {
      id: 'rows',
      header: t('instrument.col.rows'),
      cell: (d) => count(d.rows),
      className: 'text-end font-mono',
    },
    {
      id: 'boards',
      header: t('instrument.col.boards'),
      cell: (d) => (
        <span className='text-xs'>{boardCountsText(lang, d.board_counts)}</span>
      ),
      className: 'min-w-56 whitespace-normal',
    },
    {
      id: 'computed',
      header: t('instrument.col.computed'),
      cell: (d) => count(d.limit_computed),
      className: 'text-end font-mono',
    },
    {
      id: 'mismatch',
      header: t('instrument.col.mismatch'),
      cell: (d) => count(d.mismatch),
      className: 'text-end font-mono',
    },
    {
      id: 'outside',
      header: t('instrument.col.outsideGb'),
      cell: (d) => count(d.name_outside_gb2312),
      className: 'text-end font-mono',
    },
    {
      id: 'attempts',
      header: t('instrument.col.attempts'),
      cell: (d) => count(d.attempts),
      className: 'text-end font-mono',
    },
    {
      id: 'source',
      header: t('instrument.col.source'),
      cell: (d) => instrumentText(lang, 'source', d.source),
    },
    {
      id: 'published',
      header: t('instrument.col.published'),
      cell: (d) => formatUs(d.published_us, lang),
    },
    {
      id: 'error',
      header: t('instrument.col.lastError'),
      cell: (d) =>
        d.last_error ? (
          <span className='text-xs break-all text-red-700 dark:text-red-300'>
            {d.last_error}
          </span>
        ) : (
          '—'
        ),
      className: 'min-w-48 whitespace-normal',
    },
  ]
  return (
    <section className='space-y-2'>
      <div>
        <h3 className='font-medium'>{t('instrument.days')}</h3>
        <p className='text-xs text-muted-foreground'>
          {t('instrument.daysHint')}
        </p>
      </div>
      <SimpleTable
        columns={columns}
        rows={days}
        rowKey={(d) => String(d.trading_day)}
        empty={t('instrument.noDays')}
        onRowClick={(d) => {
          if (d.status === 'ready') onPick(d.trading_day)
        }}
      />
    </section>
  )
}

/** The instruments of one ready day: search, board filter and the table, shown page by page. */
function InstrumentRows({
  set,
  loading,
  error,
}: {
  set: InstrumentSet | undefined
  loading: boolean
  error: unknown
}) {
  const { t, lang } = useT()
  const [search, setSearch] = useState('')
  const [board, setBoard] = useState('')
  const [shown, setShown] = useState(PAGE_ROWS)
  const items = useMemo(() => set?.items ?? [], [set])
  const matched = useMemo(() => {
    const found = searchInstruments(items, search)
    return board ? found.filter((r) => boardName(r.board) === board) : found
  }, [items, search, board])
  const boards = BOARD_NAMES.filter((b) =>
    items.some((r) => boardName(r.board) === b)
  )
  const scale = set?.px_scale ?? 2
  const price = (v: string | null | undefined) =>
    formatInstrumentPrice(v, scale)

  const columns: Column<InstrumentView>[] = [
    {
      id: 'instrument',
      header: t('common.instrument'),
      cell: (r) => (
        <span className='font-medium'>{instrumentLabel(r.symbol, r.name)}</span>
      ),
    },
    {
      id: 'board',
      header: t('instrument.col.board'),
      cell: (r) => instrumentText(lang, 'board', boardName(r.board)),
    },
    {
      id: 'status',
      header: t('instrument.col.status'),
      cell: (r) => instrumentText(lang, 'status', statusName(r.status)),
    },
    {
      id: 'flags',
      header: t('instrument.col.flags'),
      cell: (r) => <InstrumentBadges item={r} withStatus={false} />,
    },
    {
      id: 'prev',
      header: t('instrument.col.prevClose'),
      cell: (r) => price(r.prev_close),
      className: 'text-end font-mono',
    },
    {
      id: 'up',
      header: t('instrument.col.limitUp'),
      cell: (r) => price(r.limit_up),
      className: 'text-end font-mono',
    },
    {
      id: 'down',
      header: t('instrument.col.limitDown'),
      cell: (r) => price(r.limit_down),
      className: 'text-end font-mono',
    },
    {
      id: 'pct',
      header: t('instrument.col.limitPct'),
      cell: (r) => (r.limit_pct ? `${r.limit_pct}%` : '—'),
      className: 'text-end',
    },
    {
      id: 'source',
      header: t('instrument.col.limitSource'),
      cell: (r) =>
        instrumentText(lang, 'limitSource', limitSourceName(r.limit_source)),
    },
    {
      id: 'size',
      header: t('instrument.col.orderSize'),
      cell: (r) => `${formatQty(r.min_qty)} / ${formatQty(r.qty_step)}`,
      className: 'text-end font-mono',
    },
    {
      id: 'listed',
      header: t('instrument.col.listDate'),
      cell: (r) => formatDay(r.list_date),
      className: 'font-mono',
    },
    {
      id: 'total',
      header: t('instrument.col.totalShares'),
      cell: (r) => formatQty(r.total_shares),
      className: 'text-end font-mono',
    },
    {
      id: 'float',
      header: t('instrument.col.floatShares'),
      cell: (r) => formatQty(r.float_shares),
      className: 'text-end font-mono',
    },
    {
      id: 'industry',
      header: t('instrument.col.industry'),
      cell: (r) => r.industry || '—',
    },
  ]

  return (
    <div className='space-y-3'>
      {set ? (
        <p className='text-sm text-muted-foreground'>
          {[
            t('instrument.dayOption', {
              day: formatDay(set.trading_day),
              rev: set.rev,
              phase: instrumentText(lang, 'phase', set.phase),
            }),
            set.published_us
              ? t('instrument.publishedAt', {
                  time: formatUs(set.published_us, lang),
                })
              : null,
          ]
            .filter(Boolean)
            .join(' · ')}
        </p>
      ) : null}
      {isIncompleteRead(error) ? (
        <p className='text-sm text-amber-700 dark:text-amber-300'>
          {t('instrument.incomplete')}
        </p>
      ) : null}
      {set?.end === 'not_found' ? (
        <p className='text-sm text-amber-700 dark:text-amber-300'>
          {t('instrument.notFound')}
        </p>
      ) : null}
      <div className='flex flex-wrap items-center gap-2'>
        <Input
          value={search}
          onChange={(e) => {
            setSearch(e.target.value)
            setShown(PAGE_ROWS)
          }}
          placeholder={t('instrument.searchHint')}
          className='h-9 w-56'
        />
        <OptionSelect
          value={board}
          onChange={(v) => {
            setBoard(v)
            setShown(PAGE_ROWS)
          }}
          allLabel={`${t('instrument.col.board')}: ${t('common.all')}`}
          options={boards.map((b) => ({
            value: b,
            label: instrumentText(lang, 'board', b),
          }))}
        />
        {set ? (
          <span className='ms-auto text-xs text-muted-foreground'>
            {t('instrument.matched', {
              shown: formatDecimal(String(Math.min(shown, matched.length)), 0),
              matched: formatDecimal(String(matched.length), 0),
              total: formatDecimal(String(set.total), 0),
            })}
          </span>
        ) : null}
      </div>
      <SimpleTable
        columns={columns}
        rows={matched.slice(0, shown)}
        rowKey={(r) => r.symbol}
        loading={loading}
        error={isIncompleteRead(error) ? null : error}
        empty={t('instrument.noMatch')}
        hasMore={matched.length > shown}
        onLoadMore={() => setShown((n) => n + PAGE_ROWS)}
        className='[&_td]:py-1.5'
      />
      <p className='text-xs text-muted-foreground'>
        {t('instrument.rowsHint')}
      </p>
    </div>
  )
}
