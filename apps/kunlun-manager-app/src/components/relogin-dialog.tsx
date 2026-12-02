import { useState } from 'react'
import { useQueryClient } from '@tanstack/react-query'
import { useNavigate } from '@tanstack/react-router'
import { useT } from '@/i18n/provider'
import { useSession } from '@/stores/session'
import { ipc } from '@/lib/ipc'
import { Button } from '@/components/ui/button'
import {
  Dialog,
  DialogContent,
  DialogDescription,
  DialogFooter,
  DialogHeader,
  DialogTitle,
} from '@/components/ui/dialog'
import { ErrorAlert } from './error-alert'
import { PasswordInput } from './password-input'

/**
 * Asks for the password when kunlun-system refused the session's resume token (expired,
 * restarted, password reset); the connection and the retry queue continue afterwards.
 */
export function ReloginDialog() {
  const { t } = useT()
  const qc = useQueryClient()
  const navigate = useNavigate()
  const conn = useSession((s) => s.conn)
  const user = useSession((s) => s.login?.session.user.username ?? '')
  const [password, setPassword] = useState('')
  const [busy, setBusy] = useState(false)
  const [error, setError] = useState<unknown>(null)
  const open = conn?.kind === 'login_required'

  const submit = async (e: React.FormEvent) => {
    e.preventDefault()
    setBusy(true)
    setError(null)
    try {
      const session = await ipc.relogin(password)
      useSession.getState().setSession(session)
      setPassword('')
      void qc.invalidateQueries()
    } catch (err) {
      setError(err)
    } finally {
      setBusy(false)
    }
  }

  const signOut = async () => {
    await ipc.close().catch(() => undefined)
    useSession.getState().clear()
    qc.clear()
    void navigate({ to: '/sign-in', replace: true })
  }

  return (
    <Dialog open={open}>
      <DialogContent className='sm:max-w-md' showCloseButton={false}>
        <DialogHeader>
          <DialogTitle>{t('auth.reloginTitle')}</DialogTitle>
          <DialogDescription>
            {t('auth.reloginDesc', { user })}
          </DialogDescription>
        </DialogHeader>
        <form
          id='relogin'
          onSubmit={(e) => void submit(e)}
          className='space-y-3'
        >
          <PasswordInput
            value={password}
            onChange={(e) => setPassword(e.target.value)}
            placeholder={t('auth.password')}
            autoComplete='current-password'
            autoFocus
          />
          <ErrorAlert error={error} />
        </form>
        <DialogFooter>
          <Button variant='ghost' onClick={() => void signOut()}>
            {t('common.signOut')}
          </Button>
          <Button type='submit' form='relogin' disabled={busy || !password}>
            {t('auth.reloginSubmit')}
          </Button>
        </DialogFooter>
      </DialogContent>
    </Dialog>
  )
}
