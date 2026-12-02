import { createFileRoute } from '@tanstack/react-router'
import { FundDetail } from '@/features/funds/fund-detail'

export const Route = createFileRoute('/_authenticated/funds/$code')({
  component: RouteComponent,
})

// eslint-disable-next-line react-refresh/only-export-components
function RouteComponent() {
  const { code } = Route.useParams()
  return <FundDetail key={code} code={code} />
}
