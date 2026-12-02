import { useQueries } from '@tanstack/react-query'
import { useSession } from '@/stores/session'
import { ipc, toAppError } from '@/lib/ipc'
import type { AppError } from '@/lib/types'

/**
 * Several reads of one operation at once, one per parameter set, under the query keys of
 * `useManagerQuery` (`[op, params]`), so pushes refresh them the same way. Results come back in
 * the order of `paramsList`; a read that failed or is still loading is `undefined`.
 */
export function useManagerQueries<T>(
  op: string,
  paramsList: Record<string, unknown>[],
  enabled = true
): { data: (T | undefined)[]; isLoading: boolean; errors: AppError[] } {
  const signedIn = useSession((s) => !!s.login)
  const results = useQueries({
    queries: paramsList.map((p) => ({
      queryKey: [op, p],
      queryFn: async () => (await ipc.call<T>(op, p)).result,
      enabled: signedIn && enabled,
    })),
  })
  return {
    data: results.map((r) => r.data as T | undefined),
    isLoading: results.some((r) => r.isLoading),
    errors: results.flatMap((r) => (r.error ? [toAppError(r.error)] : [])),
  }
}
