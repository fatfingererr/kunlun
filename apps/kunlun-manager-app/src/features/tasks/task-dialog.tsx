import { useMemo, useState } from 'react'
import { useNavigate } from '@tanstack/react-router'
import { TriangleAlert } from 'lucide-react'
import { toast } from 'sonner'
import { useT } from '@/i18n/provider'
import { errorCode } from '@/lib/errors'
import { followName } from '@/lib/instruments'
import { toAppError } from '@/lib/ipc'
import { normalizeSymbol } from '@/lib/risk'
import {
  charCount,
  deadlineHints,
  emptyGoalDrafts,
  GOAL_KINDS,
  goalDraftsOf,
  goalsFromDrafts,
  isDay,
  isTaskSymbol,
  MAX_NOTE_CHARS,
  MAX_SYMBOL_NAME_CHARS,
  MAX_TASK_ACCOUNTS,
  onlyCostGoal,
  openAssignments,
  outsideGb2312,
  planEdit,
  refusalLists,
  shanghaiNow,
  TASK_MARKETS,
  taskCcy,
  type GoalDraft,
  type GoalDrafts,
  type GoalError,
} from '@/lib/tasks'
import type {
  AccountView,
  CalendarStatus,
  GoalCmp,
  GoalKind,
  Market,
  Page,
  RiskView,
  TaskContent,
  TaskSummary,
  TaskView,
} from '@/lib/types'
import { useInstruments } from '@/hooks/use-instruments'
import { useManagerMutation, useManagerQuery } from '@/hooks/use-manager'
import { useNow } from '@/hooks/use-now'
import { useViewer } from '@/hooks/use-viewer'
import { Alert, AlertDescription } from '@/components/ui/alert'
import { Button } from '@/components/ui/button'
import { Checkbox } from '@/components/ui/checkbox'
import {
  Dialog,
  DialogContent,
  DialogDescription,
  DialogFooter,
  DialogHeader,
  DialogTitle,
} from '@/components/ui/dialog'
import { Input } from '@/components/ui/input'
import { Label } from '@/components/ui/label'
import { Textarea } from '@/components/ui/textarea'
import { Field, FundSelect, OptionSelect } from '@/components/fields'
import { SubmitButton } from '@/components/submit-button'
import { InstrumentHint } from '@/features/instruments/parts'
import { AccountPicker, type PickerHint } from './account-picker'
import { StaleAlert, WriteError } from './parts'
import { useManagerQueries } from './use-manager-queries'
import { useGoalText } from './use-task-text'

const GOAL_ERROR_TEXT = {
  invalid: 'task.err.invalid',
  lot: 'task.err.lot',
  negative: 'task.err.negative',
  zeroCost: 'task.err.zeroCost',
  places: 'task.err.places',
} as const satisfies Record<GoalError, string>

/**
 * Creates a task (`task.create`) or changes one (`task.update`, every field but the fund). An
 * edit names the revision it started from; when the task changes meanwhile the dialog says so
 * and reloads on request, keeping what was typed. Before saving an edit the dialog lists what
 * changes and which accounts start over: a substantive change (market, symbol, goals,
 * deadline) judges every account anew from today's close and sets final ones back in progress.
 */
export function TaskDialog({
  task,
  fund,
  onClose,
  refetch,
}: {
  /** The task to change; absent to create one. */
  task?: TaskView
  /** Fund of a new task. */
  fund?: string
  onClose: () => void
  /** Reads the task again (after a stale revision). */
  refetch?: () => Promise<TaskView | undefined>
}) {
  const { t, lang } = useT()
  const navigate = useNavigate()
  const viewer = useViewer()
  const goalText = useGoalText()
  const editing = !!task
  const [base, setBase] = useState<TaskView | undefined>(task)
  const [fundCode, setFundCode] = useState(
    task?.fund ?? fund ?? viewer.soleFund ?? ''
  )
  const [market, setMarket] = useState<Market>(task?.market ?? 'cna')
  const [symbol, setSymbol] = useState(task?.symbol ?? '')
  const [name, setName] = useState(task?.symbol_name ?? '')
  // The name the form filled in from the instrument master; it follows the symbol until edited.
  const [autoName, setAutoName] = useState<string | null>(null)
  const { find } = useInstruments()
  const [drafts, setDrafts] = useState<GoalDrafts>(() =>
    task ? goalDraftsOf(task.goals, task.market, task.ccy) : emptyGoalDrafts()
  )
  const [deadline, setDeadline] = useState(task?.deadline ?? '')
  const [note, setNote] = useState(task?.note ?? '')
  const [selected, setSelected] = useState<string[]>(
    task
      ? task.accounts.filter((a) => !a.removed).map((a) => a.full_account)
      : []
  )
  const [reason, setReason] = useState('')

  const now = useNow(true, 60_000)
  const today = shanghaiNow(now)
  const sym = normalizeSymbol(market, symbol)
  const symbolOk = isTaskSymbol(market, sym)
  const ccy = taskCcy(market, sym)
  const masterName = market === 'cna' && symbolOk ? find(sym)?.name : undefined
  const parsed = goalsFromDrafts(drafts, market, ccy)
  const calendar = useManagerQuery<CalendarStatus>('calendar.status')
  const holidays = calendar.data ? calendar.data.upcoming_holidays : null
  const hints = deadlineHints(deadline, today, holidays)
  const nameText = name.trim()
  const noteText = note.trim()
  const nameTooLong = charCount(nameText) > MAX_SYMBOL_NAME_CHARS
  const noteTooLong = charCount(noteText) > MAX_NOTE_CHARS
  const odd = outsideGb2312(nameText + noteText)

  const accountsQ = useManagerQuery<Page<AccountView>>(
    'account.list',
    { fund: fundCode, limit: 200 },
    { enabled: !!fundCode }
  )
  const assigned = useMemo(
    () => new Set((base?.accounts ?? []).map((a) => a.full_account)),
    [base]
  )
  const accounts = useMemo(() => {
    const list = (accountsQ.data?.items ?? []).filter(
      (a) => a.status !== 'closed' || assigned.has(a.full_account)
    )
    const known = new Set(list.map((a) => a.full_account))
    const extra: AccountView[] = (base?.accounts ?? [])
      .filter((a) => !known.has(a.full_account))
      .map((a) => ({
        full_account: a.full_account,
        fund_code: fundCode,
        seq: 0,
        name: a.account_name ?? '',
        status: 'active',
        markets: [market],
        must_change_password: false,
        dma: false,
        created_us: 0,
        updated_us: 0,
        version: 0,
        pending_publish: false,
        pending_persist: false,
      }))
    return [...list, ...extra]
  }, [accountsQ.data, assigned, base, fundCode, market])

  // Unfinished tasks of the symbol in the fund: their accounts cannot take another one.
  const open = useManagerQuery<Page<TaskSummary>>(
    'task.list',
    {
      fund: fundCode,
      market,
      symbol: sym,
      state: 'open',
      status: 'in_progress',
      limit: 50,
    },
    { enabled: !!fundCode && symbolOk }
  )
  const otherIds = (open.data?.items ?? [])
    .map((s) => s.task_id)
    .filter((id) => id !== base?.task_id)
  const others = useManagerQueries<TaskView>(
    'task.get',
    otherIds.map((task_id) => ({ task_id })),
    symbolOk
  )
  const overlap = openAssignments(
    others.data.filter((v): v is TaskView => !!v),
    base?.task_id
  )

  // Position and upper inventory level of the chosen accounts in the symbol (hints only).
  const riskViews = useManagerQueries<RiskView>(
    'risk.get',
    selected.map((full_account) => ({ full_account })),
    symbolOk
  )
  const pickerHints = new Map<string, PickerHint>()
  selected.forEach((a, i) => {
    const v = riskViews.data[i]
    const m = v?.markets.find((x) => x.market === market)
    if (!m) return
    const level = m.levels.find((l) => l.symbol === sym)
    pickerHints.set(a, {
      qty: level ? (level.qty_now ?? level.base_qty ?? null) : 0,
      upper: level?.upper ?? null,
    })
  })
  const qtyGoal =
    parsed.goals?.qty && parsed.goals.qty.cmp === 'gte'
      ? parsed.goals.qty.value
      : null

  const content: TaskContent | null =
    symbolOk && parsed.goals && isDay(deadline)
      ? {
          market,
          symbol: sym,
          symbol_name: nameText || null,
          ccy,
          goals: parsed.goals,
          deadline,
          note: noteText || null,
        }
      : null
  const plan =
    editing && base && content
      ? planEdit(base, content, selected, today.day, reason)
      : null
  const blocked = selected.filter(
    (a) =>
      overlap.has(a) &&
      (!editing || plan?.added.includes(a) || plan?.substantive)
  )
  const deadlineBad = editing ? !!plan?.deadlinePast : hints.past
  const valid =
    !!fundCode &&
    !!content &&
    !deadlineBad &&
    !nameTooLong &&
    !noteTooLong &&
    selected.length > 0 &&
    selected.length <= MAX_TASK_ACCOUNTS &&
    blocked.length === 0 &&
    (!editing || !!plan?.update)
  const stale =
    editing && base && task && task.rev !== base.rev ? task.rev : null

  const create = useManagerMutation<TaskView>('task.create', {
    onSuccess: (a) => {
      toast.success(t('task.created', { id: a.result.task_id }))
      onClose()
      void navigate({
        to: '/tasks/$taskId',
        params: { taskId: String(a.result.task_id) },
      })
    },
  })
  const update = useManagerMutation<TaskView>('task.update', {
    onSuccess: (a) => {
      toast.success(
        t('task.updated', { id: a.result.task_id, rev: a.result.rev })
      )
      onClose()
    },
  })
  const m = editing ? update : create
  const busy = m.isPending

  const reload = async () => {
    const latest = (await refetch?.()) ?? task
    if (latest) setBase(latest)
    update.reset()
  }

  const submit = () => {
    if (!valid || !content) return
    if (editing) {
      if (plan?.update) update.mutate(plan.update)
      return
    }
    create.mutate({
      fund: fundCode,
      market,
      symbol: sym,
      ...(nameText ? { symbol_name: nameText } : {}),
      goals: content.goals,
      deadline,
      ...(noteText ? { note: noteText } : {}),
      accounts: selected,
    })
  }

  // A blank name, or the one filled in here, takes the master's name of the typed symbol; a name
  // the manager typed stays. An existing task's blank name is only shown (placeholder), never
  // filled in unless the symbol is typed again.
  const changeSymbol = (text: string) => {
    setSymbol(text)
    const s = normalizeSymbol(market, text)
    const known =
      market === 'cna' && isTaskSymbol(market, s) ? find(s)?.name : undefined
    const next = followName(name, autoName, known)
    if (next) {
      setName(next.name)
      setAutoName(next.autoFilled)
    }
  }

  const setDraft = (kind: GoalKind, d: Partial<GoalDraft>) =>
    setDrafts((prev) => ({ ...prev, [kind]: { ...prev[kind], ...d } }))

  const refusal = (() => {
    if (errorCode(m.error) !== 4106) return null
    const lists = refusalLists(toAppError(m.error).error?.message)
    if (lists.accounts.length === 0 && lists.tasks.length === 0) return null
    const sep = lang === 'zh-CN' ? '、' : ', '
    return (
      <p className='text-sm text-muted-foreground'>
        {lists.accounts.length > 0
          ? t('task.refusalAccounts', { accounts: lists.accounts.join(sep) })
          : null}
        {lists.tasks.length > 0
          ? ` ${t('task.refusalTasks', { tasks: lists.tasks.map((id) => `#${id}`).join(sep) })}`
          : null}
      </p>
    )
  })()

  const cmpOptions: { value: GoalCmp; label: string }[] = [
    { value: 'gte', label: '≥' },
    { value: 'lte', label: '≤' },
  ]
  const unitOf = (kind: GoalKind) =>
    kind === 'qty' ? (market === 'cna' ? t('task.unitLots') : '') : ccy
  const sep = lang === 'zh-CN' ? '、' : ', '

  const changeLines = (): string[] => {
    if (!plan || !base || !content) return []
    const lines: string[] = []
    for (const f of plan.fields) {
      if (f === 'goals') {
        for (const k of GOAL_KINDS) {
          const a = base.goals[k]
          const b = content.goals[k]
          const from = a ? goalText(k, a, base.market, base.ccy) : '—'
          const to = b ? goalText(k, b, content.market, content.ccy) : '—'
          if (from !== to)
            lines.push(
              t('task.changeLine', { field: t('task.f.goals'), from, to })
            )
        }
      } else if (f === 'accounts') {
        if (plan.added.length > 0)
          lines.push(t('task.previewAdded', { accounts: plan.added.join(sep) }))
        if (plan.removed.length > 0)
          lines.push(
            t('task.previewRemoved', { accounts: plan.removed.join(sep) })
          )
      } else if (f === 'market') {
        lines.push(
          t('task.changeLine', {
            field: t('task.f.market'),
            from: t(`market.${base.market}`),
            to: t(`market.${content.market}`),
          })
        )
      } else {
        const from = base[f] || '—'
        const to = content[f] || '—'
        lines.push(t('task.changeLine', { field: t(`task.f.${f}`), from, to }))
      }
    }
    return lines
  }

  return (
    <Dialog open onOpenChange={(o) => !o && !busy && onClose()}>
      <DialogContent className='max-h-[92vh] overflow-y-auto sm:max-w-3xl'>
        <DialogHeader>
          <DialogTitle>
            {base
              ? t('task.editTitle', { id: base.task_id, rev: base.rev })
              : t('task.new')}
          </DialogTitle>
          <DialogDescription>{t('task.dialogDesc')}</DialogDescription>
        </DialogHeader>
        <div className='grid gap-4'>
          {stale !== null && base ? (
            <StaleAlert
              from={base.rev}
              to={stale}
              onReload={() => void reload()}
            />
          ) : null}
          <div className='grid gap-3 sm:grid-cols-2'>
            <Field label={t('common.fund')}>
              <FundSelect
                value={fundCode}
                onChange={(v) => {
                  setFundCode(v)
                  setSelected([])
                }}
                disabled={editing || !!viewer.soleFund}
              />
            </Field>
            <Field label={t('common.market')} hint={t('task.marketHint')}>
              <OptionSelect
                value={market}
                onChange={(v) => setMarket(v as Market)}
                options={TASK_MARKETS.map((x) => ({
                  value: x,
                  label: t(`market.${x}`),
                }))}
                disabled={TASK_MARKETS.length < 2}
              />
            </Field>
            <Field
              label={t('common.symbol')}
              error={symbol && !symbolOk ? t('task.err.symbol') : undefined}
              hint={
                symbolOk ? (
                  <InstrumentHint symbol={sym} market={market} />
                ) : null
              }
            >
              <Input
                value={symbol}
                onChange={(e) => changeSymbol(e.target.value)}
                maxLength={6}
                className='font-mono'
                placeholder='600519'
              />
            </Field>
            <Field
              label={`${t('task.field.name')} (${t('common.optional')})`}
              error={
                nameTooLong
                  ? t('task.err.tooLong', { n: MAX_SYMBOL_NAME_CHARS })
                  : undefined
              }
              hint={t('task.nameHint')}
            >
              <Input
                value={name}
                onChange={(e) => setName(e.target.value)}
                placeholder={masterName}
              />
            </Field>
          </div>

          <Field
            label={t('task.field.goals')}
            error={parsed.none ? t('task.err.noGoal') : undefined}
          >
            <div className='grid gap-2'>
              {GOAL_KINDS.map((k) => {
                const d = drafts[k]
                const err = parsed.errors[k]
                return (
                  <div key={k} className='grid gap-1'>
                    <div className='flex flex-wrap items-center gap-2'>
                      <Label className='flex w-24 items-center gap-2 font-normal'>
                        <Checkbox
                          checked={d.on}
                          onCheckedChange={(c) =>
                            setDraft(k, { on: c === true })
                          }
                        />
                        {t(`task.goal.${k}`)}
                      </Label>
                      <OptionSelect
                        value={d.cmp}
                        onChange={(v) => setDraft(k, { cmp: v as GoalCmp })}
                        options={cmpOptions}
                        className='w-20 min-w-0'
                        disabled={!d.on}
                      />
                      <Input
                        value={d.text}
                        onChange={(e) =>
                          setDraft(k, { text: e.target.value, on: true })
                        }
                        className='h-9 w-44 text-end font-mono'
                        inputMode='decimal'
                        aria-invalid={d.on && !!err}
                      />
                      <span className='text-sm text-muted-foreground'>
                        {unitOf(k)}
                      </span>
                      {k === 'qty' &&
                      d.on &&
                      parsed.goals?.qty &&
                      market === 'cna' ? (
                        <span className='text-xs text-muted-foreground'>
                          {t('task.lotsShares', { n: parsed.goals.qty.value })}
                        </span>
                      ) : null}
                      {k === 'avg_cost' ? (
                        <span className='text-xs text-muted-foreground'>
                          {t('task.costHint')}
                        </span>
                      ) : null}
                    </div>
                    {d.on && err ? (
                      <p className='ps-26 text-sm text-destructive'>
                        {t(GOAL_ERROR_TEXT[err])}
                      </p>
                    ) : null}
                  </div>
                )
              })}
              {onlyCostGoal(parsed.goals) ? (
                <p className='text-xs text-amber-600 dark:text-amber-400'>
                  {t('task.onlyCostHint')}
                </p>
              ) : null}
            </div>
          </Field>

          <Field
            label={t('task.field.deadline')}
            error={deadlineBad ? t('task.err.deadlinePast') : undefined}
          >
            <div className='space-y-1'>
              <Input
                type='date'
                value={deadline}
                min={today.day}
                onChange={(e) => setDeadline(e.target.value)}
                className='h-9 w-44'
              />
              {hints.nonTrading ? (
                <p className='flex items-center gap-1 text-xs text-amber-600 dark:text-amber-400'>
                  <TriangleAlert className='size-3.5' />
                  {t('task.deadlineNonTrading', { day: hints.nonTrading.day })}
                  {hints.nonTrading.confirmed
                    ? null
                    : ` (${t('task.unconfirmedHoliday')})`}
                </p>
              ) : null}
              {hints.closedToday ? (
                <p className='flex items-center gap-1 text-xs text-amber-600 dark:text-amber-400'>
                  <TriangleAlert className='size-3.5' />
                  {t('task.deadlineClosed')}
                </p>
              ) : null}
            </div>
          </Field>

          <Field
            label={`${t('task.field.note')} (${t('common.optional')})`}
            error={
              noteTooLong
                ? t('task.err.tooLong', { n: MAX_NOTE_CHARS })
                : undefined
            }
            hint={t('task.noteHint')}
          >
            <Textarea
              value={note}
              onChange={(e) => setNote(e.target.value)}
              rows={2}
            />
          </Field>
          {odd.length > 0 ? (
            <p className='text-xs text-amber-600 dark:text-amber-400'>
              {t('task.gbHint', { chars: odd.join(' ') })}
            </p>
          ) : null}

          <Field
            label={t('task.field.accounts')}
            error={
              blocked.length > 0
                ? t('task.err.overlap', { accounts: blocked.join(sep) })
                : selected.length > MAX_TASK_ACCOUNTS
                  ? t('task.err.tooManyAccounts', { n: MAX_TASK_ACCOUNTS })
                  : !fundCode
                    ? t('task.chooseFund')
                    : undefined
            }
          >
            {fundCode ? (
              <AccountPicker
                accounts={accounts}
                selected={selected}
                onChange={setSelected}
                assigned={assigned}
                overlap={overlap}
                hints={pickerHints}
                qtyGoal={qtyGoal}
                market={market}
                loading={accountsQ.isLoading}
              />
            ) : null}
          </Field>

          {editing ? (
            <Field
              label={`${t('task.field.reason')} (${t('common.optional')})`}
            >
              <Input
                value={reason}
                onChange={(e) => setReason(e.target.value)}
              />
            </Field>
          ) : null}

          {editing && plan ? (
            <Alert>
              <AlertDescription className='space-y-1 text-sm'>
                <p className='font-medium text-foreground'>
                  {t('task.preview')}
                </p>
                {plan.update ? (
                  <>
                    {changeLines().map((l, i) => (
                      <p key={i} className='font-mono text-xs'>
                        {l}
                      </p>
                    ))}
                    {plan.substantive ? (
                      <p className='text-amber-700 dark:text-amber-300'>
                        {t('task.previewSubstantive', {
                          n: plan.restarted.length,
                        })}
                        {plan.reopened.length > 0
                          ? ` ${t('task.previewReopened', { accounts: plan.reopened.join(sep) })}`
                          : null}
                      </p>
                    ) : (
                      <p>{t('task.previewPlain')}</p>
                    )}
                  </>
                ) : (
                  <p>{t('task.noChange')}</p>
                )}
              </AlertDescription>
            </Alert>
          ) : null}

          <WriteError
            error={m.error}
            onReload={editing ? () => void reload() : undefined}
            extra={refusal}
          />
        </div>
        <DialogFooter>
          <Button variant='ghost' onClick={onClose} disabled={busy}>
            {t('common.cancel')}
          </Button>
          <SubmitButton
            pending={busy}
            entry={m.entry}
            disabled={!valid || stale !== null}
            onClick={submit}
          >
            {base
              ? t('task.submitEdit', { rev: base.rev + 1 })
              : t('task.submitCreate', { n: selected.length })}
          </SubmitButton>
        </DialogFooter>
      </DialogContent>
    </Dialog>
  )
}
