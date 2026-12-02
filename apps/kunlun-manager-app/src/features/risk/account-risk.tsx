import { useCallback, useMemo } from 'react'
import { Link } from '@tanstack/react-router'
import { Loader2 } from 'lucide-react'
import { useT } from '@/i18n/provider'
import { marketValues } from '@/lib/risk'
import { formatMs, formatUs } from '@/lib/time'
import type { AccountView, PnlAccountDetailAnswer, RiskView } from '@/lib/types'
import { useManagerQuery } from '@/hooks/use-manager'
import { Button } from '@/components/ui/button'
import { ErrorAlert } from '@/components/error-alert'
import { PageShell } from '@/components/layout/page-shell'
import { LevelsPanel } from './levels-table'
import { LimitCard } from './limit-card'
import { PendingSyncBadge } from './parts'
import { RiskHistory } from './risk-history'
import { useVersionLock } from './use-version-lock'

/**
 * The risk settings of one account: a card per currency pool with its day limit, the inventory
 * levels per market, and the adjustment log.
 */
export function AccountRisk({ account }: { account: string }) {
  const { t, lang } = useT()
  const q = useManagerQuery<RiskView>(
    'risk.get',
    { full_account: account },
    { refetchInterval: 30_000 }
  )
  const acct = useManagerQuery<AccountView>('account.get', {
    full_account: account,
  })
  const pnl = useManagerQuery<PnlAccountDetailAnswer>(
    'pnl.account_detail',
    { full_account: account },
    { refetchInterval: 30_000 }
  )
  const view = q.data
  const { refetch } = q
  const refetchVersion = useCallback(
    async () => (await refetch()).data?.version,
    [refetch]
  )
  const lock = useVersionLock(view?.version, refetchVersion)
  const values = useMemo(() => marketValues(pnl.data?.symbols), [pnl.data])
  const name = acct.data?.name

  const info = view ? (
    <span className='flex flex-wrap items-center gap-x-3 gap-y-1 text-sm'>
      {view.day ? <span>{t('risk.day', { day: view.day })}</span> : null}
      {view.synced_us ? (
        <span>
          {t('risk.syncedAt', { time: formatUs(view.synced_us, lang) })}
        </span>
      ) : (
        <PendingSyncBadge />
      )}
      <span>{t('risk.version', { v: view.version })}</span>
      {q.dataUpdatedAt ? (
        <span>{t('pnl.asOf', { time: formatMs(q.dataUpdatedAt, lang) })}</span>
      ) : null}
    </span>
  ) : (
    t('risk.desc')
  )

  return (
    <PageShell
      title={`${t('risk.title')} · ${account}${name ? ` ${name}` : ''}`}
      desc={info}
      actions={
        <>
          <Button asChild variant='outline' size='sm'>
            <Link to='/pnl/$account' params={{ account }}>
              {t('pnl.detail')}
            </Link>
          </Button>
          <Button asChild variant='outline' size='sm'>
            <Link to='/transfers' search={{ account }}>
              {t('nav.transfers')}
            </Link>
          </Button>
          <Button asChild variant='outline' size='sm'>
            <Link to='/risk'>{t('common.back')}</Link>
          </Button>
        </>
      }
    >
      {q.error ? <ErrorAlert error={q.error} className='mb-3' /> : null}
      {!view ? (
        q.isLoading ? (
          <Loader2 className='mx-auto mt-8 animate-spin text-muted-foreground' />
        ) : null
      ) : (
        <div className='space-y-6'>
          <section className='space-y-3'>
            <h3 className='text-lg font-semibold'>{t('risk.limitsTitle')}</h3>
            {view.pools.length === 0 ? (
              <p className='text-sm text-muted-foreground'>
                {t('risk.noPools')}
              </p>
            ) : (
              <div className='grid gap-4 xl:grid-cols-2'>
                {view.pools.map((p) => (
                  <LimitCard
                    key={p.ccy}
                    account={account}
                    pool={p}
                    lock={lock}
                  />
                ))}
              </div>
            )}
          </section>
          <LevelsPanel
            account={account}
            view={view}
            values={values}
            lock={lock}
          />
          <RiskHistory account={account} view={view} />
        </div>
      )}
    </PageShell>
  )
}
