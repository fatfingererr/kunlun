import { useCallback, useMemo, useState } from 'react'
import { Link } from '@tanstack/react-router'
import { Loader2 } from 'lucide-react'
import { toast } from 'sonner'
import { useT } from '@/i18n/provider'
import { reasonText } from '@/lib/errors'
import {
  allMet,
  GOAL_KINDS,
  goalChecksFor,
  holdingOf,
  TASK_LIVE_REFRESH_MS,
} from '@/lib/tasks'
import { formatMs, formatUs } from '@/lib/time'
import type {
  AccountStatus,
  AccountView,
  GoalKind,
  Page,
  TaskAssignmentView,
  TaskView,
} from '@/lib/types'
import { useFundLabel } from '@/hooks/use-fund-label'
import { useInstruments } from '@/hooks/use-instruments'
import { useManagerMutation, useManagerQuery } from '@/hooks/use-manager'
import { Button } from '@/components/ui/button'
import { Card, CardContent, CardHeader, CardTitle } from '@/components/ui/card'
import { Input } from '@/components/ui/input'
import { Label } from '@/components/ui/label'
import { Switch } from '@/components/ui/switch'
import { StatusBadge, ToneBadge } from '@/components/badges'
import { ConfirmDialog } from '@/components/confirm-dialog'
import { ErrorAlert } from '@/components/error-alert'
import { Field, KeyValues } from '@/components/fields'
import { PageShell } from '@/components/layout/page-shell'
import { SimpleTable, type Column } from '@/components/simple-table'
import {
  GoalLines,
  ProgressBar,
  TaskStateBadge,
  TaskStatusBadge,
  WriteError,
} from './parts'
import { TaskDialog } from './task-dialog'
import { RevisionHistory } from './task-history'
import { DailyProgress } from './task-progress'
import { useGoalsText } from './use-task-text'

type RemoveTarget = { kind: 'task' } | { kind: 'account'; account: string }

/**
 * One task: its goals and deadline, every account with the 08:00 judgement (the close of the day
 * before) and the live position against the goals (`task.get` with `live`, refreshed every 30 s),
 * the daily progress and the revision history. A manager changes the task, removes an account or
 * removes the whole task from here.
 */
export function TaskDetail({ taskId }: { taskId: number }) {
  const { t, lang } = useT()
  const fundLabel = useFundLabel()
  const goalsText = useGoalsText()
  const { label } = useInstruments()
  const [showRemoved, setShowRemoved] = useState(false)
  const [editing, setEditing] = useState(false)
  const [removing, setRemoving] = useState<RemoveTarget | null>(null)
  const [reason, setReason] = useState('')
  const q = useManagerQuery<TaskView>(
    'task.get',
    {
      task_id: taskId,
      live: true,
      include_removed: showRemoved || undefined,
    },
    { refetchInterval: TASK_LIVE_REFRESH_MS }
  )
  const view = q.data?.task_id === taskId ? q.data : undefined
  const accountsQ = useManagerQuery<Page<AccountView>>(
    'account.list',
    { fund: view?.fund, limit: 200 },
    { enabled: !!view }
  )
  const statusOf = useMemo(() => {
    const m = new Map<string, AccountStatus>()
    for (const a of accountsQ.data?.items ?? []) m.set(a.full_account, a.status)
    return m
  }, [accountsQ.data])
  const { refetch } = q
  const reload = useCallback(async () => (await refetch()).data, [refetch])

  const remove = useManagerMutation<TaskView>('task.remove', {
    onSuccess: (a, vars) => {
      const accounts = (vars as { accounts?: string[] }).accounts ?? []
      toast.success(
        accounts.length > 0
          ? t('task.accountRemoved', {
              account: accounts[0],
              id: a.result.task_id,
            })
          : t('task.removedToast', { id: a.result.task_id })
      )
      setRemoving(null)
      setReason('')
    },
  })

  const removed = view?.state === 'removed'
  const kinds: GoalKind[] = view ? GOAL_KINDS.filter((k) => view.goals[k]) : []

  const accountColumns = (v: TaskView): Column<TaskAssignmentView>[] => [
    {
      id: 'account',
      header: t('common.account'),
      cell: (a) => {
        const st = statusOf.get(a.full_account)
        return (
          <div className='leading-tight'>
            <span className='font-mono'>{a.full_account}</span>
            <span className='ms-1.5'>{a.account_name || ''}</span>
            {st && st !== 'active' ? (
              <div>
                {st === 'suspended' ? (
                  <ToneBadge tone='warn'>
                    {t('task.accountSuspended')}
                  </ToneBadge>
                ) : (
                  <StatusBadge status={st} />
                )}
              </div>
            ) : null}
          </div>
        )
      },
    },
    {
      id: 'status',
      header: t('common.status'),
      cell: (a) =>
        a.removed ? (
          <ToneBadge tone='muted'>
            {t('task.removedAt', { rev: a.removed_rev ?? '—' })}
          </ToneBadge>
        ) : (
          <div className='space-y-0.5'>
            <TaskStatusBadge status={a.status} />
            {a.status_rev !== v.rev ? (
              <div className='text-xs text-muted-foreground'>
                r{a.status_rev}
              </div>
            ) : null}
          </div>
        ),
    },
    {
      id: 'verdict',
      header: t('task.col.verdict'),
      cell: (a) => {
        const e = a.last_eval
        if (!e)
          return (
            <div className='text-xs text-muted-foreground'>
              <div>{t('task.notJudged')}</div>
              <div>{t('task.judgedFrom', { day: a.judged_from })}</div>
            </div>
          )
        const evalKinds = GOAL_KINDS.filter((k) => e.goals[k])
        return (
          <div className='space-y-1'>
            <GoalLines
              kinds={evalKinds}
              figures={{ qty: e.qty, value: e.value, avg_cost: e.avg_cost }}
              checks={e.goals}
              market={v.market}
              ccy={v.ccy}
            />
            <div className='flex flex-wrap items-center gap-1 text-xs text-muted-foreground'>
              {t('task.verdictOf', { day: e.day, rev: e.rev })}
              {e.late ? (
                <ToneBadge tone='warn'>{t('task.late')}</ToneBadge>
              ) : null}
              {!e.cost_exact ? (
                <ToneBadge tone='muted'>{t('task.costApprox')}</ToneBadge>
              ) : null}
            </div>
          </div>
        )
      },
    },
    {
      id: 'live',
      header: t('task.col.live'),
      cell: (a) => {
        if (a.removed) return '—'
        if (!a.live)
          return a.live_error ? (
            <span className='text-xs text-muted-foreground'>
              {t('task.liveUnavailable')}
            </span>
          ) : (
            '—'
          )
        const h = holdingOf(a.live)
        const checks = goalChecksFor(v.goals, h, a.live.goals)
        return (
          <div className='space-y-1'>
            <GoalLines
              kinds={kinds}
              figures={{ qty: h.qty, value: h.value, avg_cost: h.avg_cost }}
              checks={checks}
              market={v.market}
              ccy={v.ccy}
            />
            {a.status === 'in_progress' && allMet(checks) ? (
              <div className='text-xs text-emerald-600 dark:text-emerald-400'>
                {t('task.metPending')}
              </div>
            ) : null}
          </div>
        )
      },
    },
    {
      id: 'actions',
      header: '',
      cell: (a) =>
        a.removed || removed ? null : (
          <Button
            variant='ghost'
            size='sm'
            onClick={(e) => {
              e.stopPropagation()
              setRemoving({ kind: 'account', account: a.full_account })
            }}
          >
            {t('task.removeAccount')}
          </Button>
        ),
    },
  ]

  const title = view
    ? `${t('task.headline', { id: view.task_id })} · ${label(view.symbol, view.market, view.symbol_name)}`
    : t('task.headline', { id: taskId })

  const desc = view ? (
    <span className='flex flex-wrap items-center gap-x-3 gap-y-1 text-sm'>
      <span className='font-mono'>r{view.rev}</span>
      <TaskStateBadge state={view.state} />
      <span>
        {t('task.deadlineLine', { day: view.deadline })}
        {view.last_trading_day && view.last_trading_day !== view.deadline
          ? ` (${t('task.lastTradingDay', { day: view.last_trading_day })})`
          : null}
      </span>
      <span>{fundLabel(view.fund)}</span>
      {q.dataUpdatedAt ? (
        <span>{t('pnl.asOf', { time: formatMs(q.dataUpdatedAt, lang) })}</span>
      ) : null}
    </span>
  ) : (
    t('task.desc')
  )

  const lastRev = view?.last_revision

  return (
    <PageShell
      title={title}
      desc={desc}
      actions={
        <>
          <Button
            size='sm'
            onClick={() => setEditing(true)}
            disabled={!view || removed}
          >
            {t('task.edit')}
          </Button>
          <Button
            size='sm'
            variant='destructive'
            onClick={() => setRemoving({ kind: 'task' })}
            disabled={!view || removed}
          >
            {t('task.remove')}
          </Button>
          <Button asChild variant='outline' size='sm'>
            <Link to='/tasks'>{t('common.back')}</Link>
          </Button>
        </>
      }
    >
      {q.error ? <ErrorAlert error={q.error} className='mb-3' /> : null}
      {!view ? (
        q.isLoading ? (
          <Loader2 className='mx-auto mt-8 animate-spin text-muted-foreground' />
        ) : null
      ) : (
        <div className='space-y-6'>
          <Card className='gap-3'>
            <CardHeader>
              <CardTitle>{t('task.col.goals')}</CardTitle>
            </CardHeader>
            <CardContent>
              <KeyValues
                items={[
                  [
                    t('task.col.goals'),
                    <span key='g' className='font-medium'>
                      {goalsText(view.goals, view.market, view.ccy)}
                      <span className='ms-2 text-xs text-muted-foreground'>
                        {view.ccy}
                      </span>
                    </span>,
                  ],
                  [t('task.field.note'), view.note || '—'],
                  [
                    t('task.col.progress'),
                    <ProgressBar key='p' counts={view.counts} />,
                  ],
                  [
                    t('task.lastRevision'),
                    lastRev
                      ? [
                          `r${lastRev.rev}`,
                          formatUs(lastRev.at_us, lang),
                          lastRev.by ?? t('task.system'),
                          t(`task.op.${lastRev.op}`),
                          lastRev.reason
                            ? (reasonText(lastRev.reason, lang) ??
                              lastRev.reason)
                            : '',
                        ]
                          .filter(Boolean)
                          .join(' · ')
                      : '—',
                  ],
                  [
                    t('task.col.createdBy'),
                    `${view.created_by} · ${formatUs(view.created_us, lang)}`,
                  ],
                ]}
              />
            </CardContent>
          </Card>

          <Card className='gap-3'>
            <CardHeader className='flex flex-wrap items-center justify-between gap-2'>
              <CardTitle>{t('task.field.accounts')}</CardTitle>
              <Label className='flex items-center gap-2 font-normal'>
                <Switch
                  checked={showRemoved}
                  onCheckedChange={setShowRemoved}
                />
                {t('task.showRemovedAccounts')}
              </Label>
            </CardHeader>
            <CardContent className='space-y-3'>
              <SimpleTable
                columns={accountColumns(view)}
                rows={[
                  ...view.accounts,
                  ...(showRemoved ? (view.removed_accounts ?? []) : []),
                ]}
                rowKey={(a) => `${a.full_account}|${a.removed ? 'r' : ''}`}
                loading={q.isLoading}
              />
              <p className='text-xs text-muted-foreground'>
                {t('task.liveHint')}
              </p>
            </CardContent>
          </Card>

          <DailyProgress view={view} />
          <RevisionHistory view={view} />
        </div>
      )}

      {editing && view ? (
        <TaskDialog
          task={view}
          onClose={() => setEditing(false)}
          refetch={reload}
        />
      ) : null}

      <ConfirmDialog
        open={!!removing}
        onOpenChange={(o) => {
          if (!o && !remove.isPending) {
            setRemoving(null)
            remove.reset()
          }
        }}
        destructive
        title={
          removing?.kind === 'account'
            ? t('task.removeAccountTitle', { account: removing.account })
            : t('task.remove')
        }
        desc={
          removing?.kind === 'account'
            ? t('task.removeAccountDesc', {
                account: removing.account,
                id: taskId,
              })
            : t('task.removeDesc', { id: taskId })
        }
        confirmText={
          removing?.kind === 'account'
            ? t('task.removeAccount')
            : t('task.remove')
        }
        isLoading={remove.isPending}
        handleConfirm={() => {
          if (!view || !removing) return
          remove.mutate({
            task_id: view.task_id,
            rev: view.rev,
            ...(removing.kind === 'account'
              ? { accounts: [removing.account] }
              : {}),
            ...(reason.trim() ? { reason: reason.trim() } : {}),
          })
        }}
      >
        <div className='space-y-3'>
          <Field label={`${t('common.reason')} (${t('common.optional')})`}>
            <Input value={reason} onChange={(e) => setReason(e.target.value)} />
          </Field>
          <WriteError error={remove.error} onReload={() => void reload()} />
        </div>
      </ConfirmDialog>
    </PageShell>
  )
}
