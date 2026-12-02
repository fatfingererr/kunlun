import { useState } from 'react'
import { Link, useNavigate } from '@tanstack/react-router'
import { Plus, X } from 'lucide-react'
import { useT } from '@/i18n/provider'
import type { TaskState, TaskStatus, TaskSummary } from '@/lib/types'
import { useFundColumn } from '@/hooks/use-fund-column'
import { useInstruments } from '@/hooks/use-instruments'
import { useManagerList } from '@/hooks/use-manager'
import { Button } from '@/components/ui/button'
import { Input } from '@/components/ui/input'
import { Label } from '@/components/ui/label'
import { Switch } from '@/components/ui/switch'
import { ToneBadge } from '@/components/badges'
import { FundSelect, OptionSelect } from '@/components/fields'
import { PageShell } from '@/components/layout/page-shell'
import { SimpleTable, type Column } from '@/components/simple-table'
import { ProgressBar, TaskStateBadge } from './parts'
import { TaskDialog } from './task-dialog'
import { useGoalsText } from './use-task-text'

const STATES: TaskState[] = ['open', 'closed']
const STATUSES: TaskStatus[] = ['in_progress', 'achieved', 'missed']

/** Initial filters of the task list (from the address). */
export type TaskFilters = {
  fund?: string
  state?: string
  status?: string
  search?: string
  account?: string
}

/** `11-15` of `2026-11-15`. */
function shortDay(day: string | null | undefined): string {
  return day ? day.slice(5) : '—'
}

/**
 * The tasks of the funds the session sees (`task.list`, nearest deadline first): goals, deadline,
 * progress of the accounts, the newest daily judgement, revision and who assigned it. Removed tasks
 * are left out unless `显示已撤销` is on. `fund` fixes the fund.
 */
export function TaskList({
  fund,
  initial,
}: {
  fund?: string
  initial?: TaskFilters
}) {
  const { t } = useT()
  const navigate = useNavigate()
  const goalsText = useGoalsText()
  const { label } = useInstruments()
  const [fundFilter, setFundFilter] = useState(initial?.fund ?? '')
  const [state, setState] = useState(
    initial?.state ?? (initial?.account ? '' : 'open')
  )
  const [status, setStatus] = useState(initial?.status ?? '')
  const [search, setSearch] = useState(initial?.search ?? '')
  const [account, setAccount] = useState(initial?.account ?? '')
  const [showRemoved, setShowRemoved] = useState(false)
  const list = useManagerList<TaskSummary>('task.list', {
    fund: fund ?? fundFilter,
    state,
    status,
    search: search.trim(),
    account,
    include_removed: showRemoved || undefined,
  })
  const fundColumn = useFundColumn<TaskSummary>((s) => s.fund)

  const deadlineCell = (s: TaskSummary) => {
    const left =
      s.state !== 'open'
        ? null
        : s.days_left > 0
          ? t('task.daysLeft', { n: s.days_left })
          : s.days_left === 0
            ? t('task.dueToday')
            : t('task.overdue')
    return (
      <div className='leading-tight'>
        <span className='font-mono'>{s.deadline}</span>
        {left ? (
          <span className='ms-1 text-xs text-muted-foreground'>({left})</span>
        ) : null}
        {s.last_trading_day && s.last_trading_day !== s.deadline ? (
          <div className='text-xs text-muted-foreground'>
            {t('task.lastTradingDay', { day: shortDay(s.last_trading_day) })}
          </div>
        ) : null}
      </div>
    )
  }

  const columns: Column<TaskSummary>[] = [
    {
      id: 'id',
      header: t('task.col.id'),
      cell: (s) => (
        <Link
          to='/tasks/$taskId'
          params={{ taskId: String(s.task_id) }}
          className='font-mono font-medium underline-offset-4 hover:underline'
          onClick={(e) => e.stopPropagation()}
        >
          #{s.task_id}
        </Link>
      ),
    },
    {
      id: 'instrument',
      header: t('common.instrument'),
      cell: (s) => label(s.symbol, s.market, s.symbol_name),
    },
    ...fundColumn,
    {
      id: 'goals',
      header: t('task.col.goals'),
      cell: (s) => (
        <span className='text-xs whitespace-normal'>
          {goalsText(s.goals, s.market, s.ccy)}
        </span>
      ),
    },
    { id: 'deadline', header: t('task.col.deadline'), cell: deadlineCell },
    {
      id: 'progress',
      header: t('task.col.progress'),
      cell: (s) =>
        s.state === 'removed' ? (
          <TaskStateBadge state='removed' />
        ) : (
          <div className='flex items-center gap-2'>
            <ProgressBar counts={s.counts} />
            {s.state === 'closed' ? <TaskStateBadge state='closed' /> : null}
          </div>
        ),
    },
    {
      id: 'lastEval',
      header: t('task.col.lastEval'),
      cell: (s) =>
        s.last_eval_day ? (
          <span className='font-mono text-xs'>
            {t('task.evalAt', { day: shortDay(s.last_eval_day) })}
          </span>
        ) : (
          '—'
        ),
    },
    {
      id: 'rev',
      header: t('task.col.rev'),
      cell: (s) => <span className='font-mono'>r{s.rev}</span>,
    },
    {
      id: 'by',
      header: t('task.col.createdBy'),
      cell: (s) => s.created_by || '—',
    },
  ]

  return (
    <>
      <div className='mb-3 flex flex-wrap items-center gap-2'>
        {!fund ? (
          <FundSelect value={fundFilter} onChange={setFundFilter} allowAll />
        ) : null}
        <OptionSelect
          value={state}
          onChange={setState}
          allLabel={`${t('task.filter.state')}: ${t('common.all')}`}
          options={STATES.map((s) => ({
            value: s,
            label: t(`task.state.${s}`),
          }))}
        />
        <OptionSelect
          value={status}
          onChange={setStatus}
          allLabel={`${t('task.filter.status')}: ${t('common.all')}`}
          options={STATUSES.map((s) => ({
            value: s,
            label: `${t('task.filter.status')}: ${t(`task.status.${s}`)}`,
          }))}
        />
        <Input
          value={search}
          onChange={(e) => setSearch(e.target.value)}
          placeholder={t('task.searchHint')}
          className='h-9 w-56'
        />
        {account ? (
          <ToneBadge tone='info' className='gap-1'>
            <span className='font-mono'>{account}</span>
            <button
              type='button'
              onClick={() => setAccount('')}
              aria-label={t('task.clear')}
            >
              <X className='size-3' />
            </button>
          </ToneBadge>
        ) : null}
        <Label className='ms-auto flex items-center gap-2 font-normal'>
          <Switch
            checked={showRemoved}
            onCheckedChange={(on) => {
              setShowRemoved(on)
              if (on) setState('')
            }}
          />
          {t('task.showRemoved')}
        </Label>
      </div>
      <SimpleTable
        columns={columns}
        rows={list.rows}
        rowKey={(s) => String(s.task_id)}
        loading={list.isLoading}
        error={list.error}
        empty={t('task.empty')}
        onRowClick={(s) =>
          void navigate({
            to: '/tasks/$taskId',
            params: { taskId: String(s.task_id) },
          })
        }
        hasMore={list.hasNextPage}
        loadingMore={list.isFetchingNextPage}
        onLoadMore={() => void list.fetchNextPage()}
      />
    </>
  )
}

/** A fund's tasks with a button to assign a new one (the fund page's tab). */
export function FundTasks({ fund }: { fund: string }) {
  const { t } = useT()
  const [creating, setCreating] = useState(false)
  return (
    <div className='space-y-3'>
      <div className='flex justify-end'>
        <Button size='sm' onClick={() => setCreating(true)}>
          <Plus />
          {t('task.new')}
        </Button>
      </div>
      <TaskList fund={fund} />
      {creating ? (
        <TaskDialog fund={fund} onClose={() => setCreating(false)} />
      ) : null}
    </div>
  )
}

/** The task page: the list and the button to assign a new task. */
export function Tasks({ initial }: { initial?: TaskFilters }) {
  const { t } = useT()
  const [creating, setCreating] = useState(false)
  return (
    <PageShell
      title={t('task.title')}
      desc={t('task.desc')}
      actions={
        <Button size='sm' onClick={() => setCreating(true)}>
          <Plus />
          {t('task.new')}
        </Button>
      }
    >
      <TaskList initial={initial} />
      {creating ? (
        <TaskDialog fund={initial?.fund} onClose={() => setCreating(false)} />
      ) : null}
    </PageShell>
  )
}
