import { useState } from 'react'
import { useT } from '@/i18n/provider'
import { isMessageKey } from '@/i18n/translate'
import { dayToUs, formatUs } from '@/lib/time'
import type { AuditRow } from '@/lib/types'
import { useFundColumn } from '@/hooks/use-fund-column'
import { useFundLabel } from '@/hooks/use-fund-label'
import { useManagerList } from '@/hooks/use-manager'
import { Input } from '@/components/ui/input'
import {
  Sheet,
  SheetContent,
  SheetDescription,
  SheetHeader,
  SheetTitle,
} from '@/components/ui/sheet'
import { ToneBadge } from '@/components/badges'
import { FundSelect, JsonBlock, KeyValues } from '@/components/fields'
import { PageShell } from '@/components/layout/page-shell'
import { SimpleTable, type Column } from '@/components/simple-table'

export function Audit() {
  const { t, lang } = useT()
  const fundName = useFundLabel()
  const fundColumn = useFundColumn<AuditRow>((r) => r.fund_code)
  const [fund, setFund] = useState('')
  const [op, setOp] = useState('')
  const [actor, setActor] = useState('')
  const [from, setFrom] = useState('')
  const [to, setTo] = useState('')
  const [open, setOpen] = useState<AuditRow | null>(null)
  const list = useManagerList<AuditRow>('audit.list', {
    fund,
    op: op.trim(),
    actor: /^\d+$/.test(actor.trim()) ? Number(actor.trim()) : undefined,
    from_us: dayToUs(from),
    to_us: dayToUs(to, true),
  })
  const opName = (o: string) => {
    const key = `op.${o}`
    return isMessageKey(key) ? t(key) : o
  }

  const columns: Column<AuditRow>[] = [
    {
      id: 'time',
      header: t('common.time'),
      cell: (r) => formatUs(r.ts_us, lang),
    },
    {
      id: 'op',
      header: t('common.operation'),
      cell: (r) => <span title={r.op}>{opName(r.op)}</span>,
    },
    {
      id: 'target',
      header: t('common.target'),
      cell: (r) => <span className='font-mono text-xs'>{r.target}</span>,
    },
    ...fundColumn,
    {
      id: 'actor',
      header: t('common.actor'),
      cell: (r) =>
        (r.actor_user_id != null ? `#${r.actor_user_id}` : '—') +
        (r.actor_role ? ` ${t(`role.${r.actor_role}`)}` : ''),
    },
    { id: 'peer', header: t('audit.peerIp'), cell: (r) => r.peer_ip ?? '—' },
    {
      id: 'result',
      header: t('common.result'),
      cell: (r) => (
        <ToneBadge tone={r.result === 'ok' ? 'ok' : 'bad'}>
          {r.result}
        </ToneBadge>
      ),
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

  return (
    <PageShell title={t('audit.title')} desc={t('audit.desc')}>
      <div className='mb-3 flex flex-wrap gap-2'>
        <FundSelect value={fund} onChange={setFund} allowAll />
        <Input
          value={op}
          onChange={(e) => setOp(e.target.value)}
          placeholder={t('audit.opFilter')}
          className='h-9 w-64 font-mono'
        />
        <Input
          value={actor}
          onChange={(e) => setActor(e.target.value)}
          placeholder={`${t('common.actor')} #`}
          className='h-9 w-28'
        />
        <Input
          type='date'
          value={from}
          onChange={(e) => setFrom(e.target.value)}
          className='h-9 w-40'
          aria-label={t('common.fromDate')}
        />
        <Input
          type='date'
          value={to}
          onChange={(e) => setTo(e.target.value)}
          className='h-9 w-40'
          aria-label={t('common.toDate')}
        />
      </div>
      <SimpleTable
        columns={columns}
        rows={list.rows}
        rowKey={(r) => r.audit_uid}
        loading={list.isLoading}
        error={list.error}
        onRowClick={setOpen}
        hasMore={list.hasNextPage}
        loadingMore={list.isFetchingNextPage}
        onLoadMore={() => void list.fetchNextPage()}
      />
      <Sheet open={!!open} onOpenChange={(o) => !o && setOpen(null)}>
        <SheetContent className='w-full overflow-y-auto sm:max-w-2xl'>
          <SheetHeader>
            <SheetTitle>{open ? opName(open.op) : ''}</SheetTitle>
            <SheetDescription className='font-mono text-xs'>
              {open?.audit_uid}
            </SheetDescription>
          </SheetHeader>
          {open ? (
            <div className='space-y-4 px-4 pb-8'>
              <KeyValues
                items={[
                  [t('common.time'), formatUs(open.ts_us, lang)],
                  [
                    t('common.operation'),
                    <span key='o' className='font-mono'>
                      {open.op}
                    </span>,
                  ],
                  [
                    t('common.target'),
                    <span key='t' className='font-mono'>
                      {open.target}
                    </span>,
                  ],
                  [t('common.fund'), fundName(open.fund_code)],
                  [
                    t('common.actor'),
                    open.actor_user_id != null ? `#${open.actor_user_id}` : '—',
                  ],
                  [t('audit.peerIp'), open.peer_ip ?? '—'],
                  [
                    t('common.requestId'),
                    <span key='r' className='font-mono text-xs'>
                      {open.request_id ?? '—'}
                    </span>,
                  ],
                  [t('common.result'), open.result],
                ]}
              />
              <section>
                <h4 className='mb-1 font-medium'>{t('audit.before')}</h4>
                <JsonBlock value={open.before} />
              </section>
              <section>
                <h4 className='mb-1 font-medium'>{t('audit.after')}</h4>
                <JsonBlock value={open.after} />
              </section>
              <section>
                <h4 className='mb-1 font-medium'>{t('audit.detail')}</h4>
                <JsonBlock value={open.detail} />
              </section>
            </div>
          ) : null}
        </SheetContent>
      </Sheet>
    </PageShell>
  )
}
