import { z } from 'zod'
import { createFileRoute } from '@tanstack/react-router'
import { Risk } from '@/features/risk'

export const Route = createFileRoute('/_authenticated/risk/')({
  validateSearch: z.object({
    fund: z.string().optional(),
    search: z.string().optional(),
  }),
  component: RouteComponent,
})

// eslint-disable-next-line react-refresh/only-export-components
function RouteComponent() {
  const { fund, search } = Route.useSearch()
  return (
    <Risk key={`${fund}|${search}`} initialFund={fund} initialSearch={search} />
  )
}
