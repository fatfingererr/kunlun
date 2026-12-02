import { z } from 'zod'
import { createFileRoute } from '@tanstack/react-router'
import { Ledger } from '@/features/ledger'

export const Route = createFileRoute('/_authenticated/ledger/')({
  validateSearch: z.object({
    fund: z.string().optional(),
    txn: z.string().optional(),
  }),
  component: RouteComponent,
})

// eslint-disable-next-line react-refresh/only-export-components
function RouteComponent() {
  const { fund, txn } = Route.useSearch()
  return <Ledger key={`${fund}|${txn}`} initialFund={fund} initialTxn={txn} />
}
