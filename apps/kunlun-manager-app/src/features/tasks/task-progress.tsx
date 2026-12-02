import { useState } from 'react'
import {
  CartesianGrid,
  Legend,
  Line,
  LineChart,
  ReferenceLine,
  ResponsiveContainer,
  Tooltip,
  XAxis,
  YAxis,
} from 'recharts'
import { useT } from '@/i18n/provider'
import {
  evalAccounts,
  evalPoints,
  GOAL_KINDS,
  revisionSwitches,
} from '@/lib/tasks'
import type { GoalKind, TaskEvalRow, TaskView } from '@/lib/types'
import { useManagerList } from '@/hooks/use-manager'
import { Card, CardContent, CardHeader, CardTitle } from '@/components/ui/card'
import { ToneBadge } from '@/components/badges'
import { OptionSelect } from '@/components/fields'
import { SimpleTable, type Column } from '@/components/simple-table'
import { GoalLines, TaskStatusBadge } from './parts'
import { useFigureText } from './use-task-text'

/**
 * The daily judgements of a task (`task.history` with `kind` `evals`): for one account and one
 * goal kind, the figure judged each day against the goal of the revision that day applied, with a
 * vertical line where a new revision starts; below, the judgements of the account.
 */
export function DailyProgress({ view }: { view: TaskView }) {
  const { t } = useT()
  const figure = useFigureText()
  const list = useManagerList<TaskEvalRow>(
    'task.history',
    { task_id: view.task_id, kind: 'evals' },
    200
  )
  const accounts = [
    ...new Set([
      ...view.accounts.map((a) => a.full_account),
      ...evalAccounts(list.rows),
    ]),
  ]
  const kinds = GOAL_KINDS.filter(
    (k) => view.goals[k] || list.rows.some((r) => r.goals[k])
  )
  const [accountChoice, setAccount] = useState('')
  const [kindChoice, setKind] = useState('')
  const account = accounts.includes(accountChoice)
    ? accountChoice
    : (accounts[0] ?? '')
  const kind: GoalKind = kinds.includes(kindChoice as GoalKind)
    ? (kindChoice as GoalKind)
    : (kinds[0] ?? 'qty')
  const points = evalPoints(list.rows, account, kind, view.market)
  const switches = revisionSwitches(points)
  const rows = list.rows.filter((r) => r.full_account === account)
  const unit =
    kind !== 'qty' ? view.ccy : view.market === 'cna' ? t('task.unitLots') : ''
  const nameOf = (a: string) =>
    view.accounts.find((x) => x.full_account === a)?.account_name ?? ''

  const columns: Column<TaskEvalRow>[] = [
    {
      id: 'day',
      header: t('task.col.day'),
      cell: (r) => <span className='font-mono'>{r.eval_day}</span>,
    },
    {
      id: 'close',
      header: t('task.col.closeDay'),
      cell: (r) => <span className='font-mono text-xs'>{r.close_day}</span>,
    },
    {
      id: 'rev',
      header: t('task.col.rev'),
      cell: (r) => <span className='font-mono'>r{r.rev}</span>,
    },
    {
      id: 'figures',
      header: t('task.col.figures'),
      cell: (r) => (
        <GoalLines
          kinds={GOAL_KINDS.filter((k) => r.goals[k])}
          figures={{
            qty: r.figures.qty,
            value: r.figures.value,
            avg_cost: r.figures.avg_cost,
          }}
          checks={r.figures.goals}
          market={view.market}
          ccy={view.ccy}
        />
      ),
    },
    {
      id: 'status',
      header: t('common.status'),
      cell: (r) => (
        <div className='flex flex-wrap items-center gap-1'>
          {r.status_before !== r.status_after ? (
            <>
              <TaskStatusBadge status={r.status_before} />
              <span className='text-muted-foreground'>→</span>
            </>
          ) : null}
          <TaskStatusBadge status={r.status_after} />
          {r.late ? <ToneBadge tone='warn'>{t('task.late')}</ToneBadge> : null}
          {!r.cost_exact ? (
            <ToneBadge tone='muted'>{t('task.costApprox')}</ToneBadge>
          ) : null}
        </div>
      ),
    },
  ]

  return (
    <Card className='gap-4'>
      <CardHeader className='flex flex-wrap items-center justify-between gap-2'>
        <CardTitle>{t('task.progressTitle')}</CardTitle>
        <div className='flex flex-wrap gap-2'>
          <OptionSelect
            value={account}
            onChange={setAccount}
            options={accounts.map((a) => ({
              value: a,
              label: `${a} ${nameOf(a)}`.trim(),
            }))}
            className='w-56'
          />
          <OptionSelect
            value={kind}
            onChange={setKind}
            options={kinds.map((k) => ({
              value: k,
              label: t(`task.goal.${k}`),
            }))}
            className='w-32 min-w-0'
          />
        </div>
      </CardHeader>
      <CardContent className='space-y-4'>
        {points.length === 0 ? (
          <p className='text-sm text-muted-foreground'>
            {list.isLoading ? t('common.loading') : t('task.progressEmpty')}
          </p>
        ) : (
          <div className='h-64'>
            <ResponsiveContainer width='100%' height='100%'>
              <LineChart data={points}>
                <CartesianGrid strokeDasharray='3 3' vertical={false} />
                <XAxis
                  dataKey='day'
                  fontSize={12}
                  tickLine={false}
                  axisLine={false}
                />
                <YAxis
                  fontSize={12}
                  tickLine={false}
                  axisLine={false}
                  width={90}
                  domain={['auto', 'auto']}
                />
                <Tooltip
                  formatter={(v, name) => [
                    `${figure(kind, kind === 'qty' && view.market === 'cna' ? Number(v) * 100 : String(v), view.market, view.ccy)}`,
                    name,
                  ]}
                />
                <Legend />
                <Line
                  type='monotone'
                  dataKey='current'
                  name={`${t('task.progressCurrent')} (${unit})`}
                  stroke='var(--chart-1)'
                  strokeWidth={2}
                  connectNulls={false}
                  isAnimationActive={false}
                />
                <Line
                  type='stepAfter'
                  dataKey='goal'
                  name={t('task.progressGoal')}
                  stroke='var(--chart-2)'
                  strokeDasharray='5 4'
                  dot={false}
                  connectNulls={false}
                  isAnimationActive={false}
                />
                {switches.map((s) => (
                  <ReferenceLine
                    key={s.day}
                    x={s.day}
                    stroke='var(--muted-foreground)'
                    strokeDasharray='2 2'
                    label={{
                      value: t('task.revFrom', {
                        rev: s.rev,
                        day: s.day.slice(5),
                      }),
                      position: 'insideTopRight',
                      fontSize: 11,
                    }}
                  />
                ))}
              </LineChart>
            </ResponsiveContainer>
          </div>
        )}
        <SimpleTable
          columns={columns}
          rows={rows}
          rowKey={(r) => `${r.full_account}|${r.eval_day}`}
          loading={list.isLoading}
          error={list.error}
          empty={t('task.progressEmpty')}
          hasMore={list.hasNextPage}
          loadingMore={list.isFetchingNextPage}
          onLoadMore={() => void list.fetchNextPage()}
        />
      </CardContent>
    </Card>
  )
}
