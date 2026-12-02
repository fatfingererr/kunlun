import { Link } from '@tanstack/react-router'
import { useT } from '@/i18n/provider'
import type { Page, TransferView } from '@/lib/types'
import { useManagerQuery } from '@/hooks/use-manager'
import { Button } from '@/components/ui/button'
import { Card, CardContent, CardHeader, CardTitle } from '@/components/ui/card'
import { TransferTable } from '@/features/transfers/transfer-table'

/** The newest transfers the session sees, with a link to the transfer page. */
export function RecentTransfers() {
  const { t } = useT()
  const transfers = useManagerQuery<Page<TransferView>>('transfer.list', {
    limit: 8,
  })
  return (
    <Card>
      <CardHeader className='flex flex-row items-center justify-between'>
        <CardTitle>{t('dashboard.recentTransfers')}</CardTitle>
        <Button asChild variant='outline' size='sm'>
          <Link to='/transfers'>{t('dashboard.viewAll')}</Link>
        </Button>
      </CardHeader>
      <CardContent>
        <TransferTable
          rows={transfers.data?.items ?? []}
          loading={transfers.isLoading}
          error={transfers.error}
          compact
        />
      </CardContent>
    </Card>
  )
}
