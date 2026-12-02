/**
 * TanStack Query bindings of the manager operations.
 *
 * Query keys are `[op, params]`, so a push about a domain refreshes every view of it
 * (`invalidateOps('transfer.')`). Reads retry by the rules of `lib/query.ts` (set as the query
 * client's defaults). A write gets its `request_id` here before it is sent, so the form can follow
 * that id in the shell's retry queue while the write waits (`entry`), stop it, and show the
 * answer when it is settled.
 */
import { useState } from 'react'
import {
  keepPreviousData,
  useInfiniteQuery,
  useMutation,
  useQuery,
  useQueryClient,
  type UseQueryOptions,
} from '@tanstack/react-query'
import { markLive, unmarkLive, useSession } from '@/stores/session'
import { ipc, newRequestId } from '@/lib/ipc'
import type { Answer, AppError, Page, QueueEntry } from '@/lib/types'

type Params = Record<string, unknown>

function clean(params: Params | undefined): Params {
  const out: Params = {}
  for (const [k, v] of Object.entries(params ?? {})) {
    if (v !== undefined && v !== '' && v !== null) out[k] = v
  }
  return out
}

/**
 * A read; `result` of the answer. `refetchInterval` is a fixed interval or, as a function of the
 * query, one that follows its last answer or error.
 */
export function useManagerQuery<T>(
  op: string,
  params?: Params,
  opts?: {
    enabled?: boolean
    refetchInterval?: UseQueryOptions<T, AppError>['refetchInterval']
  }
) {
  const p = clean(params)
  const signedIn = useSession((s) => !!s.login)
  return useQuery<T, AppError>({
    queryKey: [op, p],
    queryFn: async () => (await ipc.call<T>(op, p)).result,
    enabled: signedIn && (opts?.enabled ?? true),
    refetchInterval: opts?.refetchInterval,
    placeholderData: keepPreviousData,
  })
}

/**
 * The query of a paged list: key `[op, params, 'pages', limit]`; the first page is asked without
 * a cursor, every next one with the `next_cursor` of the page before, while `has_more`.
 */
export function managerListOptions<T>(op: string, params?: Params, limit = 50) {
  const p = clean(params)
  return {
    queryKey: [op, p, 'pages', limit],
    initialPageParam: undefined as string | undefined,
    queryFn: async ({ pageParam }: { pageParam: unknown }) =>
      (
        await ipc.call<Page<T>>(op, {
          ...p,
          limit,
          cursor: pageParam ?? undefined,
        })
      ).result,
    getNextPageParam: (last: Page<T>) =>
      last.has_more && last.next_cursor ? last.next_cursor : undefined,
  }
}

/** A paged list (`cursor` / `next_cursor`), loaded page by page. */
export function useManagerList<T>(op: string, params?: Params, limit = 50) {
  const signedIn = useSession((s) => !!s.login)
  const q = useInfiniteQuery<Page<T>, AppError>({
    ...managerListOptions<T>(op, params, limit),
    enabled: signedIn,
  })
  return {
    rows: q.data?.pages.flatMap((pg) => pg.items) ?? [],
    isLoading: q.isLoading,
    error: q.error,
    hasNextPage: q.hasNextPage,
    isFetchingNextPage: q.isFetchingNextPage,
    fetchNextPage: q.fetchNextPage,
  }
}

/** A write. `entry` is the retry-queue entry of the write under way, while it has one. */
export function useManagerMutation<TResult, TVars extends object = Params>(
  op: string,
  opts?: {
    onSuccess?: (answer: Answer<TResult>, vars: TVars) => void
    onError?: (error: AppError, vars: TVars) => void
  }
) {
  const qc = useQueryClient()
  const [requestId, setRequestId] = useState<string | null>(null)
  const entry = useSession((s): QueueEntry | undefined =>
    requestId
      ? s.queue.entries.find((e) => e.request_id === requestId)
      : undefined
  )
  const m = useMutation<Answer<TResult>, AppError, TVars>({
    mutationFn: async (vars) => {
      const rid = newRequestId()
      setRequestId(rid)
      markLive(rid)
      try {
        return await ipc.call<TResult>(op, clean(vars as Params), rid)
      } finally {
        unmarkLive(rid)
      }
    },
    onSuccess: (answer, vars) => {
      void qc.invalidateQueries()
      opts?.onSuccess?.(answer, vars)
    },
    onError: (error, vars) => opts?.onError?.(error, vars),
    onSettled: () => setRequestId(null),
  })
  return { ...m, requestId, entry }
}
