import { useState } from 'react'
import { TriangleAlert } from 'lucide-react'
import { toast } from 'sonner'
import { useT } from '@/i18n/provider'
import {
  computeLimit,
  formatScaled,
  parseScaled,
  poolFigures,
  type FieldDraft,
  type LimitDriver,
  type LimitError,
} from '@/lib/risk'
import { formatUs } from '@/lib/time'
import type { LimitInput, RiskPoolView } from '@/lib/types'
import { useCcyName } from '@/hooks/use-ccy-name'
import { Alert, AlertDescription } from '@/components/ui/alert'
import { Button } from '@/components/ui/button'
import {
  Card,
  CardContent,
  CardDescription,
  CardHeader,
  CardTitle,
} from '@/components/ui/card'
import { Input } from '@/components/ui/input'
import { ToneBadge } from '@/components/badges'
import { ConfirmDialog } from '@/components/confirm-dialog'
import { Field } from '@/components/fields'
import { SubmitButton } from '@/components/submit-button'
import {
  Figure,
  PendingSyncBadge,
  SourceBadge,
  StaleAlert,
  Stat,
  WriteError,
} from './parts'
import { useRiskWrite } from './use-risk-write'
import type { VersionLock } from './use-version-lock'

const QUICK_PCTS = [0, 25, 50, 75, 100]

type SetLimitVars = LimitInput & {
  full_account: string
  version: number
  ccy: string
  reason: string
}

type ResetVars = {
  full_account: string
  version: number
  limits: string[]
  reason: string
}

const ERROR_TEXT = {
  invalid: 'risk.err.invalid',
  negative: 'risk.err.negative',
  pctRange: 'risk.err.pctRange',
  overCash: 'risk.err.overCash',
} as const satisfies Record<LimitError, string>

/**
 * The day's trading limit of one currency of an account: the baseline cash (with what was
 * deducted and added), the estimated use, what remains, and the linked `[ % ] ⇄ [ amount ]`
 * fields with quick percentages, a reset to the default and a reason.
 */
export function LimitCard({
  account,
  pool,
  lock,
}: {
  account: string
  pool: RiskPoolView
  lock: VersionLock
}) {
  const { t, lang } = useT()
  const ccyName = useCcyName()
  const key = `limit:${pool.ccy}`
  const [draft, setDraft] = useState<FieldDraft<LimitDriver> | null>(null)
  const [reason, setReason] = useState('')
  const [resetting, setResetting] = useState(false)
  const fig = poolFigures(pool)
  const pending = fig.base === null
  const noCash = fig.base === 0n
  const calc = computeLimit({
    draft,
    current: pool.limit_input,
    limit: pool.limit,
    base: fig.base,
    ccy: pool.ccy,
  })
  const version = lock.versionOf(key)
  const staleFrom = lock.staleFrom(key)

  const edit = (d: FieldDraft<LimitDriver>) => {
    lock.begin(key)
    setDraft(d)
  }
  const discard = () => {
    setDraft(null)
    setReason('')
    lock.end(key)
  }

  const save = useRiskWrite<SetLimitVars>(
    'risk.set_limit',
    account,
    lock,
    () => {
      toast.success(t('risk.limitSaved', { account, ccy: pool.ccy }))
      discard()
    }
  )
  const reset = useRiskWrite<ResetVars>('risk.reset', account, lock, () => {
    toast.success(t('risk.limitReset', { account, ccy: pool.ccy }))
    setResetting(false)
    discard()
  })

  const submit = () => {
    if (!calc.input || version === undefined) return
    save.mutate({
      ...calc.input,
      full_account: account,
      version,
      ccy: pool.ccy,
      reason: reason.trim(),
    })
  }

  const base = parseScaled(pool.base_cash, 10)
  const amountOf = (v: string | undefined) => parseScaled(v ?? '0', 10)
  const marketList = pool.markets
    .map((m) => t(`market.${m}`))
    .join(lang === 'zh-CN' ? '、' : ', ')
  const baseHint = (
    <div className='grid grid-cols-[1fr_auto] gap-x-4 gap-y-0.5'>
      <span>{t('risk.baseCashRaw')}</span>
      <Figure value={base} ccy={pool.ccy} className='text-end' />
      <span>{t('risk.adjMargin')}</span>
      <Figure
        value={amountOf(pool.adjustments?.margin)}
        ccy={pool.ccy}
        className='text-end'
      />
      <span>{t('risk.adjFunding')}</span>
      <Figure
        value={amountOf(pool.adjustments?.funding_adj)}
        ccy={pool.ccy}
        className='text-end'
      />
      <span className='font-semibold'>{t('risk.effectiveBase')}</span>
      <Figure
        value={fig.base}
        ccy={pool.ccy}
        className='text-end font-semibold'
      />
    </div>
  )
  const usedHint =
    pool.used_est === null || pool.used_est === undefined
      ? t('risk.usedUnknown')
      : t('risk.usedHint', { markets: marketList || '—' })
  const setBy = pool.set_by
    ? pool.set_by.display_name || pool.set_by.username
    : null
  const canSave =
    !!calc.input && calc.changed && !calc.error && version !== undefined

  return (
    <Card className='gap-4'>
      <CardHeader>
        <CardTitle className='flex flex-wrap items-center gap-2'>
          {ccyName(pool.ccy)}
          <span className='font-mono text-xs text-muted-foreground'>
            {pool.ccy}
          </span>
          <SourceBadge source={pool.source} />
          {pending ? <PendingSyncBadge /> : null}
          {noCash ? (
            <ToneBadge tone='warn'>{t('risk.noCash')}</ToneBadge>
          ) : null}
          {pool.clamped ? (
            <ToneBadge tone='warn'>{t('risk.clamped')}</ToneBadge>
          ) : null}
        </CardTitle>
        <CardDescription>
          {setBy && pool.set_us
            ? t('risk.setBy', { who: setBy, time: formatUs(pool.set_us, lang) })
            : t('risk.defaultLimit')}
        </CardDescription>
      </CardHeader>
      <CardContent className='space-y-4'>
        <div className='grid grid-cols-3 gap-3'>
          <Stat
            label={t('risk.baseCash')}
            hint={pending ? undefined : baseHint}
          >
            {pending ? (
              <span className='text-sm font-normal text-muted-foreground'>
                {t('risk.pendingSync')}
              </span>
            ) : (
              <Figure value={fig.base} ccy={pool.ccy} />
            )}
          </Stat>
          <Stat label={t('risk.used')} hint={usedHint}>
            <Figure value={fig.used} ccy={pool.ccy} />
          </Stat>
          <Stat label={t('risk.remaining')}>
            <Figure value={fig.remaining} ccy={pool.ccy} warnNegative />
          </Stat>
        </div>
        {noCash ? (
          <Alert>
            <TriangleAlert />
            <AlertDescription>
              {t('risk.noCashHint', { ccy: pool.ccy })}
            </AlertDescription>
          </Alert>
        ) : null}
        {pending ? (
          <p className='text-xs text-muted-foreground'>
            {t('risk.pendingSyncHint')}
          </p>
        ) : null}
        {fig.remaining !== null && fig.remaining < 0n ? (
          <p className='text-xs text-amber-700 dark:text-amber-300'>
            {t('risk.overUsed')}
          </p>
        ) : null}

        <div className='flex flex-wrap items-end gap-2'>
          <Field label={t('risk.limitPct')}>
            <div className='flex items-center gap-1'>
              <Input
                value={calc.pctText}
                onChange={(e) => edit({ driver: 'pct', text: e.target.value })}
                aria-invalid={!!calc.error && draft?.driver === 'pct'}
                inputMode='decimal'
                className='w-24 text-end font-mono'
              />
              <span className='text-muted-foreground'>%</span>
            </div>
          </Field>
          <span className='pb-2 text-muted-foreground'>⇄</span>
          <Field label={`${t('risk.limitAmount')} (${pool.ccy})`}>
            <Input
              value={calc.amountText}
              onChange={(e) => edit({ driver: 'amount', text: e.target.value })}
              aria-invalid={!!calc.error && draft?.driver === 'amount'}
              inputMode='decimal'
              className='w-44 text-end font-mono'
            />
          </Field>
          {fig.base !== null ? (
            <span className='pb-2 font-mono text-xs text-muted-foreground'>
              {t('risk.range', {
                min: formatScaled(0n, pool.ccy),
                max: formatScaled(fig.base, pool.ccy),
              })}
            </span>
          ) : null}
        </div>
        {calc.error ? (
          <p className='text-sm text-destructive'>
            {t(ERROR_TEXT[calc.error])}
          </p>
        ) : null}

        <div className='flex flex-wrap items-center gap-1'>
          {QUICK_PCTS.map((p) => (
            <Button
              key={p}
              type='button'
              variant='outline'
              size='sm'
              onClick={() => edit({ driver: 'pct', text: String(p) })}
            >
              {p}%
            </Button>
          ))}
          <span className='mx-2 text-xs text-muted-foreground'>
            {t('risk.defaultLimit')}
          </span>
          <Button
            type='button'
            variant='ghost'
            size='sm'
            disabled={pool.source !== 'manager'}
            onClick={() => setResetting(true)}
          >
            {t('risk.resetDefault')}
          </Button>
        </div>

        <Field label={t('common.reasonOptional')}>
          <Input value={reason} onChange={(e) => setReason(e.target.value)} />
        </Field>

        {staleFrom !== null ? (
          <StaleAlert
            from={staleFrom}
            to={lock.current ?? staleFrom}
            onReload={() => void lock.reload(key)}
          />
        ) : null}
        <WriteError error={save.error} onReload={() => void lock.reload(key)} />

        <div className='flex flex-wrap justify-end gap-2'>
          {draft ? (
            <Button variant='ghost' onClick={discard} disabled={save.isPending}>
              {t('risk.discard')}
            </Button>
          ) : null}
          <SubmitButton
            pending={save.isPending}
            entry={save.entry}
            disabled={!canSave}
            onClick={submit}
          >
            {t('risk.saveLimit')}
          </SubmitButton>
        </div>
      </CardContent>
      <ConfirmDialog
        open={resetting}
        onOpenChange={(o) => !o && !reset.isPending && setResetting(false)}
        title={t('risk.resetDefault')}
        desc={t('risk.resetLimitDesc', { account, ccy: pool.ccy })}
        isLoading={reset.isPending}
        handleConfirm={() =>
          version !== undefined &&
          reset.mutate({
            full_account: account,
            version,
            limits: [pool.ccy],
            reason: reason.trim(),
          })
        }
      >
        <WriteError
          error={reset.error}
          onReload={() => void lock.reload(key)}
        />
      </ConfirmDialog>
    </Card>
  )
}
