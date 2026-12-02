import { useState } from 'react'
import { rangeOf, type TrendRange } from '@/lib/fund-days'
import {
  DASHBOARD_MARKET_PREF,
  DASHBOARD_RANGE_PREF,
  getPref,
  setPref,
} from '@/lib/prefs'
import type { Market } from '@/lib/types'

/** The market tabs of the PnL boards; A-shares, the first, by default. */
export const BOARD_MARKETS: Market[] = ['cna']

/** A market tab from a stored choice; the first tab for anything else. */
function marketOf(v: string | undefined): Market {
  return BOARD_MARKETS.find((m) => m === v) ?? BOARD_MARKETS[0]
}

/**
 * The market tab and the trend range of a PnL board (the fund dashboard's, the account PnL
 * page's), kept on this computer for the next visit and shared by both boards.
 */
export function useBoardPrefs() {
  const [market, setMarketState] = useState<Market>(() =>
    marketOf(getPref(DASHBOARD_MARKET_PREF))
  )
  const [range, setRangeState] = useState<TrendRange>(() =>
    rangeOf(getPref(DASHBOARD_RANGE_PREF))
  )
  const setMarket = (v: string) => {
    const m = marketOf(v)
    setMarketState(m)
    setPref(DASHBOARD_MARKET_PREF, m)
  }
  const setRange = (r: TrendRange) => {
    setRangeState(r)
    setPref(DASHBOARD_RANGE_PREF, r)
  }
  return { market, setMarket, range, setRange }
}
