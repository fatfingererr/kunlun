import { Loader2, TriangleAlert } from 'lucide-react'
import { useT } from '@/i18n/provider'
import {
  canSubmit,
  caExpiringText,
  caProblemText,
  connectionErrorText,
  signInErrorText,
  type ProblemText,
} from '@/lib/sign-in'
import type { AppConfig, AppError } from '@/lib/types'
import { Alert, AlertDescription, AlertTitle } from '@/components/ui/alert'
import { Button } from '@/components/ui/button'
import { Input } from '@/components/ui/input'
import { ErrorAlert } from '@/components/error-alert'
import { Field } from '@/components/fields'
import { PasswordInput } from '@/components/password-input'

export type SignInFormProps = {
  /** Whether the window runs inside the App's shell. */
  shell: boolean
  /** The settings the shell read at start. */
  config: AppConfig | null
  username: string
  password: string
  onUsername: (v: string) => void
  onPassword: (v: string) => void
  busy: boolean
  /** Whether a sign-in was tried: until then the CA problem found at start is shown. */
  attempted: boolean
  /** The error of the last sign-in. */
  error: AppError | null
  /** Seconds left of the wait after a TLS error. */
  cooldownLeft: number
  /** Minutes the user stays locked, after a refusal for that reason. */
  lockedMin: number | null
  /** Seconds until the automatic sign-in while kunlun-system loads its state. */
  degradedLeft: number | null
  onStopRetry: () => void
  onSubmit: () => void
}

/** A problem the user cannot repair in the App: the text, the shell's message, the log file. */
function ProblemAlert({
  problem,
  logFile,
}: {
  problem: ProblemText
  logFile?: string | null
}) {
  const { t } = useT()
  return (
    <Alert variant='destructive' data-problem=''>
      <TriangleAlert />
      <AlertTitle className='line-clamp-none'>{problem.text}</AlertTitle>
      <AlertDescription>
        {problem.detail ? (
          <p className='font-mono text-xs break-all opacity-80'>
            {problem.detail}
          </p>
        ) : null}
        {problem.log && logFile ? (
          <p className='font-mono text-xs break-all'>
            {t('auth.logFile', { path: logFile })}
          </p>
        ) : null}
      </AlertDescription>
    </Alert>
  )
}

/**
 * The sign-in form: the username and the password, and the problems of the connection. Where to
 * connect is not part of it: it comes from the App's connection file.
 */
export function SignInForm(p: SignInFormProps) {
  const { t, lang } = useT()
  const c = p.config
  const logFile = c?.log_file
  const connectionError = c?.connection_error ?? null
  const blocking = connectionError
    ? connectionErrorText(connectionError, lang, t)
    : null
  const startCa =
    !p.attempted && !blocking && c?.ca_problem
      ? caProblemText(c.ca_problem, lang, t)
      : null
  const expiring =
    !blocking && !startCa && c?.ca_expiring && c.ca_not_after
      ? caExpiringText(c.ca_not_after, lang, t)
      : null
  const submitProblem = p.error ? signInErrorText(p.error, c, lang, t) : null
  const ready = canSubmit({
    shell: p.shell,
    busy: p.busy,
    username: p.username,
    password: p.password,
    connectionError,
    cooldownLeft: p.cooldownLeft,
  })

  return (
    <form
      className='grid gap-3'
      onSubmit={(e) => {
        e.preventDefault()
        if (ready) p.onSubmit()
      }}
    >
      {blocking ? <ProblemAlert problem={blocking} logFile={logFile} /> : null}
      {startCa ? <ProblemAlert problem={startCa} logFile={logFile} /> : null}
      {expiring ? (
        <p className='text-center text-sm text-amber-600 dark:text-amber-400'>
          {expiring}
        </p>
      ) : null}
      <Field label={t('auth.username')} center>
        <Input
          value={p.username}
          onChange={(e) => p.onUsername(e.target.value)}
          autoComplete='username'
          autoFocus={!p.username}
          spellCheck={false}
        />
      </Field>
      <Field label={t('auth.password')} center>
        <PasswordInput
          value={p.password}
          onChange={(e) => p.onPassword(e.target.value)}
          autoComplete='current-password'
          autoFocus={!!p.username}
        />
      </Field>
      {p.error ? (
        submitProblem ? (
          <ProblemAlert problem={submitProblem} logFile={logFile} />
        ) : (
          <ErrorAlert error={p.error} />
        )
      ) : null}
      {p.lockedMin ? (
        <p className='text-sm text-destructive'>
          {t('auth.lockedFor', { m: p.lockedMin })}
        </p>
      ) : null}
      {p.degradedLeft !== null ? (
        <div className='flex items-center justify-between gap-2 text-sm text-muted-foreground'>
          <span>{t('auth.degradedRetry', { s: p.degradedLeft })}</span>
          <Button
            type='button'
            variant='ghost'
            size='sm'
            onClick={p.onStopRetry}
          >
            {t('auth.stopRetry')}
          </Button>
        </div>
      ) : null}
      <Button type='submit' className='mt-2' disabled={!ready}>
        {p.busy ? <Loader2 className='animate-spin' /> : null}
        {p.busy
          ? t('auth.signingIn')
          : p.cooldownLeft > 0
            ? t('auth.cooldown', { s: p.cooldownLeft })
            : t('auth.submit')}
      </Button>
    </form>
  )
}
