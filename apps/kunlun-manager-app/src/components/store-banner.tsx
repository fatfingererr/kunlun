import { AlertTriangle, PlugZap, ShieldAlert } from 'lucide-react'
import { useT } from '@/i18n/provider'
import { useSession } from '@/stores/session'
import { Alert, AlertDescription, AlertTitle } from '@/components/ui/alert'

/**
 * The connection and store warnings shown on top of every page: reconnecting, sign-in needed,
 * and every store mode other than normal (with the data service's restarts reported by the
 * launcher).
 */
export function StoreBanner() {
  const { t } = useT()
  const conn = useSession((s) => s.conn)
  const reconnect = useSession((s) => s.reconnect)
  const mode = useSession((s) => s.storeMode)
  const role = useSession((s) => s.login?.session.user.role)

  const items: React.ReactNode[] = []
  if (conn?.kind === 'reconnecting') {
    items.push(
      <Alert
        key='conn'
        className='border-amber-500/50 text-amber-800 dark:text-amber-200'
      >
        <PlugZap />
        <AlertTitle>
          {reconnect
            ? t('banner.reconnecting', { n: reconnect.attempt })
            : t('banner.reconnectingSoon')}
        </AlertTitle>
      </Alert>
    )
  } else if (conn?.kind === 'login_required') {
    items.push(
      <Alert key='conn' variant='destructive'>
        <PlugZap />
        <AlertTitle>{t('banner.loginRequired')}</AlertTitle>
      </Alert>
    )
  }
  if (mode && mode.mode !== 'normal') {
    const lines: string[] = [t(`banner.${mode.mode}`)]
    if (mode.launcher_gave_up) lines.push(t('banner.gaveUp'))
    else if (mode.data_restarts > 0)
      lines.push(t('banner.restarting', { n: mode.data_restarts }))
    if (
      role === 'admin' &&
      (mode.mode === 'data_unavailable' ||
        mode.mode === 'in_doubt' ||
        mode.mode === 'data_starting')
    ) {
      lines.push(t('banner.emergencyHint'))
    }
    const severe =
      mode.mode === 'blocked' ||
      mode.mode === 'degraded' ||
      mode.launcher_gave_up
    items.push(
      <Alert
        key='mode'
        variant={severe ? 'destructive' : 'default'}
        className={
          severe
            ? undefined
            : 'border-amber-500/50 text-amber-800 dark:text-amber-200'
        }
      >
        {severe ? <ShieldAlert /> : <AlertTriangle />}
        <AlertTitle>{t(`mode.${mode.mode}`)}</AlertTitle>
        <AlertDescription>
          {lines.map((l) => (
            <p key={l}>{l}</p>
          ))}
        </AlertDescription>
      </Alert>
    )
  } else if (mode?.launcher_gave_up || (mode && mode.data_restarts > 0)) {
    items.push(
      <Alert
        key='launcher'
        className='border-amber-500/50 text-amber-800 dark:text-amber-200'
      >
        <AlertTriangle />
        <AlertTitle>
          {mode.launcher_gave_up
            ? t('banner.gaveUp')
            : t('banner.restarting', { n: mode.data_restarts })}
        </AlertTitle>
      </Alert>
    )
  }
  if (items.length === 0) return null
  return <div className='mb-4 space-y-2'>{items}</div>
}
