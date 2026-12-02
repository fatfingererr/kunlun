import { useState } from 'react'
import { Hourglass } from 'lucide-react'
import { toast } from 'sonner'
import { useT } from '@/i18n/provider'
import { isMessageKey } from '@/i18n/translate'
import { useSession } from '@/stores/session'
import { errorLine, reasonText } from '@/lib/errors'
import { ipc, toAppError } from '@/lib/ipc'
import { formatMs, secondsUntil } from '@/lib/time'
import type { QueueEntry } from '@/lib/types'
import { cn } from '@/lib/utils'
import { useNow } from '@/hooks/use-now'
import { useViewer } from '@/hooks/use-viewer'
import { Badge } from '@/components/ui/badge'
import { Button } from '@/components/ui/button'
import { ScrollArea } from '@/components/ui/scroll-area'
import {
  Sheet,
  SheetContent,
  SheetDescription,
  SheetHeader,
  SheetTitle,
  SheetTrigger,
} from '@/components/ui/sheet'
import { ConfirmDialog } from './confirm-dialog'

/**
 * The global "pending" badge and panel: every write of this user that kunlun-system could not
 * take yet (retrying, result pending confirmation, timed out), with its attempt, the time of the
 * next attempt and the reason. Retrying entries can be stopped; timed-out ones resubmitted with a
 * new request id or discarded. An admin always sees the badge; a manager sees it only while one
 * of its writes is pending (or the panel is open).
 */
export function PendingButton() {
  const { t } = useT()
  const [open, setOpen] = useState(false)
  const { isAdmin } = useViewer()
  const entries = useSession((s) => s.queue.entries)
  const retryMax = useSession((s) => s.config?.retry.max_ms ?? 600_000)
  const count = entries.length
  const doubtful = entries.some((e) => e.state === 'in_doubt')
  if (!isAdmin && count === 0 && !open) return null
  return (
    <Sheet open={open} onOpenChange={setOpen}>
      <SheetTrigger asChild>
        <Button variant='outline' size='sm' className='relative gap-1.5'>
          <Hourglass className='size-4' />
          <span className='hidden sm:inline'>{t('header.pending')}</span>
          {count > 0 ? (
            <Badge
              className={cn(
                'h-5 min-w-5 rounded-full px-1',
                doubtful ? 'bg-amber-500 text-white' : undefined
              )}
            >
              {count}
            </Badge>
          ) : null}
        </Button>
      </SheetTrigger>
      <SheetContent className='flex w-full flex-col sm:max-w-lg'>
        <SheetHeader>
          <SheetTitle>{t('pending.title')}</SheetTitle>
          <SheetDescription>
            {t('pending.description', { min: Math.round(retryMax / 60_000) })}
          </SheetDescription>
        </SheetHeader>
        <ScrollArea className='flex-1 px-4'>
          {count === 0 ? (
            <p className='py-8 text-center text-sm text-muted-foreground'>
              {t('pending.empty')}
            </p>
          ) : (
            <ul className='space-y-3 pb-6'>
              {entries.map((e) => (
                <PendingItem key={e.request_id} entry={e} live={open} />
              ))}
            </ul>
          )}
        </ScrollArea>
      </SheetContent>
    </Sheet>
  )
}

function PendingItem({ entry, live }: { entry: QueueEntry; live: boolean }) {
  const { t, lang } = useT()
  const now = useNow(live)
  const online = useSession((s) => s.conn?.kind === 'online')
  const [confirmResubmit, setConfirmResubmit] = useState(false)
  const opKey = `op.${entry.op}`
  const opName = isMessageKey(opKey) ? t(opKey) : entry.op
  const fail = (e: unknown) => toast.error(errorLine(toAppError(e), lang))

  let when: string
  if (entry.state === 'timed_out') when = ''
  else if (entry.next_at_ms == null) when = t('pending.sending')
  else if (!online) when = t('pending.waitingConnection')
  else when = t('pending.nextIn', { s: secondsUntil(entry.next_at_ms, now) })

  const tone =
    entry.state === 'in_doubt'
      ? 'border-amber-500/60 bg-amber-500/10'
      : entry.state === 'timed_out'
        ? 'border-red-500/50 bg-red-500/5'
        : 'border-border'

  return (
    <li className={cn('rounded-md border p-3 text-sm', tone)}>
      <div className='flex items-start justify-between gap-2'>
        <div className='min-w-0'>
          <p className='font-medium'>{opName}</p>
          {entry.target ? (
            <p className='font-mono text-xs text-muted-foreground'>
              {entry.target}
            </p>
          ) : null}
        </div>
        <Badge variant='outline' className='shrink-0'>
          {t(`pending.state.${entry.state}`)}
        </Badge>
      </div>
      <p className='mt-1.5 text-xs text-muted-foreground'>
        {t('pending.attempt', { n: entry.attempt })}
        {when ? ` · ${when}` : ''}
        {entry.reason ? ` · ${reasonText(entry.reason, lang)}` : ''}
      </p>
      <p className='text-xs text-muted-foreground'>
        {t('pending.submitted', { time: formatMs(entry.created_at_ms, lang) })}
        {' · '}
        <span className='font-mono'>{entry.request_id}</span>
      </p>
      {entry.state === 'in_doubt' ? (
        <p className='mt-1.5 text-xs text-amber-700 dark:text-amber-300'>
          {t('pending.inDoubtHint')}
        </p>
      ) : null}
      {entry.state === 'timed_out' && !entry.resumable ? (
        <p className='mt-1.5 text-xs'>{t('pending.notResumable')}</p>
      ) : null}
      {entry.last_error && entry.state === 'timed_out' ? (
        <p className='mt-1.5 text-xs'>
          {errorLine(
            {
              kind: 'server',
              message: entry.last_error.message ?? '',
              retriable: false,
              error: entry.last_error,
            },
            lang
          )}
        </p>
      ) : null}
      <div className='mt-2 flex flex-wrap justify-end gap-2'>
        {entry.stoppable ? (
          <Button
            size='sm'
            variant='outline'
            onClick={() => ipc.queueStop(entry.request_id).catch(fail)}
          >
            {t('pending.stop')}
          </Button>
        ) : null}
        {entry.state === 'timed_out' ? (
          <>
            {entry.resumable ? (
              <Button
                size='sm'
                variant='outline'
                onClick={() => setConfirmResubmit(true)}
              >
                {t('pending.resubmit')}
              </Button>
            ) : null}
            <Button
              size='sm'
              variant='ghost'
              onClick={() => ipc.queueDiscard(entry.request_id).catch(fail)}
            >
              {t('pending.discard')}
            </Button>
          </>
        ) : null}
      </div>
      <ConfirmDialog
        open={confirmResubmit}
        onOpenChange={setConfirmResubmit}
        title={t('pending.resubmit')}
        desc={t('pending.resubmitConfirm')}
        handleConfirm={() => {
          setConfirmResubmit(false)
          ipc
            .queueResubmit(entry.request_id)
            .then(() => toast.success(t('pending.doneToast', { op: opName })))
            .catch(fail)
        }}
      />
    </li>
  )
}
