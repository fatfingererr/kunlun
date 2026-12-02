import { useState } from 'react'
import { useNavigate } from '@tanstack/react-router'
import { toast } from 'sonner'
import { useT } from '@/i18n/provider'
import { useSession } from '@/stores/session'
import { ipc } from '@/lib/ipc'
import { passwordProblem } from '@/lib/password'
import type { SessionInfo } from '@/lib/types'
import { useManagerMutation } from '@/hooks/use-manager'
import { Button } from '@/components/ui/button'
import {
  Card,
  CardContent,
  CardDescription,
  CardHeader,
  CardTitle,
} from '@/components/ui/card'
import { ErrorAlert } from '@/components/error-alert'
import { Field } from '@/components/fields'
import { PasswordInput } from '@/components/password-input'
import { SubmitButton } from '@/components/submit-button'
import { AuthLayout } from '../auth-layout'
import { restoreKeptQueue } from '../restore-queue'

export function ChangePassword() {
  const { t } = useT()
  const navigate = useNavigate()
  const login = useSession((s) => s.login)
  const mustChange = !!login?.session.user.must_change_password
  const [oldPw, setOldPw] = useState('')
  const [newPw, setNewPw] = useState('')
  const [confirm, setConfirm] = useState('')
  const [touched, setTouched] = useState(false)
  const problem = passwordProblem(oldPw, newPw, confirm)

  const m = useManagerMutation<
    unknown,
    { old_password: string; new_password: string }
  >('session.change_password', {
    onSuccess: async () => {
      toast.success(t('auth.pwDone'))
      setOldPw('')
      setNewPw('')
      setConfirm('')
      const info = await ipc
        .call<SessionInfo>('session.info', {})
        .catch(() => null)
      if (info) useSession.getState().setSession(info.result)
      const view = useSession.getState().login
      if (mustChange && view) await restoreKeptQueue(view)
      void navigate({ to: '/', replace: true })
    },
  })

  return (
    <AuthLayout>
      <Card className='gap-4'>
        <CardHeader>
          <CardTitle className='text-lg tracking-tight'>
            {t('auth.pwChangeTitle')}
          </CardTitle>
          <CardDescription>
            {mustChange ? t('auth.pwMustChange') : t('auth.pwChangeDesc')}
          </CardDescription>
        </CardHeader>
        <CardContent>
          <form
            className='grid gap-3'
            onSubmit={(e) => {
              e.preventDefault()
              setTouched(true)
              if (!problem && oldPw)
                m.mutate({ old_password: oldPw, new_password: newPw })
            }}
          >
            <Field label={t('auth.pwOld')}>
              <PasswordInput
                value={oldPw}
                onChange={(e) => setOldPw(e.target.value)}
                autoComplete='current-password'
                autoFocus
              />
            </Field>
            <Field label={t('auth.pwNew')} hint={t('auth.pwChangeDesc')}>
              <PasswordInput
                value={newPw}
                onChange={(e) => setNewPw(e.target.value)}
                autoComplete='new-password'
              />
            </Field>
            <Field
              label={t('auth.pwConfirm')}
              error={touched && problem ? t(problem) : undefined}
            >
              <PasswordInput
                value={confirm}
                onChange={(e) => setConfirm(e.target.value)}
                autoComplete='new-password'
              />
            </Field>
            {m.error ? <ErrorAlert error={m.error} /> : null}
            <div className='mt-2 flex justify-between gap-2'>
              {!mustChange ? (
                <Button
                  type='button'
                  variant='ghost'
                  onClick={() => window.history.back()}
                >
                  {t('common.back')}
                </Button>
              ) : (
                <span />
              )}
              <SubmitButton type='submit' pending={m.isPending} entry={m.entry}>
                {t('auth.pwSubmit')}
              </SubmitButton>
            </div>
          </form>
        </CardContent>
      </Card>
    </AuthLayout>
  )
}
