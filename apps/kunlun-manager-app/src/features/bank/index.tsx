import { useState } from 'react'
import { Link } from '@tanstack/react-router'
import { toast } from 'sonner'
import { useT } from '@/i18n/provider'
import { useSession } from '@/stores/session'
import {
  formatQty,
  minorToJson,
  parseMajorToMinor,
  parseQty,
} from '@/lib/money'
import { formatDay } from '@/lib/time'
import type { TransferView, BankLot, BankView } from '@/lib/types'
import { useCcyName } from '@/hooks/use-ccy-name'
import { useFundLabel } from '@/hooks/use-fund-label'
import { useFunds } from '@/hooks/use-funds'
import { useInstruments } from '@/hooks/use-instruments'
import { useManagerMutation, useManagerQuery } from '@/hooks/use-manager'
import { Button } from '@/components/ui/button'
import {
  Card,
  CardContent,
  CardDescription,
  CardHeader,
  CardTitle,
} from '@/components/ui/card'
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
import { ErrorAlert } from '@/components/error-alert'
import { FundSelect, Field, OptionSelect } from '@/components/fields'
import { PageShell } from '@/components/layout/page-shell'
import { Money } from '@/components/money'
import { SimpleTable, type Column } from '@/components/simple-table'
import { SubmitButton } from '@/components/submit-button'
import { InstrumentHint } from '@/features/instruments/parts'

const CURRENCIES = ['CNY', 'USD', 'HKD', 'EUR', 'JPY']
const DECIMAL = /^\d+(\.\d{1,10})?$/

/** Cash per currency (free, reserved, being recalled) and the share batches of a fund bank. */
export function BankPanel({ fund }: { fund: string }) {
  const { t } = useT()
  const ccyName = useCcyName()
  const { label } = useInstruments()
  const isAdmin = useSession((s) => s.login?.session.user.role === 'admin')
  const q = useManagerQuery<BankView>(
    'bank.get',
    { fund_code: fund },
    { enabled: fund !== '' }
  )
  const [adjusting, setAdjusting] = useState(false)
  const [reversing, setReversing] = useState(false)
  const w = q.data

  const lotColumns: Column<BankLot>[] = [
    {
      id: 'batch',
      header: t('bank.batch'),
      cell: (l) => <span className='font-mono'>{l.batch_id}</span>,
    },
    {
      id: 'instrument',
      header: t('common.instrument'),
      cell: (l) => `${l.market} ${label(l.symbol, l.market)}`,
    },
    {
      id: 'free',
      header: t('bank.freeQty'),
      cell: (l) => formatQty(l.free_qty),
      className: 'text-end font-mono',
    },
    {
      id: 'reserved',
      header: t('bank.reservedQty'),
      cell: (l) => formatQty(l.reserved_qty),
      className: 'text-end font-mono',
    },
    {
      id: 'px',
      header: t('bank.px'),
      cell: (l) => l.px,
      className: 'text-end font-mono',
    },
    {
      id: 'fee',
      header: t('bank.fee'),
      cell: (l) => l.fee,
      className: 'text-end font-mono',
    },
    {
      id: 'tax',
      header: t('bank.tax'),
      cell: (l) => l.tax,
      className: 'text-end font-mono',
    },
    {
      id: 'origin',
      header: t('bank.originDay'),
      cell: (l) => formatDay(l.origin_day),
    },
  ]

  return (
    <div className='space-y-4'>
      <div className='flex flex-wrap items-center gap-2'>
        <Button asChild variant='outline' size='sm'>
          <Link to='/ledger' search={{ fund }}>
            {t('bank.viewLedger')}
          </Link>
        </Button>
        {isAdmin ? (
          <>
            <Button
              size='sm'
              onClick={() => setAdjusting(true)}
              disabled={!fund}
            >
              {t('bank.adjust')}
            </Button>
            <Button
              size='sm'
              variant='outline'
              onClick={() => setReversing(true)}
              disabled={!fund}
            >
              {t('bank.reverse')}
            </Button>
          </>
        ) : null}
      </div>
      {q.error ? <ErrorAlert error={q.error} /> : null}
      {w && w.cash.length === 0 && w.lots.length === 0 ? (
        <p className='text-sm text-muted-foreground'>{t('bank.empty')}</p>
      ) : null}
      <div className='grid gap-4 sm:grid-cols-2 lg:grid-cols-3'>
        {(w?.cash ?? []).map((c) => (
          <Card key={c.ccy}>
            <CardHeader className='pb-2'>
              <CardDescription>
                {t('bank.cash')} · {ccyName(c.ccy)}
              </CardDescription>
              <CardTitle className='text-2xl'>
                <Money minor={c.free_minor} ccy={c.ccy} />
              </CardTitle>
            </CardHeader>
            <CardContent className='grid grid-cols-2 gap-1 text-sm text-muted-foreground'>
              <span>{t('bank.free')}</span>
              <Money minor={c.free_minor} ccy={c.ccy} className='text-end' />
              <span>{t('bank.reserved')}</span>
              <Money
                minor={c.reserved_minor}
                ccy={c.ccy}
                className='text-end'
              />
              <span>{t('bank.recalling')}</span>
              <Money
                minor={c.recalling_minor}
                ccy={c.ccy}
                className='text-end'
              />
            </CardContent>
          </Card>
        ))}
      </div>
      {w && w.lots.length > 0 ? (
        <div className='space-y-2'>
          <h3 className='font-medium'>{t('bank.lots')}</h3>
          <SimpleTable
            columns={lotColumns}
            rows={w.lots}
            rowKey={(l) => l.batch_id}
          />
        </div>
      ) : null}
      {adjusting ? (
        <AdjustDialog fund={fund} onClose={() => setAdjusting(false)} />
      ) : null}
      {reversing ? <ReverseDialog onClose={() => setReversing(false)} /> : null}
    </div>
  )
}

function AdjustDialog({
  fund,
  onClose,
}: {
  fund: string
  onClose: () => void
}) {
  const { t } = useT()
  const ccyName = useCcyName()
  const fundName = useFundLabel()
  const [kind, setKind] = useState<'fund' | 'defund'>('fund')
  const [assetKind, setAssetKind] = useState<'cash' | 'stock'>('cash')
  const [ccy, setCcy] = useState('CNY')
  const [amount, setAmount] = useState('')
  const [symbol, setSymbol] = useState('')
  const [qty, setQty] = useState('')
  const [zeroing, setZeroing] = useState(false)
  const [px, setPx] = useState('')
  const [fee, setFee] = useState('0')
  const [tax, setTax] = useState('0')
  const [origin, setOrigin] = useState('')
  const [reason, setReason] = useState('')
  const m = useManagerMutation<{ transfer: TransferView }>('bank.adjust', {
    onSuccess: () => {
      toast.success(t('bank.done', { fund }))
      onClose()
    },
  })
  const minor = assetKind === 'cash' ? parseMajorToMinor(amount, ccy) : null
  const shares = assetKind === 'stock' ? parseQty(qty) : null
  const z = kind === 'defund' && zeroing
  const costOk =
    kind === 'defund' ||
    assetKind === 'cash' ||
    (DECIMAL.test(px) &&
      DECIMAL.test(fee) &&
      DECIMAL.test(tax) &&
      (origin === '' || /^\d{8}$/.test(origin)))
  const valid =
    reason.trim() !== '' &&
    costOk &&
    (assetKind === 'cash'
      ? z || minor !== null
      : /^\d{6}$/.test(symbol) && (z || shares !== null))

  const submit = () => {
    const asset =
      assetKind === 'cash'
        ? { asset_kind: 'cash', ccy }
        : { asset_kind: 'stock', market: 'cna', symbol }
    m.mutate({
      fund_code: fund,
      kind,
      ...asset,
      ...(z
        ? { zeroing: true }
        : assetKind === 'cash'
          ? { amount_minor: minorToJson(minor as bigint) }
          : { qty: minorToJson(shares as bigint) }),
      ...(kind === 'fund' && assetKind === 'stock'
        ? {
            cost: {
              px,
              fee,
              tax,
              ...(origin ? { origin_day: Number(origin) } : {}),
            },
          }
        : {}),
      reason: reason.trim(),
    })
  }

  return (
    <Dialog open onOpenChange={(o) => !o && !m.isPending && onClose()}>
      <DialogContent className='sm:max-w-lg'>
        <DialogHeader>
          <DialogTitle>
            {t('bank.adjust')} · {fundName(fund)}
          </DialogTitle>
        </DialogHeader>
        <div className='grid gap-3'>
          <div className='grid grid-cols-2 gap-3'>
            <Field label={t('common.kind')}>
              <OptionSelect
                value={kind}
                onChange={(v) => setKind(v as typeof kind)}
                options={[
                  { value: 'fund', label: t('bank.fund') },
                  { value: 'defund', label: t('bank.defund') },
                ]}
              />
            </Field>
            <Field label={t('common.asset')}>
              <OptionSelect
                value={assetKind}
                onChange={(v) => setAssetKind(v as typeof assetKind)}
                options={[
                  { value: 'cash', label: t('common.cash') },
                  { value: 'stock', label: t('common.stock') },
                ]}
              />
            </Field>
          </div>
          {assetKind === 'cash' ? (
            <div className='grid grid-cols-[7rem_1fr] gap-3'>
              <Field label={t('common.currency')}>
                <OptionSelect
                  value={ccy}
                  onChange={setCcy}
                  options={CURRENCIES.map((c) => ({
                    value: c,
                    label: ccyName(c),
                  }))}
                />
              </Field>
              <Field label={t('common.amount')}>
                <Input
                  value={amount}
                  onChange={(e) => setAmount(e.target.value)}
                  disabled={z}
                  className='font-mono'
                  placeholder='0.00'
                />
              </Field>
            </div>
          ) : (
            <div className='grid grid-cols-2 gap-3'>
              <Field
                label={`${t('market.cna')} ${t('common.symbol')}`}
                hint={<InstrumentHint symbol={symbol} />}
              >
                <Input
                  value={symbol}
                  onChange={(e) => setSymbol(e.target.value.trim())}
                  maxLength={6}
                  className='font-mono'
                  placeholder='600519'
                />
              </Field>
              <Field label={t('common.qty')}>
                <Input
                  value={qty}
                  onChange={(e) => setQty(e.target.value)}
                  disabled={z}
                  className='font-mono'
                />
              </Field>
            </div>
          )}
          {kind === 'defund' ? (
            <Label className='flex items-center gap-2 font-normal'>
              <Checkbox
                checked={zeroing}
                onCheckedChange={(v) => setZeroing(v === true)}
              />
              {t('bank.zeroing')}
            </Label>
          ) : null}
          {kind === 'fund' && assetKind === 'stock' ? (
            <fieldset className='grid grid-cols-2 gap-3 rounded-md border p-3'>
              <legend className='px-1 text-sm font-medium'>
                {t('bank.costTitle')}
              </legend>
              <Field label={t('bank.px')}>
                <Input
                  value={px}
                  onChange={(e) => setPx(e.target.value)}
                  className='font-mono'
                />
              </Field>
              <Field label={t('bank.costOriginDay')}>
                <Input
                  value={origin}
                  onChange={(e) => setOrigin(e.target.value)}
                  className='font-mono'
                  maxLength={8}
                />
              </Field>
              <Field label={t('bank.fee')}>
                <Input
                  value={fee}
                  onChange={(e) => setFee(e.target.value)}
                  className='font-mono'
                />
              </Field>
              <Field label={t('bank.tax')}>
                <Input
                  value={tax}
                  onChange={(e) => setTax(e.target.value)}
                  className='font-mono'
                />
              </Field>
            </fieldset>
          ) : null}
          <Field label={t('common.reason')}>
            <Input value={reason} onChange={(e) => setReason(e.target.value)} />
          </Field>
          {m.error ? <ErrorAlert error={m.error} /> : null}
        </div>
        <DialogFooter>
          <Button variant='ghost' onClick={onClose} disabled={m.isPending}>
            {t('common.cancel')}
          </Button>
          <SubmitButton
            pending={m.isPending}
            entry={m.entry}
            disabled={!valid}
            onClick={submit}
          >
            {t('common.confirm')}
          </SubmitButton>
        </DialogFooter>
      </DialogContent>
    </Dialog>
  )
}

function ReverseDialog({ onClose }: { onClose: () => void }) {
  const { t } = useT()
  const [txn, setTxn] = useState('')
  const [reason, setReason] = useState('')
  const m = useManagerMutation<{ transfer: TransferView }>('bank.reverse', {
    onSuccess: (a) => {
      toast.success(t('bank.done', { fund: a.result.transfer.txn.fund_code }))
      onClose()
    },
  })
  return (
    <Dialog open onOpenChange={(o) => !o && !m.isPending && onClose()}>
      <DialogContent className='sm:max-w-md'>
        <DialogHeader>
          <DialogTitle>{t('bank.reverse')}</DialogTitle>
          <DialogDescription>{t('bank.reverseDesc')}</DialogDescription>
        </DialogHeader>
        <div className='grid gap-3'>
          <Field label={t('bank.txnUid')}>
            <Input
              value={txn}
              onChange={(e) => setTxn(e.target.value.trim())}
              className='font-mono'
              spellCheck={false}
            />
          </Field>
          <Field label={t('common.reason')}>
            <Input value={reason} onChange={(e) => setReason(e.target.value)} />
          </Field>
          {m.error ? <ErrorAlert error={m.error} /> : null}
        </div>
        <DialogFooter>
          <Button variant='ghost' onClick={onClose} disabled={m.isPending}>
            {t('common.cancel')}
          </Button>
          <SubmitButton
            pending={m.isPending}
            entry={m.entry}
            variant='destructive'
            disabled={txn.length !== 26 || reason.trim() === ''}
            onClick={() => m.mutate({ txn_uid: txn, reason: reason.trim() })}
          >
            {t('bank.reverse')}
          </SubmitButton>
        </DialogFooter>
      </DialogContent>
    </Dialog>
  )
}

export function Bank({ initialFund }: { initialFund?: string }) {
  const { t } = useT()
  const { funds } = useFunds()
  const [picked, setPicked] = useState(initialFund ?? '')
  const fund = picked || funds[0]?.code || ''
  return (
    <PageShell
      title={t('bank.title')}
      desc={t('bank.desc')}
      actions={<FundSelect value={fund} onChange={setPicked} />}
    >
      {fund ? (
        <BankPanel fund={fund} />
      ) : (
        <p className='text-sm text-muted-foreground'>{t('common.noData')}</p>
      )}
    </PageShell>
  )
}
