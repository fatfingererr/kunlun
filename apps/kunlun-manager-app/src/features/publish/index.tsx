import { useState } from 'react'
import { toast } from 'sonner'
import { useT } from '@/i18n/provider'
import { useSession } from '@/stores/session'
import { errorCode } from '@/lib/errors'
import { formatUs } from '@/lib/time'
import type {
  ConsumerStatus,
  DirectoryStatus,
  PublicationRow,
  PublishResult,
} from '@/lib/types'
import {
  useManagerList,
  useManagerMutation,
  useManagerQuery,
} from '@/hooks/use-manager'
import { Button } from '@/components/ui/button'
import { Card, CardContent, CardHeader, CardTitle } from '@/components/ui/card'
import { Input } from '@/components/ui/input'
import { ToneBadge } from '@/components/badges'
import { ConfirmDialog } from '@/components/confirm-dialog'
import { ErrorAlert } from '@/components/error-alert'
import { Field, KeyValues } from '@/components/fields'
import { PageShell } from '@/components/layout/page-shell'
import { SimpleTable, type Column } from '@/components/simple-table'

export function Publish() {
  const { t, lang } = useT()
  const isAdmin = useSession((s) => s.login?.session.user.role === 'admin')
  const status = useManagerQuery<DirectoryStatus>(
    'directory.status',
    undefined,
    { refetchInterval: 15_000 }
  )
  const history = useManagerList<PublicationRow>('directory.history')
  const [confirming, setConfirming] = useState<'normal' | 'shrink' | null>(null)
  const [reason, setReason] = useState('')
  const publish = useManagerMutation<PublishResult>('directory.publish', {
    onSuccess: (a) => {
      toast.success(
        t('publish.done', { g: a.result.generation, n: a.result.account_count })
      )
      setConfirming(null)
      setReason('')
    },
    onError: (e) => {
      // The shrink guard asks for a second confirmation.
      if (errorCode(e) === 4104) setConfirming('shrink')
    },
  })
  const s = status.data

  const consumerCols: Column<ConsumerStatus>[] = [
    { id: 'consumer', header: t('publish.consumer'), cell: (c) => c.consumer },
    { id: 'view', header: t('publish.view'), cell: (c) => c.view },
    {
      id: 'connected',
      header: t('publish.connected'),
      cell: (c) => (
        <ToneBadge tone={c.connected ? 'ok' : 'bad'}>
          {c.connected ? t('common.yes') : t('common.no')}
        </ToneBadge>
      ),
    },
    {
      id: 'acked',
      header: t('publish.acked'),
      cell: (c) => c.acked_generation ?? '—',
    },
    {
      id: 'status',
      header: t('common.status'),
      cell: (c) =>
        c.status ? (
          <ToneBadge
            tone={
              c.status === 'applied'
                ? c.acked_generation === s?.generation
                  ? 'ok'
                  : 'warn'
                : 'bad'
            }
          >
            {t(`publish.ack.${c.status}`)}
          </ToneBadge>
        ) : (
          '—'
        ),
    },
    {
      id: 'last',
      header: t('publish.lastAck'),
      cell: (c) => formatUs(c.last_ack_us, lang),
    },
    { id: 'detail', header: t('audit.detail'), cell: (c) => c.detail ?? '—' },
  ]
  const historyCols: Column<PublicationRow>[] = [
    {
      id: 'gen',
      header: t('common.generation'),
      cell: (p) => <span className='font-mono'>{p.generation}</span>,
    },
    {
      id: 'time',
      header: t('publish.publishedAt'),
      cell: (p) => formatUs(p.published_us, lang),
    },
    {
      id: 'reason',
      header: t('publish.reason'),
      cell: (p) => (
        <ToneBadge
          tone={
            p.reason === 'emergency'
              ? 'bad'
              : p.reason === 'security'
                ? 'warn'
                : 'muted'
          }
        >
          {t(`publish.reason.${p.reason}`)}
        </ToneBadge>
      ),
    },
    {
      id: 'accounts',
      header: t('publish.accounts'),
      cell: (p) => p.account_count,
      className: 'text-end',
    },
    {
      id: 'hwm',
      header: t('publish.ledgerHwm'),
      cell: (p) => p.ledger_hwm,
      className: 'text-end',
    },
    {
      id: 'base',
      header: t('publish.base'),
      cell: (p) => p.base_generation ?? '—',
    },
    {
      id: 'actor',
      header: t('common.actor'),
      cell: (p) => p.actor_user_id ?? '—',
    },
    {
      id: 'replay',
      header: '',
      cell: (p) =>
        p.pending_replay ? (
          <ToneBadge tone='muted'>{t('transfers.pendingReplay')}</ToneBadge>
        ) : null,
    },
  ]

  return (
    <PageShell
      title={t('publish.title')}
      desc={t('publish.desc')}
      actions={
        isAdmin ? (
          <Button
            onClick={() => setConfirming('normal')}
            disabled={publish.isPending}
          >
            {t('publish.now')}
          </Button>
        ) : null
      }
    >
      {status.error ? (
        <ErrorAlert error={status.error} className='mb-3' />
      ) : null}
      <div className='grid gap-4 lg:grid-cols-[minmax(0,22rem)_1fr]'>
        <Card>
          <CardHeader>
            <CardTitle>{t('publish.current')}</CardTitle>
          </CardHeader>
          <CardContent>
            <KeyValues
              items={[
                [t('common.generation'), s?.generation ?? '—'],
                [t('publish.publishedAt'), formatUs(s?.published_us, lang)],
                [
                  t('publish.reason'),
                  s?.reason ? t(`publish.reason.${s.reason}`) : '—',
                ],
                [t('publish.accounts'), s?.account_count ?? '—'],
                [t('publish.pendingChanges'), s?.pending_changes ?? '—'],
                [t('publish.nextPublish'), formatUs(s?.next_publish_us, lang)],
                ...(s?.waiting_for_data
                  ? ([
                      [
                        t('common.status'),
                        <ToneBadge key='w' tone='warn'>
                          {t('publish.waitingForData')}
                        </ToneBadge>,
                      ],
                    ] as [React.ReactNode, React.ReactNode][])
                  : []),
              ]}
            />
          </CardContent>
        </Card>
        <Card>
          <CardHeader>
            <CardTitle>{t('publish.consumers')}</CardTitle>
          </CardHeader>
          <CardContent>
            <SimpleTable
              columns={consumerCols}
              rows={s?.consumers ?? []}
              rowKey={(c) => `${c.consumer}|${c.view}`}
              loading={status.isLoading}
            />
          </CardContent>
        </Card>
      </div>
      <h3 className='mt-6 mb-2 font-medium'>{t('publish.history')}</h3>
      <SimpleTable
        columns={historyCols}
        rows={history.rows}
        rowKey={(p) => String(p.generation)}
        loading={history.isLoading}
        error={history.error}
        hasMore={history.hasNextPage}
        loadingMore={history.isFetchingNextPage}
        onLoadMore={() => void history.fetchNextPage()}
      />
      <ConfirmDialog
        open={confirming !== null}
        onOpenChange={(o) => !o && !publish.isPending && setConfirming(null)}
        title={t('publish.now')}
        desc={
          confirming === 'shrink'
            ? t('publish.shrinkDesc')
            : t('publish.nowDesc')
        }
        destructive={confirming === 'shrink'}
        isLoading={publish.isPending}
        handleConfirm={() =>
          publish.mutate({
            reason: reason.trim(),
            ...(confirming === 'shrink' ? { confirm_shrink: true } : {}),
          })
        }
      >
        <Field label={t('common.reasonOptional')}>
          <Input value={reason} onChange={(e) => setReason(e.target.value)} />
        </Field>
        {publish.error && errorCode(publish.error) !== 4104 ? (
          <ErrorAlert error={publish.error} />
        ) : null}
      </ConfirmDialog>
    </PageShell>
  )
}
