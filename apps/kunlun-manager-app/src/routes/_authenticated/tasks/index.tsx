import { z } from 'zod'
import { createFileRoute } from '@tanstack/react-router'
import { Tasks } from '@/features/tasks'

export const Route = createFileRoute('/_authenticated/tasks/')({
  validateSearch: z.object({
    fund: z.string().optional(),
    state: z.string().optional(),
    status: z.string().optional(),
    search: z.string().optional(),
    account: z.string().optional(),
  }),
  component: RouteComponent,
})

// eslint-disable-next-line react-refresh/only-export-components
function RouteComponent() {
  const search = Route.useSearch()
  return (
    <Tasks
      key={`${search.fund}|${search.state}|${search.status}|${search.search}|${search.account}`}
      initial={search}
    />
  )
}
