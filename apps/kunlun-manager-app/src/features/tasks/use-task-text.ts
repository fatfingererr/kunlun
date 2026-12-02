import { useCallback } from 'react'
import { useT } from '@/i18n/provider'
import { cmpSymbol, formatFigure, GOAL_KINDS } from '@/lib/tasks'
import type { GoalCmp, GoalKind, Market, TaskGoals } from '@/lib/types'

/** Formats a figure of a goal kind with its unit (A-share quantities in lots). */
export function useFigureText() {
  const { t } = useT()
  return useCallback(
    (
      kind: GoalKind,
      value: number | string | null | undefined,
      market: Market,
      ccy: string
    ) => {
      const text = formatFigure(kind, value, market, ccy)
      return kind === 'qty' && market === 'cna' && text !== '—'
        ? t('task.lots', { n: text })
        : text
    },
    [t]
  )
}

/** Formats one goal: `数量 ≥ 200手`. */
export function useGoalText() {
  const { t } = useT()
  const figure = useFigureText()
  return useCallback(
    (
      kind: GoalKind,
      goal: { cmp: GoalCmp; value: number | string },
      market: Market,
      ccy: string
    ) =>
      `${t(`task.goal.${kind}`)} ${cmpSymbol(goal.cmp)} ${figure(kind, goal.value, market, ccy)}`,
    [t, figure]
  )
}

/** Formats every goal of a task on one line. */
export function useGoalsText() {
  const goal = useGoalText()
  return useCallback(
    (goals: TaskGoals, market: Market, ccy: string) =>
      GOAL_KINDS.flatMap((k) => {
        const g = goals[k]
        return g ? [goal(k, g, market, ccy)] : []
      }).join(' · '),
    [goal]
  )
}
