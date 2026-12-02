/**
 * The instrument master of the session, cached by React Query: the stored days
 * (`instrument.days`, under the key `useManagerQuery` gives it) and days read whole
 * (`instrument.list` page by page).
 *
 * The days stay fresh until the next 08:10 (Asia/Shanghai). `useInstrumentSchedule` (mounted once
 * in the signed-in layout) reads them at sign-in, at 08:10 every day and every 2 minutes from
 * 08:10 to 15:00 while today's master is not ready; every other user of the days only reads the
 * cache. The newest ready day is read whole when the days name another day or revision. The rows
 * of one revision never change, so a reading of a revision already held whole is answered from
 * the cache: a refresh of every query (after a write, a resumed session) costs nothing here.
 */
import { useCallback, useEffect, useRef } from 'react'
import { useQuery, type QueryFunctionContext } from '@tanstack/react-query'
import { useSession } from '@/stores/session'
import {
  headFreshMs,
  INSTRUMENT_MARKET,
  instrumentIndex,
  instrumentLabel,
  isComplete,
  lastReadAt,
  newestReadyDay,
  readInstrumentDay,
  retryIntervalMs,
  shanghaiDayNumber,
  taskInstrumentLabel,
  todayStatus,
  type InstrumentSet,
} from '@/lib/instruments'
import { ipc } from '@/lib/ipc'
import { READ_RETRY_LIMIT, shouldRetryRead } from '@/lib/query'
import type {
  AppError,
  InstrumentDaysView,
  InstrumentListView,
  InstrumentView,
} from '@/lib/types'
import { useNow } from './use-now'

/** The operation listing the stored days. */
export const INSTRUMENT_DAYS_OP = 'instrument.days'
/** The operation reading one page of a day. */
export const INSTRUMENT_LIST_OP = 'instrument.list'

/** The query key of the stored days (the key of `useManagerQuery('instrument.days')`). */
export const instrumentDaysKey = [INSTRUMENT_DAYS_OP, {}] as const

type SetKey = readonly [
  typeof INSTRUMENT_LIST_OP,
  { trading_day: number; rev: number; pages: 'all' },
]

/** The query key of one revision of a day read whole. */
export function instrumentSetKey(day: number, rev: number): SetKey {
  return [INSTRUMENT_LIST_OP, { trading_day: day, rev, pages: 'all' }]
}

/**
 * An error for a reading that did not gather its revision whole (the master changed twice while
 * it was read, or the rows did not add up); retried like a retriable read.
 */
export function incompleteReadError(set: InstrumentSet): AppError {
  return {
    kind: 'decode',
    message: `instrument master ${set.trading_day} r${set.rev}: the reading ended ${set.end} after ${set.pages} pages`,
    retriable: true,
  }
}

/** Whether an error is that of an incomplete reading. */
export function isIncompleteRead(e: unknown): boolean {
  const a = e as AppError | null
  return !!a && a.kind === 'decode' && a.retriable === true
}

async function fetchDays(): Promise<InstrumentDaysView> {
  return (await ipc.call<InstrumentDaysView>(INSTRUMENT_DAYS_OP, {})).result
}

async function fetchSet({
  client,
  queryKey,
}: QueryFunctionContext<SetKey>): Promise<InstrumentSet> {
  const { trading_day: day, rev } = queryKey[1]
  const held = client.getQueryData<InstrumentSet>(queryKey)
  if (isComplete(held) && held?.trading_day === day && held.rev === rev) {
    return held
  }
  const set = await readInstrumentDay(
    async (p) =>
      (await ipc.call<InstrumentListView>(INSTRUMENT_LIST_OP, p)).result,
    day
  )
  if (set.trading_day !== day || set.rev !== rev || !isComplete(set)) {
    // The days are behind the rows (a publication meanwhile, a day no longer stored): read them
    // again; a whole reading of another revision is kept under that revision's key.
    if (isComplete(set) && set.trading_day === day) {
      client.setQueryData(instrumentSetKey(set.trading_day, set.rev), set)
    }
    void client.invalidateQueries({ queryKey: instrumentDaysKey })
  }
  if (!isComplete(set) && set.end !== 'not_found') {
    throw incompleteReadError(set)
  }
  return set
}

/**
 * The stored days. With `schedule` the reading repeats every 2 minutes from 08:10 to 15:00
 * (Asia/Shanghai) while today's master is not ready; only the scheduler passes it.
 */
export function useInstrumentDays(opts?: { schedule?: boolean }) {
  const signedIn = useSession((s) => !!s.login)
  const schedule = opts?.schedule ?? false
  return useQuery<InstrumentDaysView, AppError>({
    queryKey: instrumentDaysKey,
    queryFn: fetchDays,
    enabled: signedIn,
    staleTime: (q) => headFreshMs(q.state.dataUpdatedAt),
    refetchInterval: schedule
      ? (q) => {
          const d = q.state.data
          if (!d) return false
          const now = Date.now()
          const today = todayStatus(
            d.latest_day,
            d.latest_status,
            shanghaiDayNumber(now)
          )
          return retryIntervalMs(today, now)
        }
      : false,
  })
}

/** One revision of a day read whole; disabled without a day. */
export function useInstrumentSet(
  day: number | undefined,
  rev: number | undefined
) {
  const signedIn = useSession((s) => !!s.login)
  return useQuery<InstrumentSet, AppError, InstrumentSet, SetKey>({
    queryKey: instrumentSetKey(day ?? 0, rev ?? 0),
    queryFn: fetchSet,
    enabled: signedIn && !!day,
    staleTime: Infinity,
    structuralSharing: false,
    retry: (n, e) =>
      shouldRetryRead(n, e) || (n < READ_RETRY_LIMIT && isIncompleteRead(e)),
  })
}

/** The newest ready day read whole: the master the window labels and checks codes with. */
export function useInstrumentMaster() {
  const days = useInstrumentDays()
  const ready = newestReadyDay(days.data?.days)
  const set = useInstrumentSet(ready?.trading_day, ready?.rev)
  return { days, ready, set }
}

/**
 * The master for labels and code hints: `find` looks a code up, `label` gives `名称 (代码)`
 * (an own name, such as a task's, first; the master's name for A-shares; the code alone
 * otherwise). Both work, with codes only, while the master is not loaded.
 */
export function useInstruments() {
  const { days, ready, set } = useInstrumentMaster()
  const data = isComplete(set.data) ? set.data : undefined
  const index = data ? instrumentIndex(data.items) : null
  const find = useCallback(
    (symbol: string): InstrumentView | undefined => index?.get(symbol),
    [index]
  )
  const label = useCallback(
    (
      symbol: string,
      market: string = INSTRUMENT_MARKET,
      ownName?: string | null
    ) =>
      market === INSTRUMENT_MARKET
        ? taskInstrumentLabel(symbol, ownName, index?.get(symbol)?.name)
        : instrumentLabel(symbol, ownName),
    [index]
  )
  return { days, ready, set, master: data, find, label }
}

/**
 * Keeps the master current while signed in: the days are read at once and at 08:10
 * (Asia/Shanghai) every day the window stays open (checked twice a minute against the wall
 * clock, so a sleeping computer catches up when it wakes), and every 2 minutes from 08:10 to
 * 15:00 while today's master is not ready; the newest ready day is read whole whenever it changes.
 */
export function useInstrumentSchedule(): void {
  const days = useInstrumentDays({ schedule: true })
  const ready = newestReadyDay(days.data?.days)
  useInstrumentSet(ready?.trading_day, ready?.rev)
  const now = useNow(true, 30_000)
  const due = lastReadAt(now)
  const seen = useRef(due)
  const { refetch } = days
  useEffect(() => {
    if (seen.current === due) return
    seen.current = due
    void refetch()
  }, [due, refetch])
}
