import { TriangleAlert } from 'lucide-react'
import { useT } from '@/i18n/provider'
import { errorCode } from '@/lib/errors'
import { diffExact, formatDiff, progressOf, statusTone } from '@/lib/tasks'
import type {
  GoalCheck,
  GoalChecks,
  GoalKind,
  Market,
  TaskCounts,
  TaskState,
  TaskStatus,
} from '@/lib/types'
import { cn } from '@/lib/utils'
import { Alert, AlertDescription } from '@/components/ui/alert'
import { Button } from '@/components/ui/button'
import {
  Tooltip,
  TooltipContent,
  TooltipTrigger,
} from '@/components/ui/tooltip'
import { ToneBadge } from '@/components/badges'
import { ErrorAlert } from '@/components/error-alert'
import { useFigureText } from './use-task-text'

/** `进行中` / `达成` / `未达成`: the status of an account on a task. */
export function TaskStatusBadge({
  status,
  className,
}: {
  status: TaskStatus
  className?: string
}) {
  const { t } = useT()
  return (
    <ToneBadge tone={statusTone(status)} className={className}>
      {t(`task.status.${status}`)}
    </ToneBadge>
  )
}

/** `进行中` / `已结束` / `已撤销`: the state of a task. */
export function TaskStateBadge({ state }: { state: TaskState }) {
  const { t } = useT()
  const tone = state === 'open' ? 'info' : 'muted'
  return <ToneBadge tone={tone}>{t(`task.state.${state}`)}</ToneBadge>
}

/** A difference coloured by its outcome, with the exact value on hover. */
export function DiffText({
  kind,
  check,
  market,
  ccy,
}: {
  kind: GoalKind
  check: GoalCheck<number | string> | undefined
  market: Market
  ccy: string
}) {
  const { t } = useT()
  if (!check) return null
  if (check.diff === null || check.diff === undefined) {
    return (
      <Tooltip>
        <TooltipTrigger asChild>
          <span className='cursor-default text-muted-foreground'>—</span>
        </TooltipTrigger>
        <TooltipContent>
          {kind === 'avg_cost' ? t('task.noCost') : t('task.noPrice')}
        </TooltipContent>
      </Tooltip>
    )
  }
  const text = formatDiff(kind, check.diff, market, ccy)
  const shown =
    kind === 'qty' && market === 'cna' ? t('task.lots', { n: text }) : text
  return (
    <Tooltip>
      <TooltipTrigger asChild>
        <span
          className={cn(
            'cursor-default font-mono tabular-nums',
            check.met
              ? 'text-emerald-600 dark:text-emerald-400'
              : 'text-red-600 dark:text-red-400'
          )}
        >
          {shown}
          {check.met ? ' ✓' : ''}
        </span>
      </TooltipTrigger>
      <TooltipContent>
        {t('task.diffHint', {
          exact:
            kind === 'qty' && market === 'cna'
              ? t('task.shares', { n: diffExact(check.diff) })
              : diffExact(check.diff),
        })}
      </TooltipContent>
    </Tooltip>
  )
}

/** One line per goal: the goal kind, the figure and how the goal stands. */
export function GoalLines({
  kinds,
  figures,
  checks,
  market,
  ccy,
  className,
}: {
  kinds: GoalKind[]
  figures: Record<GoalKind, number | string | null | undefined>
  checks: GoalChecks | null | undefined
  market: Market
  ccy: string
  className?: string
}) {
  const { t } = useT()
  const figure = useFigureText()
  return (
    <div
      className={cn(
        'grid grid-cols-[max-content_max-content_max-content] gap-x-3 gap-y-0.5 text-xs',
        className
      )}
    >
      {kinds.map((k) => (
        <div key={k} className='contents'>
          <span className='text-muted-foreground'>{t(`task.goal.${k}`)}</span>
          <span className='text-end font-mono tabular-nums'>
            {figure(k, figures[k], market, ccy)}
          </span>
          <DiffText
            kind={k}
            check={checks?.[k] as GoalCheck<number | string> | undefined}
            market={market}
            ccy={ccy}
          />
        </div>
      ))}
    </div>
  )
}

/** Accounts achieved of the accounts on a task, as a bar and a count. */
export function ProgressBar({ counts }: { counts: TaskCounts }) {
  const { t } = useT()
  const p = progressOf(counts)
  return (
    <div className='flex items-center gap-2'>
      <div className='h-2 w-20 overflow-hidden rounded-full bg-muted'>
        <div
          className='h-full rounded-full bg-emerald-500'
          style={{ width: `${p.pct}%` }}
        />
      </div>
      <span className='text-xs whitespace-nowrap'>
        {t('task.progressLine', { achieved: p.achieved, total: p.total })}
        {p.missed > 0 ? (
          <span className='ms-1 text-red-600 dark:text-red-400'>
            {t('task.missedCount', { n: p.missed })}
          </span>
        ) : null}
      </span>
    </div>
  )
}

/** The task changed elsewhere while it was being edited: the revisions and a reload button. */
export function StaleAlert({
  from,
  to,
  onReload,
}: {
  from: number
  to: number
  onReload: () => void
}) {
  const { t } = useT()
  return (
    <Alert>
      <TriangleAlert />
      <AlertDescription className='flex flex-wrap items-center gap-2'>
        <span>{t('task.stale', { from, to })}</span>
        <Button variant='outline' size='sm' onClick={onReload}>
          {t('task.reload')}
        </Button>
      </AlertDescription>
    </Alert>
  )
}

/** The error of a write; a stale revision (E4103) comes with a reload button. */
export function WriteError({
  error,
  onReload,
  extra,
}: {
  error: unknown
  onReload?: () => void
  /** Shown under the error, such as the accounts a refusal names. */
  extra?: React.ReactNode
}) {
  const { t } = useT()
  if (!error) return null
  return (
    <div className='space-y-2'>
      <ErrorAlert error={error} />
      {extra}
      {errorCode(error) === 4103 && onReload ? (
        <Button variant='outline' size='sm' onClick={onReload}>
          {t('task.reload')}
        </Button>
      ) : null}
    </div>
  )
}
