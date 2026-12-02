import { useState } from 'react'
import { Loader2, TriangleAlert } from 'lucide-react'
import { useT } from '@/i18n/provider'
import { formatTaskQty, MAX_TASK_ACCOUNTS } from '@/lib/tasks'
import type { AccountView, Market } from '@/lib/types'
import { cn } from '@/lib/utils'
import { Button } from '@/components/ui/button'
import { Checkbox } from '@/components/ui/checkbox'
import { Input } from '@/components/ui/input'
import { StatusBadge, ToneBadge } from '@/components/badges'

/** The position of an account in the task's symbol and its upper inventory level today. */
export type PickerHint = { qty: number | null; upper: number | null }

/**
 * The accounts of a task: a searchable checkbox list of the fund's accounts. Only active accounts
 * can be added; an account with an unfinished task of the symbol is disabled and names it. Each
 * row shows the account's position in the symbol and, when it is below a quantity goal, today's
 * upper inventory level (a hint only).
 */
export function AccountPicker({
  accounts,
  selected,
  onChange,
  assigned,
  overlap,
  hints,
  qtyGoal,
  market,
  loading,
}: {
  accounts: AccountView[]
  selected: string[]
  onChange: (next: string[]) => void
  /** Accounts on the task now (they stay selectable whatever their status). */
  assigned: Set<string>
  /** Accounts with an unfinished task of the symbol, and that task. */
  overlap: Map<string, number>
  hints: Map<string, PickerHint>
  /** Shares of an at-least quantity goal, when the form has one. */
  qtyGoal: number | null
  market: Market
  loading?: boolean
}) {
  const { t } = useT()
  const [search, setSearch] = useState('')
  const chosen = new Set(selected)
  const q = search.trim().toLowerCase()
  const rows = accounts.filter(
    (a) =>
      !q ||
      a.full_account.toLowerCase().includes(q) ||
      a.name.toLowerCase().includes(q)
  )
  const selectable = (a: AccountView) =>
    (a.status === 'active' || assigned.has(a.full_account)) &&
    !overlap.has(a.full_account)
  const toggle = (account: string, on: boolean) =>
    onChange(
      on ? [...selected, account] : selected.filter((x) => x !== account)
    )
  const selectAll = () => {
    const next = [...selected]
    for (const a of rows) {
      if (next.length >= MAX_TASK_ACCOUNTS) break
      if (selectable(a) && !chosen.has(a.full_account))
        next.push(a.full_account)
    }
    onChange(next)
  }

  return (
    <div className='space-y-2'>
      <div className='flex flex-wrap items-center gap-2'>
        <Input
          value={search}
          onChange={(e) => setSearch(e.target.value)}
          placeholder={t('task.accountsSearch')}
          className='h-8 w-56'
        />
        <span className='text-sm text-muted-foreground'>
          {t('task.accountsPicked', {
            n: selected.length,
            total: accounts.length,
          })}
        </span>
        <Button
          type='button'
          variant='outline'
          size='sm'
          onClick={selectAll}
          disabled={rows.length === 0}
        >
          {t('task.selectAll')}
        </Button>
        <Button
          type='button'
          variant='ghost'
          size='sm'
          onClick={() => onChange([])}
          disabled={selected.length === 0}
        >
          {t('task.clear')}
        </Button>
      </div>
      <div className='max-h-64 overflow-y-auto rounded-md border'>
        {loading ? (
          <Loader2 className='mx-auto my-4 animate-spin text-muted-foreground' />
        ) : rows.length === 0 ? (
          <p className='p-3 text-sm text-muted-foreground'>
            {t('task.noAccounts')}
          </p>
        ) : (
          rows.map((a) => {
            const on = chosen.has(a.full_account)
            const other = overlap.get(a.full_account)
            const hint = hints.get(a.full_account)
            const below =
              on &&
              qtyGoal !== null &&
              hint?.upper !== null &&
              hint?.upper !== undefined &&
              hint.upper < qtyGoal
            return (
              <label
                key={a.full_account}
                className={cn(
                  'flex cursor-pointer items-center gap-3 border-b px-3 py-1.5 text-sm last:border-b-0',
                  !selectable(a) && !on && 'cursor-not-allowed opacity-60'
                )}
              >
                <Checkbox
                  checked={on}
                  disabled={!on && !selectable(a)}
                  onCheckedChange={(c) => toggle(a.full_account, c === true)}
                />
                <span className='font-mono'>{a.full_account}</span>
                <span className='min-w-0 flex-1 truncate'>{a.name}</span>
                {a.status !== 'active' ? (
                  <StatusBadge status={a.status} />
                ) : null}
                {other !== undefined ? (
                  <ToneBadge tone='warn'>
                    {t('task.hasTask', { id: other })}
                  </ToneBadge>
                ) : null}
                {on && hint ? (
                  <span className='text-xs whitespace-nowrap text-muted-foreground'>
                    {t('task.position', {
                      qty:
                        hint.qty === null
                          ? '—'
                          : market === 'cna'
                            ? t('task.lots', {
                                n: formatTaskQty(hint.qty, market),
                              })
                            : formatTaskQty(hint.qty, market),
                    })}
                  </span>
                ) : null}
                {below && hint?.upper !== null && hint?.upper !== undefined ? (
                  <span className='inline-flex items-center gap-1 text-xs whitespace-nowrap text-amber-600 dark:text-amber-400'>
                    <TriangleAlert className='size-3.5' />
                    {t('task.upper', {
                      qty:
                        market === 'cna'
                          ? t('task.lots', {
                              n: formatTaskQty(hint.upper, market),
                            })
                          : formatTaskQty(hint.upper, market),
                    })}
                  </span>
                ) : null}
              </label>
            )
          })
        )}
      </div>
    </div>
  )
}
