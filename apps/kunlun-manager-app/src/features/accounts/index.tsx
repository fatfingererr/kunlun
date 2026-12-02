import { useState } from 'react'
import { Link } from '@tanstack/react-router'
import { MoreHorizontal, Plus } from 'lucide-react'
import { useT } from '@/i18n/provider'
import { useSession } from '@/stores/session'
import { formatUs } from '@/lib/time'
import type { AccountStatus, AccountView, StoreMode } from '@/lib/types'
import { useManagerList } from '@/hooks/use-manager'
import { Button } from '@/components/ui/button'
import {
  DropdownMenu,
  DropdownMenuContent,
  DropdownMenuItem,
  DropdownMenuSeparator,
  DropdownMenuTrigger,
} from '@/components/ui/dropdown-menu'
import { Input } from '@/components/ui/input'
import { StatusBadge, ToneBadge } from '@/components/badges'
import { FundSelect, OptionSelect } from '@/components/fields'
import { PageShell } from '@/components/layout/page-shell'
import { SimpleTable, type Column } from '@/components/simple-table'
import {
  TempPasswordDialog,
  type TempPassword,
} from '@/components/temp-password-dialog'
import {
  AccountCloseDialog,
  AccountCreateDialog,
  AccountEditDialog,
  AccountResetDialog,
  AccountStatusDialog,
  EmergencySuspendDialog,
} from './account-dialogs'

/** Store modes in which a suspension cannot be written and goes through the emergency channel. */
const EMERGENCY_MODES: StoreMode[] = [
  'data_unavailable',
  'data_starting',
  'in_doubt',
]

type Action = {
  kind: 'edit' | 'suspend' | 'reactivate' | 'emergency' | 'reset' | 'close'
  account: AccountView
} | null

/** The account list with its actions; `fund` fixes the fund (fund detail page). */
export function AccountsView({ fund }: { fund?: string }) {
  const { t, lang } = useT()
  const role = useSession((s) => s.login?.session.user.role)
  const mode = useSession((s) => s.storeMode?.mode)
  const outage = !!mode && EMERGENCY_MODES.includes(mode)
  const [fundFilter, setFundFilter] = useState('')
  const [status, setStatus] = useState('')
  const [search, setSearch] = useState('')
  const list = useManagerList<AccountView>('account.list', {
    fund: fund ?? fundFilter,
    status,
    search: search.trim(),
  })
  const [creating, setCreating] = useState(false)
  const [action, setAction] = useState<Action>(null)
  const [tempPw, setTempPw] = useState<TempPassword | null>(null)

  const columns: Column<AccountView>[] = [
    {
      id: 'account',
      header: t('accounts.fullAccount'),
      cell: (a) => (
        <span className='font-mono font-medium'>{a.full_account}</span>
      ),
    },
    { id: 'name', header: t('common.name'), cell: (a) => a.name || '—' },
    {
      id: 'status',
      header: t('common.status'),
      cell: (a) =>
        a.pending_persist ? (
          <ToneBadge tone='warn'>{t('accounts.pendingPersist')}</ToneBadge>
        ) : (
          <StatusBadge status={a.status} />
        ),
    },
    {
      id: 'markets',
      header: t('accounts.markets'),
      cell: (a) => a.markets.map((m) => t(`market.${m}`)).join(', ') || '—',
    },
    {
      id: 'publish',
      header: t('nav.publish'),
      cell: (a) =>
        a.pending_publish ? (
          <ToneBadge tone='info'>{t('accounts.pendingPublish')}</ToneBadge>
        ) : a.published_generation != null ? (
          <span className='text-xs text-muted-foreground'>
            {t('accounts.published', { g: a.published_generation })}
          </span>
        ) : (
          '—'
        ),
    },
    {
      id: 'created',
      header: t('common.created'),
      cell: (a) => formatUs(a.created_us, lang),
    },
    {
      id: 'actions',
      header: '',
      cell: (a) =>
        a.status === 'closed' ? null : (
          <DropdownMenu modal={false}>
            <DropdownMenuTrigger asChild>
              <Button variant='ghost' size='icon' className='size-8'>
                <MoreHorizontal className='size-4' />
              </Button>
            </DropdownMenuTrigger>
            <DropdownMenuContent align='end'>
              <DropdownMenuItem
                onClick={() => setAction({ kind: 'edit', account: a })}
              >
                {t('common.edit')}
              </DropdownMenuItem>
              {a.status === 'active' ? (
                <DropdownMenuItem
                  className='text-destructive'
                  onClick={() =>
                    setAction({
                      kind:
                        outage && role === 'admin' ? 'emergency' : 'suspend',
                      account: a,
                    })
                  }
                >
                  {outage && role === 'admin'
                    ? t('accounts.emergencyTitle')
                    : t('accounts.suspend')}
                </DropdownMenuItem>
              ) : (
                <DropdownMenuItem
                  onClick={() => setAction({ kind: 'reactivate', account: a })}
                >
                  {t('accounts.reactivate')}
                </DropdownMenuItem>
              )}
              <DropdownMenuItem
                onClick={() => setAction({ kind: 'reset', account: a })}
              >
                {t('accounts.resetPassword')}
              </DropdownMenuItem>
              <DropdownMenuSeparator />
              <DropdownMenuItem asChild>
                <Link to='/pnl/$account' params={{ account: a.full_account }}>
                  {t('pnl.detail')}
                </Link>
              </DropdownMenuItem>
              <DropdownMenuItem asChild>
                <Link to='/transfers' search={{ account: a.full_account }}>
                  {t('nav.transfers')}
                </Link>
              </DropdownMenuItem>
              <DropdownMenuItem asChild>
                <Link to='/risk/$account' params={{ account: a.full_account }}>
                  {t('risk.settings')}
                </Link>
              </DropdownMenuItem>
              <DropdownMenuItem asChild>
                <Link to='/tasks' search={{ account: a.full_account }}>
                  {t('task.viewTasks')}
                </Link>
              </DropdownMenuItem>
              <DropdownMenuSeparator />
              <DropdownMenuItem
                className='text-destructive'
                onClick={() => setAction({ kind: 'close', account: a })}
              >
                {t('accounts.close')}
              </DropdownMenuItem>
            </DropdownMenuContent>
          </DropdownMenu>
        ),
    },
  ]

  const statusOptions: { value: AccountStatus; label: string }[] = [
    { value: 'active', label: t('status.active') },
    { value: 'suspended', label: t('status.suspended') },
    { value: 'closed', label: t('status.closed') },
  ]

  return (
    <>
      <div className='mb-3 flex flex-wrap items-center gap-2'>
        {!fund ? (
          <FundSelect value={fundFilter} onChange={setFundFilter} allowAll />
        ) : null}
        <OptionSelect
          value={status}
          onChange={setStatus}
          allLabel={t('common.all')}
          options={statusOptions}
        />
        <Input
          value={search}
          onChange={(e) => setSearch(e.target.value)}
          placeholder={t('accounts.searchHint')}
          className='h-9 w-56'
        />
        <div className='ms-auto'>
          <Button onClick={() => setCreating(true)}>
            <Plus /> {t('accounts.create')}
          </Button>
        </div>
      </div>
      <SimpleTable
        columns={columns}
        rows={list.rows}
        rowKey={(a) => a.full_account}
        loading={list.isLoading}
        error={list.error}
        hasMore={list.hasNextPage}
        loadingMore={list.isFetchingNextPage}
        onLoadMore={() => void list.fetchNextPage()}
      />
      <AccountCreateDialog
        open={creating}
        onOpenChange={setCreating}
        fund={fund}
        onTempPassword={setTempPw}
      />
      {action?.kind === 'edit' ? (
        <AccountEditDialog
          account={action.account}
          onClose={() => setAction(null)}
        />
      ) : null}
      {action?.kind === 'suspend' || action?.kind === 'reactivate' ? (
        <AccountStatusDialog
          account={action.account}
          target={action.kind === 'suspend' ? 'suspended' : 'active'}
          managerDuringOutage={outage && role !== 'admin'}
          onClose={() => setAction(null)}
        />
      ) : null}
      {action?.kind === 'emergency' ? (
        <EmergencySuspendDialog
          account={action.account}
          onClose={() => setAction(null)}
        />
      ) : null}
      {action?.kind === 'reset' ? (
        <AccountResetDialog
          account={action.account}
          onClose={() => setAction(null)}
          onTempPassword={setTempPw}
        />
      ) : null}
      {action?.kind === 'close' ? (
        <AccountCloseDialog
          account={action.account}
          onClose={() => setAction(null)}
        />
      ) : null}
      <TempPasswordDialog value={tempPw} onClose={() => setTempPw(null)} />
    </>
  )
}

export function Accounts() {
  const { t } = useT()
  return (
    <PageShell title={t('accounts.title')} desc={t('accounts.desc')}>
      <AccountsView />
    </PageShell>
  )
}
