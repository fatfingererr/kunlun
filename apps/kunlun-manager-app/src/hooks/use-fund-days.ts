import { fetchRange, type TrendRange } from '@/lib/fund-days'
import { daysParams, FUND_DAYS_OP } from '@/lib/fund-wire'
import { shanghaiDayNumber } from '@/lib/instruments'
import type { Market, PnlFundDaysAnswer } from '@/lib/types'
import { useManagerQuery } from './use-manager'
import { useNow } from './use-now'

/**
 * The ended days of `fund` in `market` (`pnl.fund_days`, {@link daysParams}) for the trend's
 * `range`, up to the day before `today` (the market's trading day of today's PnL; the Shanghai
 * date while that is not known). The query's key holds the fund, the market and the days asked
 * for, so the days are read again on entering the dashboard, on another tab, fund or range, and
 * once today's trading day changes; never while `enabled` is false.
 */
export function useFundDays(
  fund: string | null,
  market: Market,
  range: TrendRange,
  today: number | null,
  enabled = true
) {
  const now = useNow(today === null, 60_000)
  const day = today ?? shanghaiDayNumber(now)
  return useManagerQuery<PnlFundDaysAnswer>(
    FUND_DAYS_OP,
    daysParams(fund ?? '', market, fetchRange(day, range)),
    { enabled: enabled && !!fund }
  )
}
