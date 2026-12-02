import { createFileRoute } from '@tanstack/react-router'
import { AccountRisk } from '@/features/risk/account-risk'

export const Route = createFileRoute('/_authenticated/risk/$account')({
  component: RouteComponent,
})

// eslint-disable-next-line react-refresh/only-export-components
function RouteComponent() {
  const { account } = Route.useParams()
  return <AccountRisk key={account} account={account} />
}
