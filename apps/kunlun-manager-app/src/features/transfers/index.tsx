import { useId, useState } from 'react'
import { toast } from 'sonner'
import { useT } from '@/i18n/provider'
import {
  basisField,
  basisKey,
  checkCostBasis,
  costBasisParam,
  markOf,
  type BasisEdit,
} from '@/lib/cost-basis'
import { reasonText } from '@/lib/errors'
import { minorToJson, parseMajorToMinor, parseQty } from '@/lib/money'
import { formatMonthDayTimeUs } from '@/lib/time'
import type {
  AccountView,
  Page,
  PnlAccountDetailAnswer,
  TransferKind,
  TransferState,
  TransferView,
} from '@/lib/types'
import { useCcyName } from '@/hooks/use-ccy-name'
import {
  useManagerList,
  useManagerMutation,
  useManagerQuery,
} from '@/hooks/use-manager'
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
import { ConfirmDialog } from '@/components/confirm-dialog'
import { ErrorAlert } from '@/components/error-alert'
import { FundSelect, Field, OptionSelect } from '@/components/fields'
import { PageShell } from '@/components/layout/page-shell'
import { SubmitButton } from '@/components/submit-button'
import { InstrumentHint } from '@/features/instruments/parts'
import { TransferTable } from './transfer-table'

const CURRENCIES = ['CNY', 'USD', 'HKD', 'EUR', 'JPY']
const KINDS: TransferKind[] = [
  'allocate',
  'recall',
  'fund',
  'defund',
  'reverse',
]
const STATES: TransferState[] = [
  'requested',
  'pending',
  'effective',
  'partial',
  'rejected',
  'cancelled',
]

export function Transfers({
  initialAccount,
  initialFund,
}: {
  initialAccount?: string
  initialFund?: string
}) {
  const { t } = useT()
  const [fund, setFund] = useState(initialFund ?? '')
  const [account, setAccount] = useState(initialAccount ?? '')
  const [kind, setKind] = useState('')
  const [state, setState] = useState('')
  const list = useManagerList<TransferView>('transfer.list', {
    fund,
    account: /^[0-9A-Za-z]{4}\d{7}$/.test(account.trim())
      ? account.trim()
      : undefined,
    kind,
    state,
  })
  const [dialog, setDialog] = useState<'allocate' | 'recall' | null>(null)
  const [cancelling, setCancelling] = useState<TransferView | null>(null)
  const cancel = useManagerMutation<{ transfer: TransferView }>(
    'transfer.cancel',
    {
      onSuccess: (a) => {
        toast.success(
          t('transfers.cancelled', {
            txn: a.result.transfer.txn.txn_uid.slice(-8),
          })
        )
        setCancelling(null)
      },
    }
  )

  return (
    <PageShell
      title={t('transfers.title')}
      desc={t('transfers.desc')}
      actions={
        <>
          <Button onClick={() => setDialog('allocate')}>
            {t('transfers.allocate')}
          </Button>
          <Button variant='outline' onClick={() => setDialog('recall')}>
            {t('transfers.recall')}
          </Button>
        </>
      }
    >
      <div className='mb-3 flex flex-wrap gap-2'>
        <FundSelect value={fund} onChange={setFund} allowAll />
        <Input
          value={account}
          onChange={(e) => setAccount(e.target.value)}
          placeholder={t('common.account')}
          className='h-9 w-44 font-mono'
        />
        <OptionSelect
          value={kind}
          onChange={setKind}
          allLabel={t('common.all')}
          options={KINDS.map((k) => ({
            value: k,
            label: t(`transfers.kind.${k}`),
          }))}
        />
        <OptionSelect
          value={state}
          onChange={setState}
          allLabel={t('common.all')}
          options={STATES.map((s) => ({
            value: s,
            label: t(`transfers.state.${s}`),
          }))}
        />
      </div>
      <TransferTable
        rows={list.rows}
        loading={list.isLoading}
        error={list.error}
        hasMore={list.hasNextPage}
        loadingMore={list.isFetchingNextPage}
        onLoadMore={() => void list.fetchNextPage()}
        actions={(v) =>
          (v.txn.kind === 'allocate' || v.txn.kind === 'recall') &&
          (v.state.state === 'pending' || v.state.state === 'requested') ? (
            <Button variant='ghost' size='sm' onClick={() => setCancelling(v)}>
              {t('transfers.cancel')}
            </Button>
          ) : null
        }
      />
      {dialog ? (
        <TransferDialog
          kind={dialog}
          fund={fund}
          onClose={() => setDialog(null)}
        />
      ) : null}
      <ConfirmDialog
        open={!!cancelling}
        onOpenChange={(o) => !o && !cancel.isPending && setCancelling(null)}
        title={t('transfers.cancel')}
        desc={t('transfers.cancelDesc', { txn: cancelling?.txn.txn_uid ?? '' })}
        destructive
        isLoading={cancel.isPending}
        handleConfirm={() =>
          cancelling && cancel.mutate({ txn_uid: cancelling.txn.txn_uid })
        }
      >
        {cancel.error ? <ErrorAlert error={cancel.error} /> : null}
      </ConfirmDialog>
    </PageShell>
  )
}

function TransferDialog({
  kind,
  fund,
  onClose,
}: {
  kind: 'allocate' | 'recall'
  fund: string
  onClose: () => void
}) {
  const { t, lang } = useT()
  const ccyName = useCcyName()
  const listId = useId()
  const accounts = useManagerQuery<Page<AccountView>>('account.list', {
    fund,
    status: 'active',
    limit: 200,
  })
  const [account, setAccount] = useState('')
  const [assetKind, setAssetKind] = useState<'cash' | 'stock'>('cash')
  const [ccy, setCcy] = useState('CNY')
  const [amount, setAmount] = useState('')
  const [symbol, setSymbol] = useState('')
  const [qty, setQty] = useState('')
  const [basisEdit, setBasisEdit] = useState<BasisEdit | null>(null)
  const [zeroing, setZeroing] = useState(false)
  const [policy, setPolicy] = useState<'allow' | 'deny'>('allow')
  const [reason, setReason] = useState('')
  const acct = account.trim()
  const accountOk = /^[0-9A-Z]{4}\d{7}$/.test(acct)
  const symbolOk = /^\d{6}$/.test(symbol)
  // The cost basis starts from the symbol's mark as kunlun-position reports it for the account.
  const wantsMark = assetKind === 'stock' && accountOk && symbolOk
  const detail = useManagerQuery<PnlAccountDetailAnswer>(
    'pnl.account_detail',
    { full_account: acct },
    { enabled: wantsMark }
  )
  const markHit =
    wantsMark && !detail.isPlaceholderData
      ? markOf(detail.data, symbol)
      : undefined
  const key = basisKey(acct, symbol)
  const basis = basisField(basisEdit, key, markHit?.mark)
  const basisCheck = checkCostBasis(basis.value)
  const op = kind === 'allocate' ? 'transfer.allocate' : 'transfer.recall'
  const m = useManagerMutation<{ transfer: TransferView }>(op, {
    onSuccess: (a) => {
      toast.success(
        t('transfers.created', {
          txn: a.result.transfer.txn.txn_uid.slice(-8),
          state: t(`transfers.state.${a.result.transfer.state.state}`),
        })
      )
      onClose()
    },
  })
  const z = kind === 'recall' && zeroing
  const minor = assetKind === 'cash' ? parseMajorToMinor(amount, ccy) : null
  const shares = assetKind === 'stock' ? parseQty(qty) : null
  const valid =
    accountOk &&
    (assetKind === 'cash'
      ? z || minor !== null
      : symbolOk && (z || shares !== null) && basisCheck === 'ok')

  const submit = () => {
    const asset =
      assetKind === 'cash'
        ? { asset_kind: 'cash', ccy }
        : {
            asset_kind: 'stock',
            market: 'cna',
            symbol,
            cost_basis: costBasisParam(basis.value),
          }
    m.mutate({
      full_account: acct,
      ...asset,
      ...(z
        ? { zeroing: true }
        : assetKind === 'cash'
          ? { amount_minor: minorToJson(minor as bigint) }
          : { qty: minorToJson(shares as bigint) }),
      ...(kind === 'recall' ? { partial_policy: policy } : {}),
      reason: reason.trim(),
    })
  }

  return (
    <Dialog open onOpenChange={(o) => !o && !m.isPending && onClose()}>
      <DialogContent className='sm:max-w-lg'>
        <DialogHeader>
          <DialogTitle>
            {kind === 'allocate'
              ? t('transfers.allocate')
              : t('transfers.recall')}
          </DialogTitle>
          <DialogDescription>{t('transfers.desc')}</DialogDescription>
        </DialogHeader>
        <div className='grid gap-3'>
          <Field label={t('common.account')}>
            <Input
              value={account}
              onChange={(e) => setAccount(e.target.value.toUpperCase())}
              list={listId}
              className='font-mono'
              placeholder='B0010000001'
            />
            <datalist id={listId}>
              {(accounts.data?.items ?? []).map((a) => (
                <option key={a.full_account} value={a.full_account}>
                  {a.name}
                </option>
              ))}
            </datalist>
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
          {assetKind === 'stock' ? (
            <Field
              label={t('transfers.costBasis')}
              error={
                basisCheck === 'invalid'
                  ? reasonText('cost_basis_invalid', lang)
                  : undefined
              }
              hint={
                <>
                  {kind === 'allocate'
                    ? t('transfers.costBasisHintAllocate')
                    : t('transfers.costBasisHintRecall')}
                  {basis.prefilled ? (
                    <span className='block'>
                      {markHit?.tsUs
                        ? t('transfers.costBasisPrefilledAt', {
                            time: formatMonthDayTimeUs(markHit.tsUs),
                          })
                        : t('transfers.costBasisPrefilled')}
                    </span>
                  ) : null}
                </>
              }
            >
              <Input
                value={basis.value}
                onChange={(e) => setBasisEdit({ key, value: e.target.value })}
                inputMode='decimal'
                className='font-mono'
                placeholder='0.00'
              />
            </Field>
          ) : null}
          {kind === 'recall' ? (
            <>
              <Label className='flex items-center gap-2 font-normal'>
                <Checkbox
                  checked={zeroing}
                  onCheckedChange={(v) => setZeroing(v === true)}
                />
                {t('transfers.zeroing')}
              </Label>
              <Field label={t('transfers.partialPolicy')}>
                <OptionSelect
                  value={policy}
                  onChange={(v) => setPolicy(v as typeof policy)}
                  options={[
                    { value: 'allow', label: t('transfers.partialAllow') },
                    { value: 'deny', label: t('transfers.partialDeny') },
                  ]}
                />
              </Field>
            </>
          ) : null}
          <Field label={t('common.reasonOptional')}>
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
            {kind === 'allocate'
              ? t('transfers.allocate')
              : t('transfers.recall')}
          </SubmitButton>
        </DialogFooter>
      </DialogContent>
    </Dialog>
  )
}
