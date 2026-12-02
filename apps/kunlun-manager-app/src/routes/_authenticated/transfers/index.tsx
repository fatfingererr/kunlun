import { z } from 'zod'
import { createFileRoute } from '@tanstack/react-router'
import { Transfers } from '@/features/transfers'

export const Route = createFileRoute('/_authenticated/transfers/')({
  validateSearch: z.object({
    fund: z.string().optional(),
    account: z.string().optional(),
  }),
  component: RouteComponent,
})

// eslint-disable-next-line react-refresh/only-export-components
function RouteComponent() {
  const { fund, account } = Route.useSearch()
  return (
    <Transfers
      key={`${fund}|${account}`}
      initialFund={fund}
      initialAccount={account}
    />
  )
}
