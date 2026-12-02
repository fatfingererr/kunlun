import { useCallback, useState } from 'react'
import { useT } from '@/i18n/provider'
import { reasonText } from '@/lib/errors'
import { revisionDiff, type ContentChange } from '@/lib/tasks'
import { formatUs } from '@/lib/time'
import type {
  Market,
  TaskRevisionContent,
  TaskRevisionRow,
  TaskView,
} from '@/lib/types'
import { useInstruments } from '@/hooks/use-instruments'
import { useManagerList } from '@/hooks/use-manager'
import { Card, CardContent, CardHeader, CardTitle } from '@/components/ui/card'
import {
  Sheet,
  SheetContent,
  SheetDescription,
  SheetHeader,
  SheetTitle,
} from '@/components/ui/sheet'
import { ToneBadge } from '@/components/badges'
import { JsonBlock, KeyValues } from '@/components/fields'
import { SimpleTable, type Column } from '@/components/simple-table'
import { useGoalsText, useGoalText } from './use-task-text'

/** One difference between two revisions as a line of text. */
function useChangeText() {
  const { t, lang } = useT()
  const goalText = useGoalText()
  const sep = lang === 'zh-CN' ? '、' : ', '
  return useCallback(
    (c: ContentChange, market: Market, ccy: string): string => {
      if (c.field === 'goals') {
        return t('task.changeLine', {
          field: t(`task.goal.${c.kind}`),
          from: c.from ? goalText(c.kind, c.from, market, ccy) : '—',
          to: c.to ? goalText(c.kind, c.to, market, ccy) : '—',
        })
      }
      if (c.field === 'accounts') {
        return [
          c.added.length > 0
            ? t('task.previewAdded', { accounts: c.added.join(sep) })
            : '',
          c.removed.length > 0
            ? t('task.previewRemoved', { accounts: c.removed.join(sep) })
            : '',
        ]
          .filter(Boolean)
          .join(lang === 'zh-CN' ? '；' : '; ')
      }
      const shown = (v: string | null) =>
        v === null ? '—' : c.field === 'market' ? t(`market.${v as Market}`) : v
      return t('task.changeLine', {
        field: t(`task.f.${c.field}`),
        from: shown(c.from),
        to: shown(c.to),
      })
    },
    [t, lang, goalText, sep]
  )
}

/**
 * The revisions of a task (`task.history` with `kind` `revisions`, newest first): who changed
 * what and when, and which accounts went back to `in_progress`. A row opens a drawer with the
 * revision's full content and its differences from the revision before (compared here).
 */
export function RevisionHistory({ view }: { view: TaskView }) {
  const { t, lang } = useT()
  const goalsText = useGoalsText()
  const changeText = useChangeText()
  const { label } = useInstruments()
  const [open, setOpen] = useState<TaskRevisionRow | null>(null)
  const list = useManagerList<TaskRevisionRow>(
    'task.history',
    { task_id: view.task_id, kind: 'revisions' },
    200
  )
  const rows = list.rows
  const sep = lang === 'zh-CN' ? '、' : ', '
  const prevOf = (
    r: TaskRevisionRow
  ): TaskRevisionContent | null | undefined =>
    r.rev <= 1 ? null : rows.find((x) => x.rev === r.rev - 1)?.content

  const contentLine = (c: TaskRevisionContent) =>
    t('task.contentLine', {
      symbol: label(c.symbol, c.market, c.symbol_name),
      goals: goalsText(c.goals, c.market, c.ccy),
      deadline: c.deadline,
      n: c.accounts.length,
    })

  const summary = (r: TaskRevisionRow): string[] => {
    if (r.op === 'create') return [contentLine(r.content)]
    const prev = prevOf(r)
    if (prev === undefined) {
      return [(r.changed ?? []).map((f) => t(`task.f.${f}`)).join(sep) || '—']
    }
    const lines = revisionDiff(prev, r.content).map((c) =>
      changeText(c, r.content.market, r.content.ccy)
    )
    return lines.length > 0 ? lines : ['—']
  }

  const actor = (r: TaskRevisionRow) => {
    if (!r.actor_role)
      return <ToneBadge tone='muted'>{t('task.system')}</ToneBadge>
    const who =
      r.actor_username ??
      (r.actor_user_id != null ? `#${r.actor_user_id}` : '—')
    return `${who} ${t(`role.${r.actor_role}`)}`
  }

  const reasonOf = (r: TaskRevisionRow) =>
    r.reason
      ? r.op === 'system'
        ? (reasonText(r.reason, lang) ?? r.reason)
        : r.reason
      : null

  const columns: Column<TaskRevisionRow>[] = [
    {
      id: 'rev',
      header: t('task.col.rev'),
      cell: (r) => <span className='font-mono font-medium'>r{r.rev}</span>,
    },
    {
      id: 'time',
      header: t('common.time'),
      cell: (r) => formatUs(r.created_us, lang),
    },
    { id: 'actor', header: t('common.actor'), cell: actor },
    {
      id: 'op',
      header: t('common.operation'),
      cell: (r) => (
        <div className='flex flex-wrap items-center gap-1'>
          {t(`task.op.${r.op}`)}
          {r.substantive ? (
            <ToneBadge tone='warn'>{t('task.substantive')}</ToneBadge>
          ) : null}
        </div>
      ),
    },
    {
      id: 'change',
      header: t('task.col.change'),
      cell: (r) => (
        <div className='space-y-0.5 font-mono text-xs whitespace-normal'>
          {summary(r).map((l, i) => (
            <div key={i}>{l}</div>
          ))}
          {(r.reopened ?? []).length > 0 ? (
            <div className='text-amber-700 dark:text-amber-300'>
              {t('task.reopened', { accounts: (r.reopened ?? []).join(sep) })}
            </div>
          ) : null}
        </div>
      ),
    },
    {
      id: 'reason',
      header: t('common.reason'),
      cell: (r) => {
        const text = reasonOf(r)
        return text ? <span className='whitespace-normal'>{text}</span> : '—'
      },
    },
    {
      id: 'replay',
      header: '',
      cell: (r) =>
        r.pending_replay ? (
          <ToneBadge tone='muted'>{t('transfers.pendingReplay')}</ToneBadge>
        ) : null,
    },
  ]

  const prev = open ? prevOf(open) : null

  return (
    <Card className='gap-4'>
      <CardHeader>
        <CardTitle>{t('task.historyTitle')}</CardTitle>
      </CardHeader>
      <CardContent>
        <SimpleTable
          columns={columns}
          rows={rows}
          rowKey={(r) => String(r.rev)}
          loading={list.isLoading}
          error={list.error}
          onRowClick={setOpen}
          hasMore={list.hasNextPage}
          loadingMore={list.isFetchingNextPage}
          onLoadMore={() => void list.fetchNextPage()}
        />
      </CardContent>
      <Sheet open={!!open} onOpenChange={(o) => !o && setOpen(null)}>
        <SheetContent className='w-full overflow-y-auto sm:max-w-2xl'>
          <SheetHeader>
            <SheetTitle>
              {open ? `r${open.rev} · ${t(`task.op.${open.op}`)}` : ''}
            </SheetTitle>
            <SheetDescription className='font-mono text-xs'>
              {open ? `task:${open.task_id}` : ''}
            </SheetDescription>
          </SheetHeader>
          {open ? (
            <div className='space-y-4 px-4 pb-8'>
              <KeyValues
                items={[
                  [t('common.time'), formatUs(open.created_us, lang)],
                  [t('common.actor'), actor(open)],
                  [t('common.operation'), t(`task.op.${open.op}`)],
                  [
                    t('task.substantive'),
                    open.substantive ? t('common.yes') : t('common.no'),
                  ],
                  [
                    t('task.reopenedLabel'),
                    (open.reopened ?? []).join(sep) || '—',
                  ],
                  [t('audit.peerIp'), open.peer_ip ?? '—'],
                  [
                    t('common.requestId'),
                    <span key='r' className='font-mono text-xs'>
                      {open.request_id ?? '—'}
                    </span>,
                  ],
                  [t('common.reason'), reasonOf(open) ?? '—'],
                ]}
              />
              <section className='space-y-1'>
                <h4 className='font-medium'>
                  {t('task.revContent', { rev: open.rev })}
                </h4>
                <KeyValues
                  items={[
                    [t('task.f.market'), t(`market.${open.content.market}`)],
                    [
                      t('task.f.symbol'),
                      <span key='s' className='font-mono'>
                        {open.content.symbol}
                      </span>,
                    ],
                    [t('task.f.symbol_name'), open.content.symbol_name || '—'],
                    [
                      t('task.f.goals'),
                      goalsText(
                        open.content.goals,
                        open.content.market,
                        open.content.ccy
                      ),
                    ],
                    [t('task.f.deadline'), open.content.deadline],
                    [t('task.f.note'), open.content.note || '—'],
                    [
                      t('task.f.accounts'),
                      <span key='a' className='font-mono text-xs'>
                        {open.content.accounts.join(sep) || '—'}
                      </span>,
                    ],
                    [t('common.state'), t(`task.state.${open.content.state}`)],
                  ]}
                />
              </section>
              {open.rev > 1 ? (
                <section className='space-y-1'>
                  <h4 className='font-medium'>
                    {t('task.revDiff', { rev: open.rev - 1 })}
                  </h4>
                  {prev ? (
                    <div className='space-y-0.5 font-mono text-xs'>
                      {revisionDiff(prev, open.content).map((c, i) => (
                        <div key={i}>
                          {changeText(c, open.content.market, open.content.ccy)}
                        </div>
                      ))}
                      {revisionDiff(prev, open.content).length === 0 ? (
                        <div>—</div>
                      ) : null}
                    </div>
                  ) : (
                    <p className='text-sm text-muted-foreground'>
                      {t('task.prevNotLoaded')}
                    </p>
                  )}
                </section>
              ) : null}
              <section>
                <h4 className='mb-1 font-medium'>{t('task.rawContent')}</h4>
                <JsonBlock value={open.content} />
              </section>
            </div>
          ) : null}
        </SheetContent>
      </Sheet>
    </Card>
  )
}
