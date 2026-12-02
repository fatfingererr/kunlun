import { useT } from '@/i18n/provider'
import { orDash, TRANSFER_PNL_CCY } from '@/lib/cost-basis'
import { assetLabel } from '@/lib/money'
import { formatUs } from '@/lib/time'
import type { TransferView } from '@/lib/types'
import { useCcyName } from '@/hooks/use-ccy-name'
import { useFundColumn } from '@/hooks/use-fund-column'
import { useInstruments } from '@/hooks/use-instruments'
import { TransferStateBadge, ToneBadge } from '@/components/badges'
import { Amount, Quantity } from '@/components/money'
import { SimpleTable, type Column } from '@/components/simple-table'
import { accountOf } from './account-of'

export function TransferTable({
  rows,
  loading,
  error,
  compact,
  actions,
  hasMore,
  loadingMore,
  onLoadMore,
}: {
  rows: TransferView[]
  loading?: boolean
  error?: unknown
  compact?: boolean
  actions?: (v: TransferView) => React.ReactNode
  hasMore?: boolean
  loadingMore?: boolean
  onLoadMore?: () => void
}) {
  const { t, lang } = useT()
  const ccyName = useCcyName()
  const { label } = useInstruments()
  const fundColumn = useFundColumn<TransferView>((v) => v.txn.fund_code)
  const columns: Column<TransferView>[] = [
    {
      id: 'time',
      header: t('common.time'),
      cell: (v) => formatUs(v.txn.created_us, lang),
    },
    {
      id: 'kind',
      header: t('common.kind'),
      cell: (v) => t(`transfers.kind.${v.txn.kind}`),
    },
    ...fundColumn,
    {
      id: 'account',
      header: t('common.account'),
      cell: (v) => <span className='font-mono'>{accountOf(v) || '—'}</span>,
    },
    {
      id: 'asset',
      header: t('common.asset'),
      cell: (v) => assetLabel(v.txn, ccyName, label),
    },
    {
      id: 'req',
      header: t('transfers.requested'),
      className: 'text-end',
      cell: (v) =>
        v.txn.zeroing ? (
          <ToneBadge tone='info'>{t('transfers.zeroing')}</ToneBadge>
        ) : (
          <Quantity
            asset={v.txn}
            minor={v.txn.req_amount_minor}
            qty={v.txn.req_qty}
          />
        ),
    },
    {
      id: 'state',
      header: t('common.state'),
      cell: (v) => (
        <div className='flex items-center gap-1'>
          <TransferStateBadge state={v.state.state} />
          {v.pending_replay ? (
            <ToneBadge tone='muted'>{t('transfers.pendingReplay')}</ToneBadge>
          ) : null}
        </div>
      ),
    },
  ]
  if (!compact) {
    columns.push(
      {
        id: 'applied',
        header: t('transfers.applied'),
        className: 'text-end',
        cell: (v) =>
          v.state.applied_amount_minor == null &&
          v.state.applied_qty == null ? (
            '—'
          ) : (
            <Quantity
              asset={v.txn}
              minor={v.state.applied_amount_minor}
              qty={v.state.applied_qty}
            />
          ),
      },
      {
        id: 'cut',
        header: t('transfers.cut'),
        className: 'text-end',
        cell: (v) =>
          v.state.cut_amount_minor == null && v.state.cut_qty == null ? (
            '—'
          ) : (
            <Quantity
              asset={v.txn}
              minor={v.state.cut_amount_minor}
              qty={v.state.cut_qty}
            />
          ),
      },
      {
        id: 'basis',
        header: t('transfers.costBasis'),
        className: 'text-end font-mono',
        cell: (v) => orDash(v.txn.basis_px),
      },
      {
        id: 'transferPnl',
        header: t('transfers.transferPnl'),
        className: 'text-end',
        cell: (v) => <TransferPnlCell value={v.state.transfer_pnl} />,
      },
      {
        id: 'gen',
        header: t('common.generation'),
        cell: (v) => v.state.generation ?? '—',
      },
      {
        id: 'actor',
        header: t('common.actor'),
        cell: (v) => v.txn.actor_username,
      },
      {
        id: 'reason',
        header: t('common.reason'),
        cell: (v) => v.txn.reason || '—',
      },
      {
        id: 'txn',
        header: t('bank.txnUid'),
        cell: (v) => <span className='font-mono text-xs'>{v.txn.txn_uid}</span>,
      }
    )
  }
  if (actions) {
    columns.push({ id: 'actions', header: t('common.actions'), cell: actions })
  }
  return (
    <SimpleTable
      columns={columns}
      rows={rows}
      rowKey={(v) => v.txn.txn_uid}
      loading={loading}
      error={error}
      hasMore={hasMore}
      loadingMore={loadingMore}
      onLoadMore={onLoadMore}
    />
  )
}

/** A bank transfer PnL (CNY, coloured by its sign), or `—` for a transfer without one. */
export function TransferPnlCell({ value }: { value?: string | null }) {
  return value == null || value === '' ? (
    <span className='font-mono'>—</span>
  ) : (
    <Amount value={value} ccy={TRANSFER_PNL_CCY} />
  )
}
