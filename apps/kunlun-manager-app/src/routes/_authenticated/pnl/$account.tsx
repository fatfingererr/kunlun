import { createFileRoute } from '@tanstack/react-router'
import { PnlAccountDetail } from '@/features/pnl'

export const Route = createFileRoute('/_authenticated/pnl/$account')({
  component: RouteComponent,
})

// eslint-disable-next-line react-refresh/only-export-components
function RouteComponent() {
  const { account } = Route.useParams()
  return <PnlAccountDetail key={account} account={account} />
}
