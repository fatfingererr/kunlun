import { useMemo } from 'react'
import { useSession } from '@/stores/session'
import {
  addSample,
  loadSeries,
  saveSeries,
  storageKey,
  type FundSeries,
} from '@/lib/pnl-series'
import type { PnlRow } from '@/lib/types'

/** Series per storage key, read from local storage once per run. */
const cache = new Map<string, FundSeries>()

/**
 * Records one PnL answer into a fund's series and returns the series. Recording the same answer
 * again changes nothing (a point needs a newer answer time), so calling this while rendering is
 * safe.
 */
function record(
  key: string,
  rows: PnlRow[] | undefined,
  asOfUs: number | undefined
): FundSeries {
  const prev = cache.get(key) ?? loadSeries(key)
  if (!rows || !asOfUs) {
    cache.set(key, prev)
    return prev
  }
  const next = addSample(prev, rows, asOfUs)
  cache.set(key, next)
  if (next !== prev) saveSeries(key, next)
  return next
}

/**
 * The intraday series of a fund or an account (`node`: the fund code, the full account),
 * extended with every newer PnL answer of the session.
 */
export function usePnlSeries(
  node: string,
  rows: PnlRow[] | undefined,
  asOfUs: number | undefined
): FundSeries {
  const queueKey = useSession((s) => s.login?.queue_key ?? '')
  const key = storageKey(queueKey, node)
  return useMemo(() => record(key, rows, asOfUs), [key, rows, asOfUs])
}
