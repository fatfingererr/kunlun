import type { FundView, Page } from '@/lib/types'
import { useManagerQuery } from './use-manager'

/** The funds the session sees (all for an admin, the assigned ones for a manager). */
export function useFunds() {
  const q = useManagerQuery<Page<FundView>>('fund.list', { limit: 200 })
  return {
    funds: q.data?.items ?? [],
    isLoading: q.isLoading,
    error: q.error,
  }
}
