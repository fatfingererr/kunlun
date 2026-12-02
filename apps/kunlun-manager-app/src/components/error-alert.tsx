import { AlertCircle, RefreshCw } from 'lucide-react'
import { useT } from '@/i18n/provider'
import { describeError } from '@/lib/errors'
import { toAppError } from '@/lib/ipc'
import { Alert, AlertDescription, AlertTitle } from '@/components/ui/alert'

/** An error of a command, described from the error-code dictionary. */
export function ErrorAlert({
  error,
  className,
}: {
  error: unknown
  className?: string
}) {
  const { lang, t } = useT()
  if (!error) return null
  const d = describeError(toAppError(error), lang)
  return (
    <Alert variant='destructive' className={className}>
      {d.retriable ? <RefreshCw /> : <AlertCircle />}
      <AlertTitle>
        {d.title}
        {d.code ? (
          <span className='ms-2 font-mono text-xs'>{d.code}</span>
        ) : null}
      </AlertTitle>
      <AlertDescription>
        {d.reason ? <p>{d.reason}</p> : null}
        {d.hint ? (
          <p>{d.hint}</p>
        ) : d.retriable ? (
          <p>{t('errors.retryHint')}</p>
        ) : null}
        {d.detail && d.detail !== d.title ? (
          <p className='font-mono text-xs opacity-80'>{d.detail}</p>
        ) : null}
      </AlertDescription>
    </Alert>
  )
}
