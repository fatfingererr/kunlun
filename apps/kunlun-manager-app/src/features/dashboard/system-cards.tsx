import { Link } from '@tanstack/react-router'
import { useT } from '@/i18n/provider'
import { useSession } from '@/stores/session'
import {
  highestAlertLevel,
  levelTone,
  literalText,
  watchedYearLine,
} from '@/lib/calendar'
import { errorLine } from '@/lib/errors'
import { formatUs } from '@/lib/time'
import type {
  CalendarStatus,
  DirectoryStatus,
  StoreStatusView,
} from '@/lib/types'
import { useManagerQuery } from '@/hooks/use-manager'
import { Button } from '@/components/ui/button'
import {
  Card,
  CardContent,
  CardDescription,
  CardHeader,
  CardTitle,
} from '@/components/ui/card'
import { StoreModeBadge, ToneBadge } from '@/components/badges'

/**
 * The admin's system overview: the store, the daily publication, the pending requests, the
 * trading calendar.
 */
export function SystemCards() {
  return (
    <div className='grid gap-4 md:grid-cols-4'>
      <StoreCard />
      <PublicationCard />
      <PendingCard />
      <CalendarCard />
    </div>
  )
}

function StoreCard() {
  const { t, lang } = useT()
  const mode = useSession((s) => s.storeMode)
  const store = useManagerQuery<StoreStatusView>('store.status')
  const dataChild = store.data?.launcher.find((c) => c.name === 'data')
  return (
    <Card>
      <CardHeader className='pb-2'>
        <CardDescription>{t('dashboard.store')}</CardDescription>
        <CardTitle className='flex items-center gap-2 text-base'>
          <StoreModeBadge mode={mode?.mode} />
          {store.data?.data ? (
            <ToneBadge tone='muted'>
              {t(`store.dataMode.${store.data.data.mode}`)}
            </ToneBadge>
          ) : null}
        </CardTitle>
      </CardHeader>
      <CardContent className='text-sm text-muted-foreground'>
        {mode ? formatUs(mode.since_us, lang) : '—'}
        {dataChild
          ? ` · ${t('store.data')} ${t(`store.child.${dataChild.state}`)}`
          : ''}
        <div className='mt-2'>
          <Button asChild variant='link' className='h-auto p-0'>
            <Link to='/settings/store'>{t('nav.store')}</Link>
          </Button>
        </div>
      </CardContent>
    </Card>
  )
}

function PublicationCard() {
  const { t, lang } = useT()
  const directory = useManagerQuery<DirectoryStatus>('directory.status')
  return (
    <Card>
      <CardHeader className='pb-2'>
        <CardDescription>{t('dashboard.publication')}</CardDescription>
        <CardTitle className='text-base'>
          {directory.data?.generation != null
            ? t('dashboard.lastPublication', {
                g: directory.data.generation,
                time: formatUs(directory.data.published_us, lang),
              })
            : '—'}
        </CardTitle>
      </CardHeader>
      <CardContent className='text-sm text-muted-foreground'>
        <p>
          {t('dashboard.pendingChanges', {
            n: directory.data?.pending_changes ?? 0,
          })}
        </p>
        {directory.data?.next_publish_us ? (
          <p>
            {t('dashboard.nextPublication', {
              time: formatUs(directory.data.next_publish_us, lang),
            })}
          </p>
        ) : null}
      </CardContent>
    </Card>
  )
}

function PendingCard() {
  const { t } = useT()
  const pending = useSession((s) => s.queue.entries.length)
  const maxMs = useSession((s) => s.config?.retry.max_ms ?? 600_000)
  return (
    <Card>
      <CardHeader className='pb-2'>
        <CardDescription>{t('header.pending')}</CardDescription>
        <CardTitle className='text-base'>
          {t('dashboard.pendingRequests', { n: pending })}
        </CardTitle>
      </CardHeader>
      <CardContent className='text-sm text-muted-foreground'>
        {t('pending.description', { min: Math.round(maxMs / 60_000) })}
      </CardContent>
    </Card>
  )
}

/** The year to watch (next year, or this year until it is applied) and the highest alert. */
function CalendarCard() {
  const { t, lang } = useT()
  const calendar = useManagerQuery<CalendarStatus>('calendar.status')
  const s = calendar.data
  const level = s ? highestAlertLevel(s.alerts) : null
  return (
    <Card>
      <CardHeader className='pb-2'>
        <CardDescription>{t('dashboard.calendar')}</CardDescription>
        <CardTitle className='text-base'>
          {s ? watchedYearLine(lang, s) : '—'}
        </CardTitle>
      </CardHeader>
      <CardContent className='text-sm text-muted-foreground'>
        {s ? (
          <div className='flex flex-wrap items-center gap-2'>
            {level ? <span>{t('calendar.alerts')}</span> : null}
            <ToneBadge tone={levelTone(level)}>
              {level
                ? literalText(lang, 'level', level)
                : t('calendar.noAlerts')}
            </ToneBadge>
          </div>
        ) : calendar.error ? (
          <p>{errorLine(calendar.error, lang)}</p>
        ) : null}
        <div className='mt-2'>
          <Button asChild variant='link' className='h-auto p-0'>
            <Link to='/calendar'>{t('nav.calendar')}</Link>
          </Button>
        </div>
      </CardContent>
    </Card>
  )
}
