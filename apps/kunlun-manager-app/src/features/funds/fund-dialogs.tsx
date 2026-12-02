import { useState } from 'react'
import { toast } from 'sonner'
import { useT } from '@/i18n/provider'
import { fundNameOk } from '@/lib/fund-name'
import { minorToJson, parseMajorToMinor } from '@/lib/money'
import { optionalPasswordOk } from '@/lib/password'
import { tempPasswordOf } from '@/lib/temp-password'
import type { FundView, Page, UserView } from '@/lib/types'
import { useCcyName } from '@/hooks/use-ccy-name'
import { useManagerMutation, useManagerQuery } from '@/hooks/use-manager'
import { Button } from '@/components/ui/button'
import {
  Dialog,
  DialogContent,
  DialogDescription,
  DialogFooter,
  DialogHeader,
  DialogTitle,
} from '@/components/ui/dialog'
import { Input } from '@/components/ui/input'
import { ErrorAlert } from '@/components/error-alert'
import { Field, OptionSelect } from '@/components/fields'
import { PasswordInput } from '@/components/password-input'
import { SubmitButton } from '@/components/submit-button'
import { type TempPassword } from '@/components/temp-password-dialog'
import { FundNameField } from './fund-name-field'

const FUND_CODE = /^[0-9A-Z]{4}$/
const CURRENCIES = ['CNY', 'USD', 'HKD', 'EUR', 'JPY']

type CashItem = { ccy: string; amount: string }

/** The fund wizard: code, name, first manager and initial bank in one write. */
export function FundCreateDialog({
  open,
  onOpenChange,
  onTempPassword,
}: {
  open: boolean
  onOpenChange: (o: boolean) => void
  onTempPassword: (p: TempPassword) => void
}) {
  const { t } = useT()
  const ccyName = useCcyName()
  const [code, setCode] = useState('')
  const [name, setName] = useState('')
  const [fm, setFm] = useState<'none' | 'new' | 'existing'>('none')
  const [fmUsername, setFmUsername] = useState('')
  const [fmDisplay, setFmDisplay] = useState('')
  const [fmPassword, setFmPassword] = useState('')
  const [fmUser, setFmUser] = useState('')
  const [cash, setCash] = useState<CashItem[]>([])
  const managers = useManagerQuery<Page<UserView>>(
    'user.list',
    { role: 'manager', limit: 200 },
    { enabled: open && fm === 'existing' }
  )

  const reset = () => {
    setCode('')
    setName('')
    setFm('none')
    setFmUsername('')
    setFmDisplay('')
    setFmPassword('')
    setFmUser('')
    setCash([])
  }

  const m = useManagerMutation<{
    fund: FundView
    manager?: UserView
    temp_password?: string
  }>('fund.create', {
    onSuccess: (a) => {
      toast.success(t('funds.created', { code: a.result.fund.code }))
      const pw = tempPasswordOf(a.result)
      if (pw && a.result.manager)
        onTempPassword({ who: a.result.manager.username, password: pw })
      reset()
      onOpenChange(false)
    },
  })

  const amounts = cash.map((c) => parseMajorToMinor(c.amount, c.ccy))
  const valid =
    FUND_CODE.test(code) &&
    name.trim() !== '' &&
    (fm !== 'new' ||
      (fmUsername.trim() !== '' && optionalPasswordOk(fmPassword))) &&
    (fm !== 'existing' || fmUser !== '') &&
    amounts.every((a) => a !== null)

  const submit = () => {
    const first_manager =
      fm === 'new'
        ? {
            kind: 'new',
            username: fmUsername.trim(),
            display_name: fmDisplay.trim(),
            ...(fmPassword ? { password: fmPassword } : {}),
          }
        : fm === 'existing'
          ? { kind: 'existing', user_id: Number(fmUser) }
          : undefined
    m.mutate({
      code,
      name: name.trim(),
      first_manager,
      initial_bank: cash.map((c, i) => ({
        asset_kind: 'cash',
        ccy: c.ccy,
        amount_minor: minorToJson(amounts[i] as bigint),
      })),
    })
  }

  return (
    <Dialog open={open} onOpenChange={(o) => !m.isPending && onOpenChange(o)}>
      <DialogContent className='sm:max-w-lg'>
        <DialogHeader>
          <DialogTitle>{t('funds.create')}</DialogTitle>
          <DialogDescription>{t('funds.desc')}</DialogDescription>
        </DialogHeader>
        <div className='grid max-h-[60vh] gap-3 overflow-y-auto p-1'>
          <div className='grid grid-cols-[8rem_1fr] gap-3'>
            <Field label={t('funds.code')} hint={t('funds.codeHint')}>
              <Input
                value={code}
                onChange={(e) => setCode(e.target.value.toUpperCase())}
                maxLength={4}
                className='font-mono'
              />
            </Field>
            <Field label={t('common.name')}>
              <Input value={name} onChange={(e) => setName(e.target.value)} />
            </Field>
          </div>
          <Field label={t('funds.firstManager')}>
            <OptionSelect
              value={fm}
              onChange={(v) => setFm(v as typeof fm)}
              options={[
                { value: 'none', label: t('funds.fmNone') },
                { value: 'new', label: t('funds.fmNew') },
                { value: 'existing', label: t('funds.fmExisting') },
              ]}
            />
          </Field>
          {fm === 'new' ? (
            <div className='grid gap-3 rounded-md border p-3'>
              <Field label={t('funds.fmUsername')}>
                <Input
                  value={fmUsername}
                  onChange={(e) => setFmUsername(e.target.value)}
                  spellCheck={false}
                />
              </Field>
              <Field label={t('funds.fmDisplayName')}>
                <Input
                  value={fmDisplay}
                  onChange={(e) => setFmDisplay(e.target.value)}
                />
              </Field>
              <Field
                label={t('funds.fmPassword')}
                error={
                  optionalPasswordOk(fmPassword)
                    ? undefined
                    : t('auth.pwTooShort')
                }
              >
                <PasswordInput
                  value={fmPassword}
                  onChange={(e) => setFmPassword(e.target.value)}
                  autoComplete='new-password'
                />
              </Field>
            </div>
          ) : null}
          {fm === 'existing' ? (
            <Field label={t('funds.fmUserId')}>
              <OptionSelect
                value={fmUser}
                onChange={setFmUser}
                placeholder={t('funds.fmUserId')}
                options={(managers.data?.items ?? []).map((u) => ({
                  value: String(u.id),
                  label: `${u.username}${u.display_name ? ` (${u.display_name})` : ''}`,
                }))}
              />
            </Field>
          ) : null}
          <Field
            label={t('funds.initialBank')}
            hint={t('funds.initialBankHint')}
          >
            <div className='grid gap-2'>
              {cash.map((c, i) => (
                <div key={i} className='flex items-center gap-2'>
                  <OptionSelect
                    value={c.ccy}
                    onChange={(v) =>
                      setCash(
                        cash.map((x, j) => (j === i ? { ...x, ccy: v } : x))
                      )
                    }
                    options={CURRENCIES.map((x) => ({
                      value: x,
                      label: ccyName(x),
                    }))}
                    className='w-40 min-w-0'
                  />
                  <Input
                    value={c.amount}
                    onChange={(e) =>
                      setCash(
                        cash.map((x, j) =>
                          j === i ? { ...x, amount: e.target.value } : x
                        )
                      )
                    }
                    placeholder='0.00'
                    className='font-mono'
                    aria-invalid={c.amount !== '' && amounts[i] === null}
                  />
                  <Button
                    variant='ghost'
                    size='sm'
                    onClick={() => setCash(cash.filter((_, j) => j !== i))}
                  >
                    {t('funds.remove')}
                  </Button>
                </div>
              ))}
              <Button
                variant='outline'
                size='sm'
                className='w-fit'
                onClick={() => setCash([...cash, { ccy: 'CNY', amount: '' }])}
              >
                {t('funds.addCash')}
              </Button>
            </div>
          </Field>
          {m.error ? <ErrorAlert error={m.error} /> : null}
        </div>
        <DialogFooter>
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
            onClick={submit}
          >
            {t('common.create')}
          </SubmitButton>
        </DialogFooter>
      </DialogContent>
    </Dialog>
  )
}

/** Rename a fund, close it or reopen it. */
export function FundEditDialog({
  fund,
  onOpenChange,
}: {
  fund: FundView | null
  onOpenChange: (o: boolean) => void
}) {
  const { t } = useT()
  const [name, setName] = useState(fund?.name ?? '')
  const [status, setStatus] = useState(fund?.status ?? 'active')
  const m = useManagerMutation<FundView>('fund.update', {
    onSuccess: (a) => {
      toast.success(t('funds.updated', { code: a.result.code }))
      onOpenChange(false)
    },
  })
  if (!fund) return null
  return (
    <Dialog open onOpenChange={(o) => !m.isPending && onOpenChange(o)}>
      <DialogContent className='sm:max-w-md'>
        <DialogHeader>
          <DialogTitle>
            {t('common.edit')} {fund.code}
          </DialogTitle>
        </DialogHeader>
        <div className='grid gap-3'>
          <FundNameField value={name} onChange={setName} />
          <Field label={t('common.status')}>
            <OptionSelect
              value={status}
              onChange={(v) => setStatus(v as typeof status)}
              options={[
                { value: 'active', label: t('status.active') },
                { value: 'closed', label: t('status.closed') },
              ]}
            />
          </Field>
          {m.error ? <ErrorAlert error={m.error} /> : null}
        </div>
        <DialogFooter>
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
            disabled={!fundNameOk(name)}
            onClick={() =>
              m.mutate({
                code: fund.code,
                version: fund.version,
                ...(name.trim() !== fund.name ? { name: name.trim() } : {}),
                ...(status !== fund.status ? { status } : {}),
              })
            }
          >
            {t('common.save')}
          </SubmitButton>
        </DialogFooter>
      </DialogContent>
    </Dialog>
  )
}
