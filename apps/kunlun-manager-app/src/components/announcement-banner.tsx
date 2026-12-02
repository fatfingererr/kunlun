import { Megaphone, X } from 'lucide-react'
import { useT } from '@/i18n/provider'
import { dismissAnnouncement, useAnnouncements } from '@/stores/announcements'
import {
  BANNER_MAX,
  announcementKey,
  announcementText,
  bannerItems,
  codeText,
  formatUntil,
  severityRank,
  type HeldAnnouncement,
} from '@/lib/announcements'
import { cn } from '@/lib/utils'
import { useNow } from '@/hooks/use-now'
import { Alert, AlertDescription, AlertTitle } from '@/components/ui/alert'

/**
 * The system announcements in force of severity `warning` and above, on top of every page: an
 * announcement with a window until its end, an instant one until it is closed. Closing hides it
 * for the session.
 */
export function AnnouncementBanner() {
  const held = useAnnouncements((s) => s.held)
  const dismissed = useAnnouncements((s) => s.dismissed)
  const now = useNow(Object.keys(held).length > 0, 5_000)
  return (
    <AnnouncementBannerView
      items={bannerItems(held, now, dismissed)}
      nowMs={now}
      onDismiss={dismissAnnouncement}
    />
  )
}

/**
 * The banners of `items` (already in order): at most `max` (`critical` in red, the others in
 * amber), then how many more there are. Each shows the text in the window's language, its
 * category, severity, code and the end of its window.
 */
export function AnnouncementBannerView({
  items,
  nowMs,
  onDismiss,
  max = BANNER_MAX,
}: {
  items: HeldAnnouncement[]
  nowMs: number
  onDismiss: (key: string) => void
  max?: number
}) {
  const { t, lang } = useT()
  if (items.length === 0) return null
  const shown = items.slice(0, max)
  const more = items.length - shown.length
  return (
    <div className='mb-4 space-y-2'>
      {shown.map((a) => {
        const key = announcementKey(a)
        const critical = severityRank(a.sev) >= 2
        const meta = [
          t(`announce.cat.${a.cat}` as const),
          t(`announce.sev.${a.sev}` as const),
          codeText(a.code),
        ]
        if (a.end_ms != null) {
          meta.push(t('announce.until', { time: formatUntil(a.end_ms, nowMs) }))
        }
        return (
          <Alert
            key={key}
            data-announcement={key}
            variant={critical ? 'destructive' : 'default'}
            className={cn(
              'pe-10',
              !critical &&
                'border-amber-500/50 text-amber-800 dark:text-amber-200'
            )}
          >
            <Megaphone />
            <AlertTitle className='line-clamp-none whitespace-pre-line'>
              {announcementText(a, lang)}
            </AlertTitle>
            <AlertDescription>
              <p>{meta.join(' · ')}</p>
            </AlertDescription>
            <button
              type='button'
              onClick={() => onDismiss(key)}
              aria-label={t('common.close')}
              title={t('common.close')}
              className='absolute end-2 top-2 rounded-sm p-1 opacity-70 transition-opacity hover:opacity-100 focus-visible:ring-2 focus-visible:ring-ring focus-visible:outline-none'
            >
              <X className='size-4' />
            </button>
          </Alert>
        )
      })}
      {more > 0 ? (
        <p className='text-xs text-muted-foreground'>
          {t('announce.more', { n: more })}
        </p>
      ) : null}
    </div>
  )
}
