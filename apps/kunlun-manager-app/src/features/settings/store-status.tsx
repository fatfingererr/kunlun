import { useState } from 'react'
import { toast } from 'sonner'
import { useT } from '@/i18n/provider'
import { isMessageKey } from '@/i18n/translate'
import { reasonText } from '@/lib/errors'
import { formatUs } from '@/lib/time'
import type { LauncherChildView, StoreStatusView } from '@/lib/types'
import { useManagerMutation, useManagerQuery } from '@/hooks/use-manager'
import { Button } from '@/components/ui/button'
import { Card, CardContent, CardHeader, CardTitle } from '@/components/ui/card'
import { Input } from '@/components/ui/input'
import { StoreModeBadge, ToneBadge, type Tone } from '@/components/badges'
import { ConfirmDialog } from '@/components/confirm-dialog'
import { ErrorAlert } from '@/components/error-alert'
import { Field, KeyValues } from '@/components/fields'
import { SimpleTable, type Column } from '@/components/simple-table'

function childTone(c: LauncherChildView): Tone {
  switch (c.state) {
    case 'running':
      return 'ok'
    case 'starting':
    case 'restarting':
      return 'warn'
    case 'gave_up':
    case 'exited':
      return 'bad'
    default:
      return 'muted'
  }
}

/**
 * Four cards: kunlun-system's store mode, the data service behind it, the launcher's children
 * (kunlun-data is restarted on failure) and the emergency journal's suspensions still waiting
 * for the database. An admin can unblock a blocked store.
 */
export function StoreStatus() {
  const { t, lang } = useT()
  const q = useManagerQuery<StoreStatusView>('store.status', undefined, {
    refetchInterval: 5_000,
  })
  const [unblocking, setUnblocking] = useState(false)
  const [reason, setReason] = useState('')
  const unblock = useManagerMutation<StoreStatusView>('store.unblock', {
    onSuccess: () => {
      toast.success(t('store.unblocked'))
      setUnblocking(false)
      setReason('')
    },
  })
  const s = q.data

  const childCols: Column<LauncherChildView>[] = [
    {
      id: 'name',
      header: t('store.child'),
      cell: (c) => {
        const key = `service.${c.name}`
        return isMessageKey(key) ? (
          t(key)
        ) : (
          <span className='font-mono'>kunlun-{c.name}</span>
        )
      },
    },
    {
      id: 'state',
      header: t('common.state'),
      cell: (c) => (
        <ToneBadge tone={childTone(c)}>{t(`store.child.${c.state}`)}</ToneBadge>
      ),
    },
    { id: 'pid', header: t('store.pid'), cell: (c) => c.pid ?? '—' },
    {
      id: 'restarts',
      header: t('store.restarts'),
      cell: (c) =>
        c.restart_burst > 0
          ? `${c.restarts} / ${c.restart_burst}`
          : String(c.restarts),
    },
    {
      id: 'exit',
      header: t('store.lastExit'),
      cell: (c) =>
        c.last_exit_code != null
          ? `${c.last_exit_code} · ${formatUs(c.last_exit_us, lang)}`
          : '—',
    },
    {
      id: 'next',
      header: t('store.nextRestart'),
      cell: (c) => formatUs(c.next_restart_us, lang),
    },
  ]

  return (
    <div className='w-full space-y-4 overflow-y-auto pb-8'>
      <div className='flex items-start justify-between gap-2'>
        <div>
          <h3 className='text-lg font-medium'>{t('store.title')}</h3>
          <p className='text-sm text-muted-foreground'>{t('store.desc')}</p>
        </div>
        {s?.mode === 'blocked' ? (
          <Button variant='destructive' onClick={() => setUnblocking(true)}>
            {t('store.unblock')}
          </Button>
        ) : null}
      </div>
      {q.error ? <ErrorAlert error={q.error} /> : null}
      <div className='grid gap-4 xl:grid-cols-2'>
        <Card>
          <CardHeader>
            <CardTitle>{t('store.system')}</CardTitle>
          </CardHeader>
          <CardContent>
            <KeyValues
              items={[
                [t('store.mode'), <StoreModeBadge key='m' mode={s?.mode} />],
                [t('store.since'), formatUs(s?.since_us, lang)],
                [
                  t('store.reason'),
                  s?.reason ? (reasonText(s.reason, lang) ?? s.reason) : '—',
                ],
                [t('store.epoch'), s?.epoch ?? '—'],
                [t('store.headSeq'), s?.head_seq ?? '—'],
                [
                  t('store.inDoubt'),
                  s?.in_doubt ? (
                    <span key='d' className='font-mono text-xs'>
                      {s.in_doubt.write_set_uid}
                    </span>
                  ) : (
                    '—'
                  ),
                ],
              ]}
            />
          </CardContent>
        </Card>
        <Card>
          <CardHeader>
            <CardTitle>{t('store.data')}</CardTitle>
          </CardHeader>
          <CardContent>
            {s?.data ? (
              <KeyValues
                items={[
                  [
                    t('store.dataMode'),
                    <ToneBadge
                      key='m'
                      tone={
                        s.data.mode === 'buffered' ||
                        s.data.mode === 'replaying'
                          ? 'warn'
                          : s.data.mode === 'starting'
                            ? 'info'
                            : 'ok'
                      }
                    >
                      {t(`store.dataMode.${s.data.mode}`)}
                    </ToneBadge>,
                  ],
                  [
                    t('store.nas'),
                    <ToneBadge
                      key='n'
                      tone={
                        s.data.nas === 'down'
                          ? 'bad'
                          : s.data.nas === 'up'
                            ? 'ok'
                            : 'muted'
                      }
                    >
                      {t(`store.nas.${s.data.nas}`)}
                    </ToneBadge>,
                  ],
                  [t('store.epoch'), s.data.epoch],
                  [t('store.headSeq'), s.data.head_seq],
                  [t('store.bufferRows'), s.data.buffer_rows],
                  [
                    t('store.bufferOldest'),
                    formatUs(s.data.buffer_oldest_us, lang),
                  ],
                  [
                    t('store.lastReplay'),
                    formatUs(s.data.last_replay_us, lang),
                  ],
                  [t('store.replayedTo'), s.data.replayed_to_seq ?? '—'],
                  [
                    t('store.lastCheck'),
                    s.data.last_check ? (
                      <ToneBadge
                        key='c'
                        tone={s.data.last_check === 'ok' ? 'ok' : 'bad'}
                      >
                        {s.data.last_check}
                      </ToneBadge>
                    ) : (
                      '—'
                    ),
                  ],
                ]}
              />
            ) : (
              <p className='text-sm text-muted-foreground'>
                {t('store.noData')}
              </p>
            )}
          </CardContent>
        </Card>
        <Card>
          <CardHeader>
            <CardTitle>{t('store.launcher')}</CardTitle>
          </CardHeader>
          <CardContent>
            {s && s.launcher.length === 0 ? (
              <p className='text-sm text-muted-foreground'>
                {t('store.launcherOff')}
              </p>
            ) : (
              <SimpleTable
                columns={childCols}
                rows={s?.launcher ?? []}
                rowKey={(c) => c.name}
                loading={q.isLoading}
              />
            )}
          </CardContent>
        </Card>
        <Card>
          <CardHeader>
            <CardTitle>{t('store.emergency')}</CardTitle>
          </CardHeader>
          <CardContent>
            <KeyValues
              items={[
                [
                  t('store.pendingRecords'),
                  <ToneBadge
                    key='p'
                    tone={
                      (s?.emergency.pending_records ?? 0) > 0 ? 'warn' : 'ok'
                    }
                  >
                    {s?.emergency.pending_records ?? 0}
                  </ToneBadge>,
                ],
                [
                  t('store.lastGeneration'),
                  s?.emergency.last_generation ?? '—',
                ],
                [
                  t('store.oldestPending'),
                  formatUs(s?.emergency.oldest_pending_us, lang),
                ],
              ]}
            />
          </CardContent>
        </Card>
      </div>
      <ConfirmDialog
        open={unblocking}
        onOpenChange={(o) => !o && !unblock.isPending && setUnblocking(false)}
        title={t('store.unblock')}
        desc={t('store.unblockDesc')}
        destructive
        disabled={reason.trim() === ''}
        isLoading={unblock.isPending}
        handleConfirm={() => unblock.mutate({ reason: reason.trim() })}
      >
        <Field label={t('common.reason')}>
          <Input value={reason} onChange={(e) => setReason(e.target.value)} />
        </Field>
        {unblock.error ? <ErrorAlert error={unblock.error} /> : null}
      </ConfirmDialog>
    </div>
  )
}
