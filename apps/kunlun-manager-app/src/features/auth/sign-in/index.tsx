import { useCallback, useEffect, useRef, useState } from 'react'
import { useNavigate, useSearch } from '@tanstack/react-router'
import { TriangleAlert } from 'lucide-react'
import { useT } from '@/i18n/provider'
import { handlePush, useSession } from '@/stores/session'
import { inShell, ipc } from '@/lib/ipc'
import { cooldownSeconds, cooldownUntil, loginArgs } from '@/lib/sign-in'
import type { AppError } from '@/lib/types'
import { useNow } from '@/hooks/use-now'
import { Alert, AlertDescription, AlertTitle } from '@/components/ui/alert'
import { Card, CardContent, CardHeader, CardTitle } from '@/components/ui/card'
import { AuthLayout } from '../auth-layout'
import { restoreKeptQueue } from '../restore-queue'
import { SignInForm } from './sign-in-form'

export function SignIn() {
  const { t } = useT()
  const navigate = useNavigate()
  const { redirect } = useSearch({ from: '/(auth)/sign-in' })
  const config = useSession((s) => s.config)
  const closedReason = useSession((s) => s.closedReason)
  const shell = inShell()

  const [username, setUsername] = useState(config?.default_user ?? '')
  const [password, setPassword] = useState('')
  const [busy, setBusy] = useState(false)
  const [attempted, setAttempted] = useState(false)
  const [error, setError] = useState<AppError | null>(null)
  const [retryAt, setRetryAt] = useState<number | null>(null)
  const [cooldownAt, setCooldownAt] = useState<number | null>(null)
  const now = useNow(retryAt !== null || cooldownAt !== null)
  const submitting = useRef(false)
  const cooldownLeft = cooldownSeconds(cooldownAt, now)

  const signIn = useCallback(async () => {
    if (submitting.current) return
    submitting.current = true
    setBusy(true)
    setAttempted(true)
    setError(null)
    setRetryAt(null)
    try {
      const view = await ipc.login(loginArgs(username, password), handlePush)
      useSession.getState().setLogin(view)
      setPassword('')
      if (view.session.user.must_change_password) {
        void navigate({ to: '/change-password', replace: true })
        return
      }
      await restoreKeptQueue(view)
      void navigate({
        to: redirect && redirect.startsWith('/') ? redirect : '/',
        replace: true,
      })
    } catch (e) {
      const err = e as AppError
      setError(err)
      // After a TLS error the shell holds sign-in back for a while; the button counts down.
      setCooldownAt(cooldownUntil(err))
      // A kunlun-system that has not loaded its state yet answers E6100 `degraded`: sign in
      // again after the suggested wait (10 s) until it is ready or the user stops.
      if (err.error?.code === 6100 && err.error.reason === 'degraded') {
        setRetryAt(Date.now() + (err.error.retry_after_ms ?? 10_000))
      }
    } finally {
      submitting.current = false
      setBusy(false)
    }
  }, [username, password, navigate, redirect])

  useEffect(() => {
    if (retryAt === null) return
    const id = setTimeout(
      () => void signIn(),
      Math.max(0, retryAt - Date.now())
    )
    return () => clearTimeout(id)
  }, [retryAt, signIn])

  useEffect(() => {
    if (cooldownAt === null) return
    const id = setTimeout(
      () => setCooldownAt(null),
      Math.max(0, cooldownAt - Date.now())
    )
    return () => clearTimeout(id)
  }, [cooldownAt])

  const lockedMin =
    error?.error?.code === 2200 &&
    error.error.reason === 'locked' &&
    error.error.retry_after_ms
      ? Math.ceil(error.error.retry_after_ms / 60_000)
      : null

  return (
    <AuthLayout>
      <Card className='gap-4'>
        <CardHeader>
          <CardTitle className='text-center text-lg tracking-tight'>
            {t('auth.signIn')}
          </CardTitle>
        </CardHeader>
        <CardContent>
          {!shell ? (
            <Alert variant='destructive' className='mb-4'>
              <TriangleAlert />
              <AlertTitle>{t('auth.outsideShell')}</AlertTitle>
            </Alert>
          ) : null}
          {closedReason ? (
            <Alert className='mb-4'>
              <TriangleAlert />
              <AlertTitle>{t('banner.closed')}</AlertTitle>
              <AlertDescription>{closedReason}</AlertDescription>
            </Alert>
          ) : null}
          <SignInForm
            shell={shell}
            config={config}
            username={username}
            password={password}
            onUsername={setUsername}
            onPassword={setPassword}
            busy={busy}
            attempted={attempted}
            error={error}
            cooldownLeft={cooldownLeft}
            lockedMin={lockedMin}
            degradedLeft={
              retryAt !== null
                ? Math.max(0, Math.ceil((retryAt - now) / 1000))
                : null
            }
            onStopRetry={() => setRetryAt(null)}
            onSubmit={() => void signIn()}
          />
          {config && config.notes.length > 0 ? (
            <details className='mt-4 text-xs text-muted-foreground'>
              <summary>{t('auth.envNotes')}</summary>
              <ul className='mt-1 list-disc ps-4'>
                {config.notes.map((n) => (
                  <li key={n}>{n}</li>
                ))}
              </ul>
            </details>
          ) : null}
        </CardContent>
      </Card>
    </AuthLayout>
  )
}
