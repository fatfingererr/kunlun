import { z } from 'zod'
import { createFileRoute } from '@tanstack/react-router'
import { Bank } from '@/features/bank'

export const Route = createFileRoute('/_authenticated/bank/')({
  validateSearch: z.object({ fund: z.string().optional() }),
  component: RouteComponent,
})

// eslint-disable-next-line react-refresh/only-export-components
function RouteComponent() {
  const { fund } = Route.useSearch()
  return <Bank initialFund={fund} />
}
