import { describe, expect, it } from 'vitest'
import { errorDictionary } from './errors'
import {
  addDays,
  allMet,
  checkCost,
  checkGoals,
  checkQty,
  checkValue,
  changedFields,
  costExact,
  countsOf,
  dayOpenHolding,
  daysBetween,
  deadlineHints,
  decCmp,
  diffExact,
  evalPoints,
  formatDiff,
  formatLots,
  goalDraftsOf,
  goalsFromDrafts,
  holdingOf,
  isDue,
  isSubstantive,
  judge,
  lastTradingDay,
  liveHolding,
  marketValue,
  onlyCostGoal,
  openAssignments,
  outsideGb2312,
  parseDec,
  parseGoalCost,
  parseGoalQty,
  parseGoalValue,
  perQtyTrunc,
  planEdit,
  progressOf,
  refusalLists,
  revisionDiff,
  revisionSwitches,
  shanghaiNow,
  TASK_INVALID_REASONS,
  unmetCount,
  weekdayIndex,
  type Holding,
} from './tasks'
import type {
  TaskAssignmentView,
  TaskContent,
  TaskEvalRow,
  TaskGoals,
  TaskRevisionContent,
} from './types'

const num = (v: string | number | null | undefined) => {
  const d = parseDec(v)
  return d === null ? null : Number(d.m) / 10 ** d.s
}

const held = (
  qty: number,
  value: string | null,
  avg: string | null
): Holding => ({
  qty,
  value,
  avg_cost: avg,
})

const MAOTAI: TaskGoals = {
  qty: { cmp: 'gte', value: 20000 },
  value: { cmp: 'gte', value: '30000000.00' },
  avg_cost: { cmp: 'lte', value: '1650.00' },
}

describe('goal checks', () => {
  it('quantity goals: at least and at most, short positions', () => {
    expect(checkQty({ cmp: 'gte', value: 20000 }, 20000)).toEqual({
      diff: 0,
      met: true,
    })
    expect(checkQty({ cmp: 'gte', value: 20000 }, 19999)).toEqual({
      diff: 1,
      met: false,
    })
    expect(checkQty({ cmp: 'lte', value: 10000 }, 10000)).toEqual({
      diff: 0,
      met: true,
    })
    expect(checkQty({ cmp: 'lte', value: 0 }, -100)).toEqual({
      diff: 100,
      met: true,
    })
  })

  it('average costs compare exactly', () => {
    const at = checkCost({ cmp: 'lte', value: '1650.00' }, '1650.000000')
    expect(at.met).toBe(true)
    expect(num(at.diff)).toBe(0)
    const over = checkCost({ cmp: 'lte', value: '1650.00' }, '1650.000001')
    expect(over).toEqual({ diff: '-0.000001', met: false })
    expect(formatDiff('avg_cost', over.diff, 'cna', 'CNY')).toBe('-0.00')
    expect(diffExact(over.diff)).toBe('-0.000001')
  })

  it('no position has no average cost', () => {
    const h = liveHolding(0, '1700.00', '1500.000000')
    expect(h).toEqual({ qty: 0, value: '0', avg_cost: null })
    expect(checkCost({ cmp: 'lte', value: '200.00' }, h.avg_cost)).toEqual({
      diff: null,
      met: false,
    })
    expect(formatDiff('avg_cost', null, 'cna', 'CNY')).toBe('—')
  })

  it('market values need a price unless flat', () => {
    expect(marketValue(500, null)).toBeNull()
    expect(
      checkValue({ cmp: 'gte', value: '1' }, marketValue(500, null))
    ).toEqual({
      diff: null,
      met: false,
    })
    expect(marketValue(0, null)).toBe('0')
    expect(
      checkValue({ cmp: 'lte', value: '0' }, marketValue(0, null)).met
    ).toBe(true)
    expect(marketValue(12000, '1700.00')).toBe('20400000')
    expect(holdingOf({ qty: 500, value: null, mark: '10.00' }).value).toBe(
      '5000'
    )
    expect(holdingOf({ qty: 0, value: null, avg_cost: '9.5' })).toEqual({
      qty: 0,
      value: '0',
      avg_cost: null,
    })
  })

  it('every goal must be met', () => {
    const c = checkGoals(MAOTAI, held(20000, '34200000', '1654.413500'))
    expect(c.qty?.met).toBe(true)
    expect(c.value?.met).toBe(true)
    expect(c.avg_cost?.met).toBe(false)
    expect(allMet(c)).toBe(false)
    expect(unmetCount(c)).toBe(1)
    expect(allMet({})).toBe(false)
  })

  it('the deadline decides a miss', () => {
    const goals: TaskGoals = { qty: { cmp: 'gte', value: 100 } }
    expect(judge(goals, '2026-11-15', '2026-11-16', held(100, '0', null))).toBe(
      'achieved'
    )
    expect(judge(goals, '2026-11-15', '2026-11-16', held(0, '0', null))).toBe(
      'missed'
    )
    expect(judge(goals, '2026-11-15', '2026-11-13', held(100, '0', null))).toBe(
      'achieved'
    )
    expect(judge(goals, '2026-11-15', '2026-11-15', held(0, '0', null))).toBe(
      'in_progress'
    )
  })

  it('final or judged accounts are not judged again', () => {
    const a = { status: 'achieved' as const, judged_from: '2026-11-11' }
    expect(isDue(a, '2026-11-13', '2026-11-14')).toBe(false)
    const b = { status: 'in_progress' as const, judged_from: '2026-11-11' }
    expect(isDue(b, '2026-11-14', '2026-11-14')).toBe(false)
    expect(isDue(b, '2026-11-13', '2026-11-14')).toBe(true)
    expect(isDue({ ...b, removed: true }, null, '2026-11-14')).toBe(false)
  })

  it('a late evaluation after a sale is not exact', () => {
    expect(costExact({ q_open: 20000, carry_qty: 19000 })).toBe(false)
    expect(costExact({ q_open: 20000, carry_qty: 20000 })).toBe(true)
  })

  it('a sunday deadline ends on monday', () => {
    expect(weekdayIndex('2026-11-15')).toBe(0)
    const e = '2026-11-16'
    expect(
      judge(
        { qty: { cmp: 'gte', value: 100 } },
        '2026-11-15',
        e,
        held(0, '0', null)
      )
    ).toBe('missed')
    expect(addDays(e, -1)).toBe('2026-11-15')
  })

  it('average costs truncate toward zero', () => {
    const k = perQtyTrunc({ m: 36289070n, s: 0 }, 22000n, 6)
    expect(k && `${k.m}`).toBe('1649503181')
    const f = {
      q_open: 22000,
      prev_close: '1605.00',
      carry_qty: 22000,
      carry_cost: '36289070',
      as_of_us: 0,
      qty: 22000,
      goals: {},
    }
    expect(dayOpenHolding(f, 'cna')).toEqual({
      qty: 22000,
      value: '35310000',
      avg_cost: '1649.503181',
    })
    expect(perQtyTrunc({ m: -1000n, s: 0 }, 3n, 2)?.m).toBe(-33333n)
    expect(
      dayOpenHolding({ ...f, q_open: 0, carry_qty: 0 }, 'cna').avg_cost
    ).toBeNull()
  })

  it('a day judged on the day it is judged from is not judged', () => {
    const a = { status: 'in_progress' as const, judged_from: '2026-11-16' }
    expect(isDue(a, null, '2026-11-16')).toBe(false)
    expect(isDue(a, null, '2026-11-17')).toBe(true)
  })

  it('reproduces the building of a position by two accounts', () => {
    const day = (q: number, close: string, carry: string) =>
      dayOpenHolding(
        {
          q_open: q,
          prev_close: close,
          carry_qty: q,
          carry_cost: carry,
          as_of_us: 0,
          qty: q,
          goals: {},
        },
        'cna'
      )
    const d12 = checkGoals(MAOTAI, day(12000, '1700.00', '19564890'))
    expect(d12.qty).toEqual({ diff: 8000, met: false })
    expect(d12.value).toEqual({ diff: '9600000', met: false })
    expect(d12.avg_cost).toEqual({ diff: '19.592500', met: true })
    expect(formatDiff('qty', d12.qty?.diff, 'cna', 'CNY')).toBe('+80')
    expect(formatDiff('value', d12.value?.diff, 'cna', 'CNY')).toBe(
      '+9,600,000.00'
    )
    const d13 = checkGoals(MAOTAI, day(20000, '1710.00', '33088270'))
    expect(d13.qty).toEqual({ diff: 0, met: true })
    expect(d13.value).toEqual({ diff: '-4200000', met: true })
    expect(d13.avg_cost).toEqual({ diff: '-4.413500', met: false })
    expect(formatDiff('avg_cost', d13.avg_cost?.diff, 'cna', 'CNY')).toBe(
      '-4.41'
    )
    const h14 = day(22000, '1605.00', '36289070')
    expect(judge(MAOTAI, '2026-11-15', '2026-11-14', h14)).toBe('achieved')
    const idle = day(5000, '1605.00', '7500000')
    expect(idle.avg_cost).toBe('1500.000000')
    expect(judge(MAOTAI, '2026-11-15', '2026-11-16', idle)).toBe('missed')
  })

  it('reducing a position', () => {
    const goal: TaskGoals = { qty: { cmp: 'lte', value: 10000 } }
    expect(
      judge(goal, '2026-11-13', '2026-11-13', held(10000, null, '1'))
    ).toBe('achieved')
    const c = checkGoals(goal, held(10100, null, '1'))
    expect(c.qty).toEqual({ diff: -100, met: false })
    expect(formatDiff('qty', c.qty?.diff, 'cna', 'CNY')).toBe('-1')
    expect(
      judge(goal, '2026-11-13', '2026-11-14', held(10100, null, '1'))
    ).toBe('missed')
  })

  it('progress counts the accounts still on the task', () => {
    const a = (status: TaskAssignmentView['status'], removed = false) => ({
      status,
      removed,
    })
    const counts = countsOf([
      a('achieved'),
      a('in_progress'),
      a('missed', true),
    ])
    expect(counts).toEqual({ in_progress: 1, achieved: 1, missed: 0 })
    expect(progressOf(counts)).toEqual({
      achieved: 1,
      missed: 0,
      total: 2,
      pct: 50,
    })
    expect(progressOf(null).total).toBe(0)
  })
})

describe('form fields', () => {
  it('quantities are whole lots', () => {
    expect(parseGoalQty('200', 'cna')).toEqual({ shares: 20000 })
    expect(parseGoalQty('1,000', 'cna')).toEqual({ shares: 100000 })
    expect(parseGoalQty('0', 'cna')).toEqual({ shares: 0 })
    expect(parseGoalQty('1.5', 'cna')).toEqual({ error: 'lot' })
    expect(parseGoalQty('2.00', 'cna')).toEqual({ shares: 200 })
    expect(parseGoalQty('-1', 'cna')).toEqual({ error: 'negative' })
    expect(parseGoalQty('abc', 'cna')).toEqual({ error: 'invalid' })
    expect(parseGoalQty('-100000', 'fx')).toEqual({ shares: -100000 })
  })

  it('values and costs', () => {
    expect(parseGoalValue('30,000,000', 'CNY')).toEqual({
      value: '30000000.00',
    })
    expect(parseGoalValue('0', 'CNY')).toEqual({ value: '0.00' })
    expect(parseGoalValue('1.234', 'CNY')).toEqual({ error: 'places' })
    expect(parseGoalValue('-5', 'CNY')).toEqual({ error: 'negative' })
    expect(parseGoalCost('1,650', 'cna')).toEqual({ value: '1650.00' })
    expect(parseGoalCost('1650.5', 'cna')).toEqual({ value: '1650.50' })
    expect(parseGoalCost('1650.500', 'cna')).toEqual({ value: '1650.50' })
    expect(parseGoalCost('1650.505', 'cna')).toEqual({ error: 'places' })
    expect(parseGoalCost('0', 'cna')).toEqual({ error: 'zeroCost' })
  })

  it('builds the goals of the checked rows', () => {
    const drafts = goalDraftsOf(MAOTAI, 'cna', 'CNY')
    expect(drafts.qty).toEqual({ on: true, cmp: 'gte', text: '200' })
    expect(drafts.value.text).toBe('30000000.00')
    expect(drafts.avg_cost).toEqual({ on: true, cmp: 'lte', text: '1650.00' })
    const r = goalsFromDrafts(drafts, 'cna', 'CNY')
    expect(r.goals).toEqual({
      qty: { cmp: 'gte', value: 20000 },
      value: { cmp: 'gte', value: '30000000.00' },
      avg_cost: { cmp: 'lte', value: '1650.00' },
    })
    const none = goalsFromDrafts(
      {
        ...drafts,
        qty: { ...drafts.qty, on: false },
        value: { ...drafts.value, on: false },
        avg_cost: { ...drafts.avg_cost, on: false },
      },
      'cna',
      'CNY'
    )
    expect(none).toEqual({ goals: null, errors: {}, none: true })
    const bad = goalsFromDrafts(
      { ...drafts, qty: { on: true, cmp: 'gte', text: '0.5' } },
      'cna',
      'CNY'
    )
    expect(bad.goals).toBeNull()
    expect(bad.errors).toEqual({ qty: 'lot' })
    expect(onlyCostGoal({ avg_cost: MAOTAI.avg_cost })).toBe(true)
    expect(onlyCostGoal(MAOTAI)).toBe(false)
  })

  it('lots are shown whole or with two decimals', () => {
    expect(formatLots(20000)).toBe('200')
    expect(formatLots(1234500)).toBe('12,345')
    expect(formatLots(50)).toBe('0.50')
    expect(formatLots(-100)).toBe('-1')
  })

  it('flags characters outside GB2312 when the platform can tell', () => {
    expect(outsideGb2312('贵州茅台 600519 A股')).toEqual([])
    let supported = true
    try {
      new TextDecoder('gb2312')
    } catch {
      supported = false
    }
    if (supported) expect(outsideGb2312('朱镕基😀')).toEqual(['镕', '😀'])
  })
})

describe('days', () => {
  it('counts and steps calendar days', () => {
    expect(addDays('2026-12-31', 1)).toBe('2027-01-01')
    expect(daysBetween('2026-11-12', '2026-11-15')).toBe(3)
    expect(daysBetween('2026-11-12', '2026-11-10')).toBe(-2)
  })

  it('finds the last trading day of a deadline', () => {
    expect(lastTradingDay('2026-11-15', [])).toEqual({
      day: '2026-11-13',
      confirmed: true,
    })
    expect(lastTradingDay('2026-11-13', [])).toEqual({
      day: '2026-11-13',
      confirmed: true,
    })
    expect(lastTradingDay('2027-01-01', ['2027-01-01'])).toEqual({
      day: '2026-12-31',
      confirmed: true,
    })
    expect(lastTradingDay('2027-01-01', null)).toEqual({
      day: '2027-01-01',
      confirmed: false,
    })
  })

  it('warns about past, closed and non-trading deadlines', () => {
    const today = { day: '2026-11-13', minute: 16 * 60 }
    expect(deadlineHints('2026-11-12', today, []).past).toBe(true)
    expect(deadlineHints('2026-11-13', today, []).closedToday).toBe(true)
    expect(
      deadlineHints('2026-11-13', { ...today, minute: 600 }, []).closedToday
    ).toBe(false)
    expect(deadlineHints('2026-11-15', today, []).nonTrading).toEqual({
      day: '2026-11-13',
      confirmed: true,
    })
  })

  it('reads today in Asia/Shanghai', () => {
    // 2026-11-12 16:30 UTC is 2026-11-13 00:30 in Shanghai.
    expect(shanghaiNow(Date.UTC(2026, 10, 12, 16, 30))).toEqual({
      day: '2026-11-13',
      minute: 30,
    })
  })
})

const content = (over: Partial<TaskContent> = {}): TaskContent => ({
  market: 'cna',
  symbol: '600519',
  symbol_name: '贵州茅台',
  ccy: 'CNY',
  goals: { qty: { cmp: 'gte', value: 15000 } },
  deadline: '2026-11-13',
  note: '分三天建仓',
  ...over,
})

const assignment = (
  full_account: string,
  status: TaskAssignmentView['status']
): TaskAssignmentView => ({
  full_account,
  status,
  assigned_rev: 1,
  status_rev: 1,
  judged_from: '2026-11-11',
  assigned_us: 0,
})

describe('revisions', () => {
  const view = {
    task_id: 12,
    rev: 2,
    ...content(),
    accounts: [
      assignment('A0010000001', 'achieved'),
      assignment('A0010000002', 'missed'),
    ],
  }
  const both = ['A0010000001', 'A0010000002']

  it('a substantive change reopens final accounts', () => {
    const plan = planEdit(
      view,
      content({
        goals: { qty: { cmp: 'gte', value: 25000 } },
        deadline: '2026-11-20',
      }),
      both,
      '2026-11-16',
      ' 延长两天 '
    )
    expect(plan.fields).toEqual(['goals', 'deadline'])
    expect(plan.substantive).toBe(true)
    expect(plan.reopened).toEqual(both)
    expect(plan.restarted).toEqual(both)
    expect(plan.deadlinePast).toBe(false)
    expect(plan.update).toEqual({
      task_id: 12,
      rev: 2,
      goals: { qty: { cmp: 'gte', value: 25000 } },
      deadline: '2026-11-20',
      reason: '延长两天',
    })
  })

  it('a note change keeps every status', () => {
    const plan = planEdit(view, content({ note: '' }), both, '2026-11-17')
    expect(plan.fields).toEqual(['note'])
    expect(plan.substantive).toBe(false)
    expect(plan.reopened).toEqual([])
    expect(plan.deadlinePast).toBe(false)
    expect(plan.update).toEqual({ task_id: 12, rev: 2, note: '' })
  })

  it('an unchanged edit makes no revision', () => {
    const same = content({
      goals: { qty: { cmp: 'gte', value: 15000 } },
      symbol_name: '贵州茅台',
    })
    const plan = planEdit(view, same, both, '2026-11-12')
    expect(plan.fields).toEqual([])
    expect(plan.update).toBeNull()
    expect(
      changedFields(
        content({ goals: { avg_cost: { cmp: 'lte', value: '1650.0' } } }),
        content({ goals: { avg_cost: { cmp: 'lte', value: '1650.00' } } })
      )
    ).toEqual([])
  })

  it('a substantive change needs a deadline from today', () => {
    const goals = { qty: { cmp: 'gte' as const, value: 20000 } }
    expect(
      planEdit(view, content({ goals }), both, '2026-11-16').deadlinePast
    ).toBe(true)
    expect(
      planEdit(view, content({ note: 'x' }), both, '2026-11-16').deadlinePast
    ).toBe(false)
  })

  it('adding and removing accounts', () => {
    const plan = planEdit(
      view,
      content(),
      ['A0010000001', 'A0010000003'],
      '2026-11-12'
    )
    expect(plan.fields).toEqual(['accounts'])
    expect(plan.substantive).toBe(false)
    expect(plan.added).toEqual(['A0010000003'])
    expect(plan.removed).toEqual(['A0010000002'])
    expect(plan.update).toEqual({
      task_id: 12,
      rev: 2,
      add_accounts: ['A0010000003'],
      remove_accounts: ['A0010000002'],
    })
  })

  it('substantive fields', () => {
    expect(isSubstantive(['symbol_name', 'note', 'accounts'])).toBe(false)
    for (const f of ['market', 'symbol', 'goals', 'deadline'] as const)
      expect(isSubstantive([f])).toBe(true)
  })

  it('compares adjacent revisions', () => {
    const r1: TaskRevisionContent = {
      ...content(),
      goals: {
        qty: { cmp: 'gte', value: 15000 },
        avg_cost: { cmp: 'lte', value: '1650.00' },
      },
      state: 'open',
      accounts: ['A0010000001', 'A0010000002'],
    }
    const r2: TaskRevisionContent = {
      ...r1,
      goals: {
        qty: { cmp: 'gte', value: 20000 },
        value: { cmp: 'gte', value: '30000000' },
      },
      deadline: '2026-11-15',
      note: null,
      accounts: ['A0010000001', 'A0010000003'],
      added: ['A0010000003'],
      removed: ['A0010000002'],
    }
    expect(revisionDiff(null, r1)).toEqual([])
    expect(revisionDiff(r1, r2)).toEqual([
      {
        field: 'goals',
        kind: 'qty',
        from: { cmp: 'gte', value: 15000 },
        to: { cmp: 'gte', value: 20000 },
      },
      {
        field: 'goals',
        kind: 'value',
        from: null,
        to: { cmp: 'gte', value: '30000000' },
      },
      {
        field: 'goals',
        kind: 'avg_cost',
        from: { cmp: 'lte', value: '1650.00' },
        to: null,
      },
      { field: 'deadline', from: '2026-11-13', to: '2026-11-15' },
      { field: 'note', from: '分三天建仓', to: null },
      { field: 'accounts', added: ['A0010000003'], removed: ['A0010000002'] },
    ])
    expect(
      revisionDiff(r1, {
        ...r1,
        goals: {
          qty: { cmp: 'gte', value: 15000 },
          avg_cost: { cmp: 'lte', value: '1650' },
        },
      })
    ).toEqual([])
  })

  it('an account may not have two unfinished tasks of a symbol', () => {
    const tasks = [
      { task_id: 12, accounts: [assignment('A0010000001', 'in_progress')] },
      {
        task_id: 15,
        accounts: [
          assignment('A0010000002', 'in_progress'),
          assignment('A0010000003', 'achieved'),
          { ...assignment('A0010000004', 'in_progress'), removed: true },
        ],
      },
    ]
    expect([...openAssignments(tasks, 12)]).toEqual([['A0010000002', 15]])
    expect(openAssignments(tasks).get('A0010000001')).toBe(12)
  })

  it('reads the accounts and tasks of a refusal', () => {
    expect(
      refusalLists(
        'account A0010000002 has task 15 open; accounts A0010000002,A0010000003; tasks 15'
      )
    ).toEqual({ accounts: ['A0010000002', 'A0010000003'], tasks: [15] })
    expect(refusalLists(null)).toEqual({ accounts: [], tasks: [] })
  })

  it('describes every reason of a refused task', () => {
    for (const r of TASK_INVALID_REASONS) {
      const texts = errorDictionary.reasons[r]
      expect(texts?.en, r).toBeTruthy()
      expect(texts?.['zh-CN'], r).toBeTruthy()
    }
    expect(errorDictionary.codes['4106']?.slug).toBe('task_invalid')
    expect(errorDictionary.codes['5104']?.slug).toBe('task_removed')
  })
})

describe('daily progress', () => {
  const row = (
    day: string,
    rev: number,
    qty: number,
    goal: number,
    met: boolean
  ): TaskEvalRow => ({
    task_id: 12,
    full_account: 'A0010000001',
    eval_day: day,
    fund_code: 'A001',
    rev,
    goals: { qty: { cmp: 'gte', value: goal } },
    deadline: '2026-11-20',
    status_before: 'in_progress',
    status_after: 'in_progress',
    close_day: addDays(day, -1),
    cost_exact: true,
    figures: {
      q_open: qty,
      carry_qty: qty,
      carry_cost: '0',
      as_of_us: 0,
      qty,
      goals: { qty: { diff: goal - qty, met } },
    },
    run_id: `${day}#1`,
    created_us: 0,
  })

  it('lists the judged figures under the goal of each day, oldest first', () => {
    const rows = [
      row('2026-11-18', 2, 22000, 25000, false),
      row('2026-11-17', 2, 22000, 25000, false),
      row('2026-11-13', 1, 20000, 15000, true),
      {
        ...row('2026-11-17', 2, 9900, 25000, false),
        full_account: 'A0010000002',
      },
    ]
    const points = evalPoints(rows, 'A0010000001', 'qty', 'cna')
    expect(points.map((p) => [p.day, p.rev, p.current, p.goal, p.met])).toEqual(
      [
        ['2026-11-13', 1, 200, 150, true],
        ['2026-11-17', 2, 220, 250, false],
        ['2026-11-18', 2, 220, 250, false],
      ]
    )
    expect(points[0].closeDay).toBe('2026-11-12')
    expect(revisionSwitches(points)).toEqual([{ day: '2026-11-17', rev: 2 }])
    expect(evalPoints(rows, 'A0010000001', 'value', 'cna')[0]).toMatchObject({
      current: null,
      goal: null,
      met: null,
    })
  })

  it('decimals compare numerically', () => {
    expect(decCmp(parseDec('1650.0')!, parseDec('1650.00')!)).toBe(0)
    expect(num('-4.413500')).toBeCloseTo(-4.4135)
  })
})
