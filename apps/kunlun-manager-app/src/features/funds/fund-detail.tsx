import { useState } from 'react'
import { Link } from '@tanstack/react-router'
import { useT } from '@/i18n/provider'
import { useSession } from '@/stores/session'
import { fundLabel } from '@/lib/fund-name'
import { formatUs } from '@/lib/time'
import type { FundView, PnlAnswer } from '@/lib/types'
import { useManagerQuery } from '@/hooks/use-manager'
import { Button } from '@/components/ui/button'
import { Card, CardContent } from '@/components/ui/card'
import { Tabs, TabsContent, TabsList, TabsTrigger } from '@/components/ui/tabs'
import { StatusBadge } from '@/components/badges'
import { ErrorAlert } from '@/components/error-alert'
import { KeyValues } from '@/components/fields'
import { PageShell } from '@/components/layout/page-shell'
import { AccountsView } from '@/features/accounts'
import { BankPanel } from '@/features/bank'
import { AccountPnl } from '@/features/pnl'
import { AsOf, PnlTable } from '@/features/pnl/pnl-table'
import { FundTasks } from '@/features/tasks'
import { FundEditDialog } from './fund-dialogs'

export function FundDetail({ code }: { code: string }) {
  const { t, lang } = useT()
  const isAdmin = useSession((s) => s.login?.session.user.role === 'admin')
  const q = useManagerQuery<FundView>('fund.get', { code })
  const pnl = useManagerQuery<PnlAnswer>('pnl.fund', { fund: code })
  const [editing, setEditing] = useState(false)
  const b = q.data

  return (
    <PageShell
      title={b ? fundLabel(b.code, b.name) : code}
      desc={t('funds.desc')}
      actions={
        <>
          {isAdmin && b ? (
            <Button variant='outline' onClick={() => setEditing(true)}>
              {t('common.edit')}
            </Button>
          ) : null}
          <Button asChild variant='outline'>
            <Link to='/funds'>{t('common.back')}</Link>
          </Button>
        </>
      }
    >
      {q.error ? <ErrorAlert error={q.error} className='mb-3' /> : null}
      <Tabs defaultValue='overview'>
        <TabsList>
          <TabsTrigger value='overview'>{t('funds.tabOverview')}</TabsTrigger>
          <TabsTrigger value='accounts'>{t('funds.tabAccounts')}</TabsTrigger>
          <TabsTrigger value='tasks'>{t('funds.tabTasks')}</TabsTrigger>
          <TabsTrigger value='bank'>{t('funds.tabBank')}</TabsTrigger>
          <TabsTrigger value='pnl'>{t('funds.tabPnl')}</TabsTrigger>
        </TabsList>
        <TabsContent value='overview' className='space-y-4'>
          {b ? (
            <Card>
              <CardContent>
                <KeyValues
                  items={[
                    [
                      t('funds.code'),
                      <span key='c' className='font-mono'>
                        {b.code}
                      </span>,
                    ],
                    [t('common.name'), b.name],
                    [
                      t('common.status'),
                      <StatusBadge key='s' status={b.status} />,
                    ],
                    [
                      t('funds.managers'),
                      b.managers
                        .map((m) => m.display_name || m.username)
                        .join(', ') || '—',
                    ],
                    [t('funds.accountCount'), b.account_count],
                    [
                      t('funds.nextSeq'),
                      <span key='n' className='font-mono'>
                        {String(b.next_account_seq).padStart(7, '0')}
                      </span>,
                    ],
                    [t('common.created'), formatUs(b.created_us, lang)],
                    [t('common.updated'), formatUs(b.updated_us, lang)],
                    [t('common.version'), b.version],
                  ]}
                />
              </CardContent>
            </Card>
          ) : null}
          <PnlTable
            rows={pnl.data?.rows ?? []}
            level='fund'
            loading={pnl.isLoading}
            error={pnl.error}
            drawdown
          />
          <AsOf asOfUs={pnl.data?.as_of_us} />
        </TabsContent>
        <TabsContent value='accounts'>
          <AccountsView fund={code} />
        </TabsContent>
        <TabsContent value='tasks'>
          <FundTasks fund={code} />
        </TabsContent>
        <TabsContent value='bank'>
          <BankPanel fund={code} />
        </TabsContent>
        <TabsContent value='pnl'>
          <AccountPnl fund={code} />
        </TabsContent>
      </Tabs>
      {editing && b ? (
        <FundEditDialog
          key={b.version}
          fund={b}
          onOpenChange={() => setEditing(false)}
        />
      ) : null}
    </PageShell>
  )
}
