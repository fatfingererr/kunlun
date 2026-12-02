import { Loader2, RotateCw } from 'lucide-react'
import { toast } from 'sonner'
import { useT } from '@/i18n/provider'
import { errorLine } from '@/lib/errors'
import { ipc, toAppError } from '@/lib/ipc'
import { secondsUntil } from '@/lib/time'
import type { QueueEntry } from '@/lib/types'
import { useNow } from '@/hooks/use-now'
import { Button } from '@/components/ui/button'

type SubmitButtonProps = React.ComponentProps<typeof Button> & {
  /** The write is under way. */
  pending: boolean
  /** Its retry-queue entry, once it has one. */
  entry?: QueueEntry
}

/**
 * The submit button of a form whose write may be retried: while the write waits in the retry
 * queue it reads "Retrying (attempt n, m s)" with a "Stop retrying" button next to it, or
 * "Result pending confirmation" when the write may already be applied (that one cannot be
 * stopped).
 */
export function SubmitButton({
  pending,
  entry,
  children,
  disabled,
  ...props
}: SubmitButtonProps) {
  const { t, lang } = useT()
  const now = useNow(!!entry)
  let label: React.ReactNode = children
  if (pending && entry?.state === 'retrying') {
    label = t('submit.retrying', {
      n: entry.attempt,
      s: secondsUntil(entry.next_at_ms, now),
    })
  } else if (pending && entry?.state === 'in_doubt') {
    label = t('submit.inDoubt')
  } else if (pending) {
    label = t('submit.sending')
  }
  const stop = async () => {
    if (!entry) return
    try {
      await ipc.queueStop(entry.request_id)
    } catch (e) {
      toast.error(errorLine(toAppError(e), lang))
    }
  }
  return (
    <div className='flex items-center gap-2'>
      {pending && entry?.stoppable ? (
        <Button
          type='button'
          variant='ghost'
          size='sm'
          onClick={() => void stop()}
        >
          {t('pending.stop')}
        </Button>
      ) : null}
      <Button {...props} disabled={disabled || pending}>
        {pending ? (
          entry ? (
            <RotateCw className='animate-spin' />
          ) : (
            <Loader2 className='animate-spin' />
          )
        ) : null}
        {label}
      </Button>
    </div>
  )
}
