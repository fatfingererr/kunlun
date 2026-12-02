import { useQueryClient } from '@tanstack/react-query'
import type { RiskView } from '@/lib/types'
import { useManagerMutation } from '@/hooks/use-manager'
import type { VersionLock } from './use-version-lock'

/**
 * A write of an account's risk settings (`risk.set_limit`, `risk.set_levels`, `risk.reset`): its
 * answer, the account's new settings, replaces the page's view at once and moves the page's
 * other edits to the new version.
 */
export function useRiskWrite<V extends { version: number }>(
  op: string,
  account: string,
  lock: VersionLock,
  onSuccess?: (view: RiskView, vars: V) => void
) {
  const qc = useQueryClient()
  return useManagerMutation<RiskView, V>(op, {
    onSuccess: (answer, vars) => {
      qc.setQueryData(['risk.get', { full_account: account }], answer.result)
      lock.written(vars.version, answer.result.version)
      onSuccess?.(answer.result, vars)
    },
  })
}
