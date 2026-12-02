import { useState } from 'react'
import { useT } from '@/i18n/provider'
import { orDash, TRANSFER_PNL_CCY } from '@/lib/cost-basis'
import { errorCode, reasonText } from '@/lib/errors'
import { assetLabel, formatAmount, formatQty } from '@/lib/money'
import { dayToUs, formatDay, formatUs } from '@/lib/time'
import type {
  LedgerEventRow,
  LedgerLotRow,
  LedgerPostingRow,
  LedgerTxnDetail,
  TransferKind,
  TransferState,
} from '@/lib/types'
import { useCcyName } from '@/hooks/use-ccy-name'
import { useFundColumn } from '@/hooks/use-fund-column'
import { useFundLabel } from '@/hooks/use-fund-label'
import { useInstruments } from '@/hooks/use-instruments'
import { useManagerList, useManagerQuery } from '@/hooks/use-manager'
import { Alert, AlertTitle } from '@/components/ui/alert'
import { Input } from '@/components/ui/input'
import {
  Sheet,
  SheetContent,
  SheetDescription,
  SheetHeader,
  SheetTitle,
} from '@/components/ui/sheet'
import { ToneBadge, TransferStateBadge } from '@/components/badges'
import { ErrorAlert } from '@/components/error-alert'
import { FundSelect, KeyValues, OptionSelect } from '@/components/fields'
import { PageShell } from '@/components/layout/page-shell'
import { Money, Quantity } from '@/components/money'
import { SimpleTable, type Column } from '@/components/simple-table'
import { InstrumentHint } from '@/features/instruments/parts'
import { TransferPnlCell } from '@/features/transfers/transfer-table'

const KINDS: TransferKind[] = [
  'fund',
  'defund',
  'allocate',
  'recall',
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

export function Ledger({
  initialFund,
  initialTxn,
}: {
  initialFund?: string
  initialTxn?: string
}) {
  const { t, lang } = useT()
  const ccyName = useCcyName()
  const { label } = useInstruments()
  const fundColumn = useFundColumn<LedgerEventRow>((r) => r.fund_code)
  const [fund, setFund] = useState(initialFund ?? '')
  const [account, setAccount] = useState('')
  const [kind, setKind] = useState('')
  const [state, setState] = useState('')
  const [assetKind, setAssetKind] = useState('')
  const [symbolOrCcy, setSymbolOrCcy] = useState('')
  const [from, setFrom] = useState('')
  const [to, setTo] = useState('')
  const [txn, setTxn] = useState<string | null>(initialTxn ?? null)
  const sym = symbolOrCcy.trim().toUpperCase()
  const list = useManagerList<LedgerEventRow>('ledger.list', {
    fund,
    account: /^[0-9A-Z]{4}\d{7}$/.test(account.trim().toUpperCase())
      ? account.trim().toUpperCase()
      : undefined,
    kind,
    state,
    asset_kind: assetKind,
    ccy: /^[A-Z]{3}$/.test(sym) ? sym : undefined,
    symbol: /^\d{6}$/.test(sym) ? sym : undefined,
    from_us: dayToUs(from),
    to_us: dayToUs(to, true),
  })

  const columns: Column<LedgerEventRow>[] = [
    {
      id: 'time',
      header: t('common.time'),
      cell: (r) => formatUs(r.ts_us, lang),
    },
    {
      id: 'event',
      header: t('ledger.event'),
      cell: (r) => t(`ledger.event.${r.event_kind}`),
    },
    {
      id: 'kind',
      header: t('common.kind'),
      cell: (r) => t(`transfers.kind.${r.txn_kind}`),
    },
    ...fundColumn,
    {
      id: 'holders',
      header: `${t('common.from')} → ${t('common.to')}`,
      cell: (r) => (
        <span className='font-mono text-xs'>{`${r.from_holder} → ${r.to_holder}`}</span>
      ),
    },
    {
      id: 'asset',
      header: t('common.asset'),
      cell: (r) => assetLabel(r, ccyName, label),
    },
    {
      id: 'req',
      header: t('transfers.requested'),
      className: 'text-end',
      cell: (r) => (
        <Quantity asset={r} minor={r.req_amount_minor} qty={r.req_qty} />
      ),
    },
    {
      id: 'applied',
      header: `${t('transfers.applied')} / ${t('transfers.cut')}`,
      className: 'text-end',
      cell: (r) =>
        r.applied_amount_minor == null &&
        r.applied_qty == null &&
        r.cut_amount_minor == null &&
        r.cut_qty == null ? (
          '—'
        ) : (
          <span>
            <Quantity
              asset={r}
              minor={r.applied_amount_minor}
              qty={r.applied_qty}
            />{' '}
            / <Quantity asset={r} minor={r.cut_amount_minor} qty={r.cut_qty} />
          </span>
        ),
    },
    {
      id: 'state',
      header: t('common.state'),
      cell: (r) => <TransferStateBadge state={r.state_to} />,
    },
    {
      id: 'transferPnl',
      header: t('transfers.transferPnl'),
      className: 'text-end',
      cell: (r) => <TransferPnlCell value={r.transfer_pnl} />,
    },
    {
      id: 'gen',
      header: t('common.generation'),
      cell: (r) => r.generation ?? '—',
    },
    {
      id: 'source',
      header: t('ledger.source'),
      cell: (r) => t(`ledger.source.${r.source}`),
    },
    {
      id: 'reason',
      header: t('common.reason'),
      cell: (r) =>
        r.reason_code
          ? reasonText(r.reason_code, lang)
          : (r.reason_text ?? '—'),
    },
    {
      id: 'replay',
      header: '',
      cell: (r) =>
        r.pending_replay ? (
          <ToneBadge tone='muted'>{t('transfers.pendingReplay')}</ToneBadge>
        ) : null,
    },
  ]

  const unavailable = errorCode(list.error) === 6100

  return (
    <PageShell title={t('ledger.title')} desc={t('ledger.desc')}>
      <div className='mb-3 flex flex-wrap gap-2'>
        <FundSelect value={fund} onChange={setFund} allowAll />
        <Input
          value={account}
          onChange={(e) => setAccount(e.target.value)}
          placeholder={t('common.account')}
          className='h-9 w-40 font-mono'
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
        <OptionSelect
          value={assetKind}
          onChange={setAssetKind}
          allLabel={t('common.all')}
          options={[
            { value: 'cash', label: t('common.cash') },
            { value: 'stock', label: t('common.stock') },
          ]}
        />
        <Input
          value={symbolOrCcy}
          onChange={(e) => setSymbolOrCcy(e.target.value)}
          placeholder={`${t('common.currency')} / ${t('common.symbol')}`}
          className='h-9 w-36 font-mono'
        />
        <InstrumentHint symbol={sym} className='self-center' />
        <Input
          type='date'
          value={from}
          onChange={(e) => setFrom(e.target.value)}
          className='h-9 w-40'
          aria-label={t('common.fromDate')}
        />
        <Input
          type='date'
          value={to}
          onChange={(e) => setTo(e.target.value)}
          className='h-9 w-40'
          aria-label={t('common.toDate')}
        />
      </div>
      {unavailable ? (
        <Alert className='mb-3 border-amber-500/50 text-amber-800 dark:text-amber-200'>
          <AlertTitle>{t('ledger.unavailable')}</AlertTitle>
        </Alert>
      ) : null}
      <SimpleTable
        columns={columns}
        rows={list.rows}
        rowKey={(r) => r.event_uid}
        loading={list.isLoading}
        error={unavailable ? null : list.error}
        onRowClick={(r) => setTxn(r.txn_uid)}
        hasMore={list.hasNextPage}
        loadingMore={list.isFetchingNextPage}
        onLoadMore={() => void list.fetchNextPage()}
      />
      <TxnSheet txn={txn} onClose={() => setTxn(null)} />
    </PageShell>
  )
}

/** One transaction: its row, every event, the postings and the lot moves. */
function TxnSheet({
  txn,
  onClose,
}: {
  txn: string | null
  onClose: () => void
}) {
  const { t, lang } = useT()
  const fundName = useFundLabel()
  const ccyName = useCcyName()
  const { label } = useInstruments()
  const q = useManagerQuery<LedgerTxnDetail>(
    'ledger.get',
    { txn_uid: txn ?? '' },
    { enabled: !!txn }
  )
  const d = q.data && q.data.txn.txn_uid === txn ? q.data : undefined
  // Allocations and recalls of shares name a cost basis and book a bank transfer PnL.
  const sharesAtBasis =
    !!d &&
    d.txn.asset_kind === 'stock' &&
    (d.txn.kind === 'allocate' || d.txn.kind === 'recall')

  const postingCols: Column<LedgerPostingRow>[] = [
    { id: 'seq', header: '#', cell: (p) => p.posting_seq },
    {
      id: 'holder',
      header: t('ledger.holder'),
      cell: (p) => <span className='font-mono text-xs'>{p.holder}</span>,
    },
    {
      id: 'bucket',
      header: t('ledger.bucket'),
      cell: (p) => t(`ledger.bucket.${p.bucket}`),
    },
    {
      id: 'asset',
      header: t('common.asset'),
      cell: (p) => assetLabel(p, ccyName, label),
    },
    {
      id: 'delta',
      header: t('ledger.delta'),
      className: 'text-end',
      cell: (p) =>
        p.asset_kind === 'cash' ? (
          <Money minor={p.delta_minor} ccy={p.ccy} />
        ) : (
          <span className='font-mono'>{formatQty(p.delta_qty)}</span>
        ),
    },
  ]
  const lotCols: Column<LedgerLotRow>[] = [
    { id: 'seq', header: '#', cell: (l) => l.lot_seq },
    {
      id: 'batch',
      header: t('bank.batch'),
      cell: (l) => <span className='font-mono'>{l.batch_id}</span>,
    },
    {
      id: 'qty',
      header: t('common.qty'),
      cell: (l) => formatQty(l.qty),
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
    <Sheet open={!!txn} onOpenChange={(o) => !o && onClose()}>
      <SheetContent className='w-full overflow-y-auto sm:max-w-2xl'>
        <SheetHeader>
          <SheetTitle>
            {t('ledger.txn')} <span className='font-mono text-sm'>{txn}</span>
          </SheetTitle>
          <SheetDescription>
            {d
              ? `${t(`transfers.kind.${d.txn.kind}`)} · ${fundName(d.txn.fund_code)}`
              : t('common.loading')}
          </SheetDescription>
        </SheetHeader>
        <div className='space-y-5 px-4 pb-8'>
          {q.error ? <ErrorAlert error={q.error} /> : null}
          {d ? (
            <>
              <KeyValues
                items={[
                  [
                    t('common.state'),
                    <TransferStateBadge key='s' state={d.state.state} />,
                  ],
                  [
                    `${t('common.from')} → ${t('common.to')}`,
                    <span
                      key='h'
                      className='font-mono text-xs'
                    >{`${d.txn.from_holder} → ${d.txn.to_holder}`}</span>,
                  ],
                  [t('common.asset'), assetLabel(d.txn, ccyName, label)],
                  [
                    t('transfers.requested'),
                    d.txn.zeroing ? (
                      t('transfers.zeroing')
                    ) : (
                      <Quantity
                        key='q'
                        asset={d.txn}
                        minor={d.txn.req_amount_minor}
                        qty={d.txn.req_qty}
                      />
                    ),
                  ],
                  [
                    t('transfers.applied'),
                    <Quantity
                      key='a'
                      asset={d.txn}
                      minor={d.state.applied_amount_minor}
                      qty={d.state.applied_qty}
                    />,
                  ],
                  [
                    t('transfers.cut'),
                    <Quantity
                      key='c'
                      asset={d.txn}
                      minor={d.state.cut_amount_minor}
                      qty={d.state.cut_qty}
                    />,
                  ],
                  ...(sharesAtBasis
                    ? ([
                        [
                          t('transfers.costBasis'),
                          <span key='b' className='font-mono'>
                            {orDash(d.txn.basis_px)}
                          </span>,
                        ],
                        [
                          t('transfers.transferPnl'),
                          <TransferPnlCell
                            key='p'
                            value={d.state.transfer_pnl}
                          />,
                        ],
                      ] as [React.ReactNode, React.ReactNode][])
                    : []),
                  [t('common.generation'), d.state.generation ?? '—'],
                  [
                    t('common.actor'),
                    `${d.txn.actor_username} (${t(`role.${d.txn.actor_role}`)})`,
                  ],
                  [
                    t('common.requestId'),
                    <span key='r' className='font-mono text-xs'>
                      {d.txn.request_id}
                    </span>,
                  ],
                  [t('common.reason'), d.txn.reason || '—'],
                  [t('common.created'), formatUs(d.txn.created_us, lang)],
                  ...(d.txn.reverses_txn_uid
                    ? ([
                        [
                          t('bank.reverse'),
                          <span key='rv' className='font-mono text-xs'>
                            {d.txn.reverses_txn_uid}
                          </span>,
                        ],
                      ] as [React.ReactNode, React.ReactNode][])
                    : []),
                ]}
              />
              {d.pending_replay ? (
                <ToneBadge tone='muted'>
                  {t('transfers.pendingReplay')}
                </ToneBadge>
              ) : null}
              <section className='space-y-2'>
                <h4 className='font-medium'>{t('ledger.events')}</h4>
                <ol className='space-y-2 border-s ps-4'>
                  {d.events.map((e) => (
                    <li key={e.event_uid} className='text-sm'>
                      <p className='font-medium'>
                        {t(`ledger.event.${e.event_kind}`)}{' '}
                        <span className='text-xs font-normal text-muted-foreground'>
                          {formatUs(e.ts_us, lang)} ·{' '}
                          {t(`ledger.source.${e.source}`)}
                          {e.generation != null
                            ? ` · ${t('common.generation')} ${e.generation}`
                            : ''}
                        </span>
                      </p>
                      <p className='text-xs text-muted-foreground'>
                        {t(`transfers.state.${e.state_from}`)} →{' '}
                        {t(`transfers.state.${e.state_to}`)}
                        {e.reason_code
                          ? ` · ${reasonText(e.reason_code, lang)}`
                          : ''}
                        {e.transfer_pnl != null && e.transfer_pnl !== ''
                          ? ` · ${t('transfers.transferPnl')} ${formatAmount(e.transfer_pnl, TRANSFER_PNL_CCY)}`
                          : ''}
                      </p>
                    </li>
                  ))}
                </ol>
              </section>
              <section className='space-y-2'>
                <h4 className='font-medium'>{t('ledger.postings')}</h4>
                <SimpleTable
                  columns={postingCols}
                  rows={d.postings}
                  rowKey={(p) => p.posting_uid}
                />
              </section>
              {d.lots.length > 0 ? (
                <section className='space-y-2'>
                  <h4 className='font-medium'>{t('ledger.lots')}</h4>
                  <SimpleTable
                    columns={lotCols}
                    rows={d.lots}
                    rowKey={(l) => l.lot_move_uid}
                  />
                </section>
              ) : null}
            </>
          ) : null}
        </div>
      </SheetContent>
    </Sheet>
  )
}
