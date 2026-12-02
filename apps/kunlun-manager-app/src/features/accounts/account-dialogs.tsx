import { useState } from 'react'
import { ShieldAlert } from 'lucide-react'
import { toast } from 'sonner'
import { useT } from '@/i18n/provider'
import { optionalPasswordOk } from '@/lib/password'
import { tempPasswordOf } from '@/lib/temp-password'
import type { AccountView, Market } from '@/lib/types'
import { useManagerMutation } from '@/hooks/use-manager'
import { Alert, AlertDescription, AlertTitle } from '@/components/ui/alert'
import { Button } from '@/components/ui/button'
import { Checkbox } from '@/components/ui/checkbox'
import {
  Dialog,
  DialogContent,
  DialogDescription,
  DialogFooter,
  DialogHeader,
  DialogTitle,
} from '@/components/ui/dialog'
import { Input } from '@/components/ui/input'
import { Label } from '@/components/ui/label'
import { Textarea } from '@/components/ui/textarea'
import { ErrorAlert } from '@/components/error-alert'
import { FundSelect, Field } from '@/components/fields'
import { PasswordInput } from '@/components/password-input'
import { SubmitButton } from '@/components/submit-button'
import { type TempPassword } from '@/components/temp-password-dialog'

const MARKETS: Market[] = ['cna', 'fx']

function MarketChecks({
  value,
  onChange,
}: {
  value: Market[]
  onChange: (m: Market[]) => void
}) {
  const { t } = useT()
  return (
    <div className='flex gap-4'>
      {MARKETS.map((m) => (
        <Label key={m} className='flex items-center gap-2 font-normal'>
          <Checkbox
            checked={value.includes(m)}
            onCheckedChange={(c) =>
              onChange(
                c === true ? [...value, m] : value.filter((x) => x !== m)
              )
            }
          />
          {t(`market.${m}`)}
        </Label>
      ))}
    </div>
  )
}

function DialogFrame({
  open,
  onOpenChange,
  busy,
  title,
  desc,
  children,
  footer,
  destructive,
}: {
  open: boolean
  onOpenChange: (o: boolean) => void
  busy: boolean
  title: React.ReactNode
  desc?: React.ReactNode
  children?: React.ReactNode
  footer: React.ReactNode
  destructive?: boolean
}) {
  return (
    <Dialog open={open} onOpenChange={(o) => !busy && onOpenChange(o)}>
      <DialogContent
        className={
          destructive ? 'border-destructive sm:max-w-lg' : 'sm:max-w-md'
        }
      >
        <DialogHeader>
          <DialogTitle className={destructive ? 'text-destructive' : undefined}>
            {title}
          </DialogTitle>
          {desc ? <DialogDescription>{desc}</DialogDescription> : null}
        </DialogHeader>
        {children}
        <DialogFooter>{footer}</DialogFooter>
      </DialogContent>
    </Dialog>
  )
}

export function AccountCreateDialog({
  open,
  onOpenChange,
  fund,
  onTempPassword,
}: {
  open: boolean
  onOpenChange: (o: boolean) => void
  fund?: string
  onTempPassword: (p: TempPassword) => void
}) {
  const { t } = useT()
  const [fundCode, setFundCode] = useState(fund ?? '')
  const [name, setName] = useState('')
  const [markets, setMarkets] = useState<Market[]>(['cna', 'fx'])
  const [password, setPassword] = useState('')
  const m = useManagerMutation<{
    account: AccountView
    temp_password?: string
  }>('account.create', {
    onSuccess: (a) => {
      toast.success(
        t('accounts.created', { account: a.result.account.full_account })
      )
      const pw = tempPasswordOf(a.result)
      if (pw)
        onTempPassword({ who: a.result.account.full_account, password: pw })
      setName('')
      setPassword('')
      onOpenChange(false)
    },
  })
  const b = fund ?? fundCode
  const valid = b !== '' && name.trim() !== '' && optionalPasswordOk(password)
  return (
    <DialogFrame
      open={open}
      onOpenChange={onOpenChange}
      busy={m.isPending}
      title={t('accounts.create')}
      footer={
        <>
          <Button
            variant='ghost'
            onClick={() => onOpenChange(false)}
            disabled={m.isPending}
          >
            {t('common.cancel')}
          </Button>
          <SubmitButton
            pending={m.isPending}
            entry={m.entry}
            disabled={!valid}
            onClick={() =>
              m.mutate({
                fund_code: b,
                name: name.trim(),
                markets,
                ...(password ? { password } : {}),
              })
            }
          >
            {t('common.create')}
          </SubmitButton>
        </>
      }
    >
      <div className='grid gap-3'>
        {!fund ? (
          <Field label={t('common.fund')}>
            <FundSelect value={fundCode} onChange={setFundCode} />
          </Field>
        ) : null}
        <Field label={t('common.name')}>
          <Input value={name} onChange={(e) => setName(e.target.value)} />
        </Field>
        <Field label={t('accounts.markets')}>
          <MarketChecks value={markets} onChange={setMarkets} />
        </Field>
        <Field
          label={t('accounts.passwordOptional')}
          error={
            optionalPasswordOk(password) ? undefined : t('auth.pwTooShort')
          }
        >
          <PasswordInput
            value={password}
            onChange={(e) => setPassword(e.target.value)}
            autoComplete='new-password'
          />
        </Field>
        {m.error ? <ErrorAlert error={m.error} /> : null}
      </div>
    </DialogFrame>
  )
}

export function AccountEditDialog({
  account,
  onClose,
}: {
  account: AccountView
  onClose: () => void
}) {
  const { t } = useT()
  const [name, setName] = useState(account.name)
  const [markets, setMarkets] = useState<Market[]>(account.markets)
  const m = useManagerMutation<AccountView>('account.update', {
    onSuccess: (a) => {
      toast.success(t('accounts.updated', { account: a.result.full_account }))
      onClose()
    },
  })
  return (
    <DialogFrame
      open
      onOpenChange={(o) => !o && onClose()}
      busy={m.isPending}
      title={`${t('common.edit')} ${account.full_account}`}
      footer={
        <>
          <Button variant='ghost' onClick={onClose} disabled={m.isPending}>
            {t('common.cancel')}
          </Button>
          <SubmitButton
            pending={m.isPending}
            entry={m.entry}
            disabled={name.trim() === ''}
            onClick={() =>
              m.mutate({
                full_account: account.full_account,
                version: account.version,
                name: name.trim(),
                markets,
              })
            }
          >
            {t('common.save')}
          </SubmitButton>
        </>
      }
    >
      <div className='grid gap-3'>
        <Field label={t('common.name')}>
          <Input value={name} onChange={(e) => setName(e.target.value)} />
        </Field>
        <Field label={t('accounts.markets')}>
          <MarketChecks value={markets} onChange={setMarkets} />
        </Field>
        {m.error ? <ErrorAlert error={m.error} /> : null}
      </div>
    </DialogFrame>
  )
}

/** Suspend or reactivate through `account.update` (the normal path). */
export function AccountStatusDialog({
  account,
  target,
  managerDuringOutage,
  onClose,
}: {
  account: AccountView
  target: 'suspended' | 'active'
  managerDuringOutage: boolean
  onClose: () => void
}) {
  const { t } = useT()
  const m = useManagerMutation<AccountView>('account.update', {
    onSuccess: (a) => {
      toast.success(t('accounts.updated', { account: a.result.full_account }))
      onClose()
    },
  })
  return (
    <DialogFrame
      open
      onOpenChange={(o) => !o && onClose()}
      busy={m.isPending}
      title={
        target === 'suspended'
          ? t('accounts.suspend')
          : t('accounts.reactivate')
      }
      desc={
        target === 'suspended'
          ? t('accounts.suspendDesc', { account: account.full_account })
          : t('accounts.reactivateDesc', { account: account.full_account })
      }
      footer={
        <>
          <Button variant='ghost' onClick={onClose} disabled={m.isPending}>
            {t('common.cancel')}
          </Button>
          <SubmitButton
            pending={m.isPending}
            entry={m.entry}
            variant={target === 'suspended' ? 'destructive' : 'default'}
            onClick={() =>
              m.mutate({
                full_account: account.full_account,
                version: account.version,
                status: target,
              })
            }
          >
            {target === 'suspended'
              ? t('accounts.suspend')
              : t('accounts.reactivate')}
          </SubmitButton>
        </>
      }
    >
      {managerDuringOutage && target === 'suspended' ? (
        <p className='text-sm text-amber-700 dark:text-amber-300'>
          {t('accounts.emergencyManager')}
        </p>
      ) : null}
      {m.error ? <ErrorAlert error={m.error} /> : null}
    </DialogFrame>
  )
}

/**
 * The admin's emergency suspension while the data service is unavailable (or a write is in
 * doubt): kunlun-system journals it, pushes it to dispatch and account at once, and writes it to
 * the database when the data service is back. The account number must be typed to confirm.
 */
export function EmergencySuspendDialog({
  account,
  onClose,
}: {
  account: AccountView
  onClose: () => void
}) {
  const { t } = useT()
  const [typed, setTyped] = useState('')
  const [reason, setReason] = useState('')
  const m = useManagerMutation<{
    generation: number
    pending_persist: boolean
    full_account: string
  }>('account.emergency_suspend', {
    onSuccess: (a) => {
      if (a.result.pending_persist) {
        toast.warning(
          t('accounts.emergencyDone', {
            account: a.result.full_account,
            g: a.result.generation,
          })
        )
      } else {
        toast.success(t('accounts.updated', { account: a.result.full_account }))
      }
      onClose()
    },
  })
  const valid = typed.trim() === account.full_account && reason.trim() !== ''
  return (
    <DialogFrame
      open
      destructive
      onOpenChange={(o) => !o && onClose()}
      busy={m.isPending}
      title={t('accounts.emergencyTitle')}
      footer={
        <>
          <Button variant='ghost' onClick={onClose} disabled={m.isPending}>
            {t('common.cancel')}
          </Button>
          <SubmitButton
            pending={m.isPending}
            entry={m.entry}
            variant='destructive'
            disabled={!valid}
            onClick={() =>
              m.mutate({
                full_account: account.full_account,
                reason: reason.trim(),
              })
            }
          >
            {t('accounts.emergencySubmit')}
          </SubmitButton>
        </>
      }
    >
      <Alert variant='destructive'>
        <ShieldAlert />
        <AlertTitle>{account.full_account}</AlertTitle>
        <AlertDescription>{t('accounts.emergencyDesc')}</AlertDescription>
      </Alert>
      <div className='grid gap-3'>
        <Field
          label={t('accounts.emergencyType', { account: account.full_account })}
        >
          <Input
            value={typed}
            onChange={(e) => setTyped(e.target.value)}
            className='font-mono'
            spellCheck={false}
          />
        </Field>
        <Field label={t('accounts.emergencyReason')}>
          <Textarea
            value={reason}
            onChange={(e) => setReason(e.target.value)}
            rows={2}
          />
        </Field>
        {m.error ? <ErrorAlert error={m.error} /> : null}
      </div>
    </DialogFrame>
  )
}

export function AccountResetDialog({
  account,
  onClose,
  onTempPassword,
}: {
  account: AccountView
  onClose: () => void
  onTempPassword: (p: TempPassword) => void
}) {
  const { t } = useT()
  const [password, setPassword] = useState('')
  const m = useManagerMutation<{ version: number; temp_password?: string }>(
    'account.reset_password',
    {
      onSuccess: (a) => {
        toast.success(
          t('accounts.resetDone', { account: account.full_account })
        )
        const pw = tempPasswordOf(a.result)
        if (pw) onTempPassword({ who: account.full_account, password: pw })
        onClose()
      },
    }
  )
  return (
    <DialogFrame
      open
      onOpenChange={(o) => !o && onClose()}
      busy={m.isPending}
      title={t('accounts.resetPassword')}
      desc={t('accounts.resetDesc', { account: account.full_account })}
      footer={
        <>
          <Button variant='ghost' onClick={onClose} disabled={m.isPending}>
            {t('common.cancel')}
          </Button>
          <SubmitButton
            pending={m.isPending}
            entry={m.entry}
            disabled={!optionalPasswordOk(password)}
            onClick={() =>
              m.mutate({
                full_account: account.full_account,
                ...(password ? { password } : {}),
              })
            }
          >
            {t('accounts.resetPassword')}
          </SubmitButton>
        </>
      }
    >
      <div className='grid gap-3'>
        <Field
          label={t('accounts.passwordOptional')}
          error={
            optionalPasswordOk(password) ? undefined : t('auth.pwTooShort')
          }
        >
          <PasswordInput
            value={password}
            onChange={(e) => setPassword(e.target.value)}
            autoComplete='new-password'
          />
        </Field>
        {m.error ? <ErrorAlert error={m.error} /> : null}
      </div>
    </DialogFrame>
  )
}

export function AccountCloseDialog({
  account,
  onClose,
}: {
  account: AccountView
  onClose: () => void
}) {
  const { t } = useT()
  const [reason, setReason] = useState('')
  const m = useManagerMutation<AccountView>('account.close', {
    onSuccess: () => {
      toast.success(t('accounts.closed', { account: account.full_account }))
      onClose()
    },
  })
  return (
    <DialogFrame
      open
      onOpenChange={(o) => !o && onClose()}
      busy={m.isPending}
      title={t('accounts.close')}
      desc={t('accounts.closeDesc', { account: account.full_account })}
      footer={
        <>
          <Button variant='ghost' onClick={onClose} disabled={m.isPending}>
            {t('common.cancel')}
          </Button>
          <SubmitButton
            pending={m.isPending}
            entry={m.entry}
            variant='destructive'
            onClick={() =>
              m.mutate({
                full_account: account.full_account,
                version: account.version,
                reason: reason.trim(),
              })
            }
          >
            {t('accounts.close')}
          </SubmitButton>
        </>
      }
    >
      <div className='grid gap-3'>
        <Field label={t('common.reasonOptional')}>
          <Textarea
            value={reason}
            onChange={(e) => setReason(e.target.value)}
            rows={2}
          />
        </Field>
        {m.error ? <ErrorAlert error={m.error} /> : null}
      </div>
    </DialogFrame>
  )
}
