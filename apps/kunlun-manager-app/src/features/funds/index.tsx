import { useState } from 'react'
import { Link } from '@tanstack/react-router'
import { Plus } from 'lucide-react'
import { useT } from '@/i18n/provider'
import { useSession } from '@/stores/session'
import { formatUs } from '@/lib/time'
import type { FundView } from '@/lib/types'
import { useManagerList } from '@/hooks/use-manager'
import { Button } from '@/components/ui/button'
import { StatusBadge } from '@/components/badges'
import { OptionSelect } from '@/components/fields'
import { PageShell } from '@/components/layout/page-shell'
import { SimpleTable, type Column } from '@/components/simple-table'
import {
  TempPasswordDialog,
  type TempPassword,
} from '@/components/temp-password-dialog'
import { FundCreateDialog, FundEditDialog } from './fund-dialogs'

export function Funds() {
  const { t, lang } = useT()
  const isAdmin = useSession((s) => s.login?.session.user.role === 'admin')
  const [status, setStatus] = useState('')
  const list = useManagerList<FundView>('fund.list', { status })
  const [creating, setCreating] = useState(false)
  const [editing, setEditing] = useState<FundView | null>(null)
  const [tempPw, setTempPw] = useState<TempPassword | null>(null)

  const columns: Column<FundView>[] = [
    {
      id: 'code',
      header: t('funds.code'),
      cell: (b) => (
        <Link
          to='/funds/$code'
          params={{ code: b.code }}
          className='font-mono font-medium underline-offset-4 hover:underline'
        >
          {b.code}
        </Link>
      ),
    },
    { id: 'name', header: t('common.name'), cell: (b) => b.name },
    {
      id: 'status',
      header: t('common.status'),
      cell: (b) => <StatusBadge status={b.status} />,
    },
    {
      id: 'managers',
      header: t('funds.managers'),
      cell: (b) => b.managers.map((m) => m.username).join(', ') || '—',
    },
    {
      id: 'accounts',
      header: t('funds.accountCount'),
      cell: (b) => b.account_count,
      className: 'text-end',
    },
    {
      id: 'next',
      header: t('funds.nextSeq'),
      cell: (b) => String(b.next_account_seq).padStart(7, '0'),
      className: 'font-mono',
    },
    {
      id: 'updated',
      header: t('common.updated'),
      cell: (b) => formatUs(b.updated_us, lang),
    },
  ]
  if (isAdmin) {
    columns.push({
      id: 'actions',
      header: t('common.actions'),
      cell: (b) => (
        <Button variant='ghost' size='sm' onClick={() => setEditing(b)}>
          {t('common.edit')}
        </Button>
      ),
    })
  }

  return (
    <PageShell
      title={t('funds.title')}
      desc={t('funds.desc')}
      actions={
        isAdmin ? (
          <Button onClick={() => setCreating(true)}>
            <Plus /> {t('funds.create')}
          </Button>
        ) : null
      }
    >
      <div className='mb-3 flex gap-2'>
        <OptionSelect
          value={status}
          onChange={setStatus}
          allLabel={t('common.all')}
          options={[
            { value: 'active', label: t('status.active') },
            { value: 'closed', label: t('status.closed') },
          ]}
        />
      </div>
      <SimpleTable
        columns={columns}
        rows={list.rows}
        rowKey={(b) => b.code}
        loading={list.isLoading}
        error={list.error}
        hasMore={list.hasNextPage}
        loadingMore={list.isFetchingNextPage}
        onLoadMore={() => void list.fetchNextPage()}
      />
      <FundCreateDialog
        open={creating}
        onOpenChange={setCreating}
        onTempPassword={setTempPw}
      />
      {editing ? (
        <FundEditDialog
          key={editing.code}
          fund={editing}
          onOpenChange={() => setEditing(null)}
        />
      ) : null}
      <TempPasswordDialog value={tempPw} onClose={() => setTempPw(null)} />
    </PageShell>
  )
}
