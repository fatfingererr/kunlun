import { fetchRange, type TrendRange } from '@/lib/fund-days'
import { ACCOUNT_DAYS_OP, accountDaysParams } from '@/lib/fund-wire'
import { shanghaiDayNumber } from '@/lib/instruments'
import type { Market, PnlAccountDaysAnswer } from '@/lib/types'
import { useManagerQuery } from './use-manager'
import { useNow } from './use-now'

/**
 * The ended days of the account `fullAccount` in `market` (`pnl.account_days`,
 * {@link accountDaysParams}) for the trend's `range`, up to the day before `today` (the market's
 * trading day of the account's PnL of today; the Shanghai date while that is not known). As a
 * fund's days ({@link useFundDays}), they are read again on entering the page, on another tab or
 * range, and once today's trading day changes; never while `enabled` is false.
 */
export function useAccountDays(
  fullAccount: string | null,
  market: Market,
  range: TrendRange,
  today: number | null,
  enabled = true
) {
  const now = useNow(today === null, 60_000)
  const day = today ?? shanghaiDayNumber(now)
  return useManagerQuery<PnlAccountDaysAnswer>(
    ACCOUNT_DAYS_OP,
    accountDaysParams(fullAccount ?? '', market, fetchRange(day, range)),
    { enabled: enabled && !!fullAccount }
  )
}
