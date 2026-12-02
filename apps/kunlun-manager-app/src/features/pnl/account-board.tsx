import { useMemo, useState } from 'react'
import type { UseQueryResult } from '@tanstack/react-query'
import { useT } from '@/i18n/provider'
import { ACCOUNT_SUMMARY_KEYS, accountToday } from '@/lib/fund-board'
import {
  accountTrendPoints,
  BANK_METRICS,
  inRange,
  liveDay,
} from '@/lib/fund-days'
import {
  ACCOUNT_DETAIL_OP,
  accountDetailParams,
  daysErrors,
  detailHoldsTab,
  MARKET_CCY,
} from '@/lib/fund-wire'
import type { AppError, PnlAccountDetailAnswer } from '@/lib/types'
import { useAccountDays } from '@/hooks/use-account-days'
import { useBoardPrefs } from '@/hooks/use-board-prefs'
import { useManagerQuery } from '@/hooks/use-manager'
import { BoardLayout, TodayBlock } from '@/features/dashboard/board-layout'
import { SymbolTable } from '@/features/dashboard/symbol-table'
import { TrendGrid } from '@/features/dashboard/trend-grid'

/** How often the account's PnL of today is read again. */
export const ACCOUNT_BOARD_REFRESH_MS = 30_000

/** The parts of the page's read of the account the board takes. */
export type AccountRead = Pick<
  UseQueryResult<PnlAccountDetailAnswer, AppError>,
  'data' | 'error' | 'isLoading' | 'isFetching' | 'isPlaceholderData'
>

/**
 * The PnL board of one account at the top of its PnL page, the fund dashboard's board seen from
 * the account, per market tab (A-shares):
 *
 * 1. today's summary, the trading App's sixteen cells of the account (no bank transfer PnL: that
 *    is the fund's), with the account's day net PnL sampled on this computer under it
 *    (`当日盈亏走势`, collapsed at first);
 * 2. the daily trend (`pnl.account_days`, read again on entering, on another tab or range and once
 *    today's trading day changes; today's point from the summary); a system service that does not
 *    know the operation gets a notice in its place;
 * 3. the account's symbol table, one track per line, `%` over the account's `初始资金`
 *    (`显示已平仓` lists the closed tracks too, from the same answer).
 *
 * Today comes from the page's own `pnl.account_detail` read (`page`, every 30 s) while the page's
 * filter (`filter`) lets the tab's market and currency through; otherwise the board reads the
 * tab's rows itself on the same schedule. The tab and the range are those of the fund dashboard.
 */
export function AccountBoard({
  account,
  page,
  filter,
}: {
  account: string
  page: AccountRead
  filter: { market: string; ccy: string }
}) {
  const { t } = useT()
  const { market, setMarket, range, setRange } = useBoardPrefs()
  const [showClosed, setShowClosed] = useState(false)

  const ccy = MARKET_CCY[market] ?? 'CNY'
  const shared = detailHoldsTab(filter, market)
  const own = useManagerQuery<PnlAccountDetailAnswer>(
    ACCOUNT_DETAIL_OP,
    accountDetailParams(account, market),
    { enabled: !shared, refetchInterval: ACCOUNT_BOARD_REFRESH_MS }
  )
  const q: AccountRead = shared ? page : own
  const answer = q.data
  const today = useMemo(
    () => (answer ? accountToday(answer, market, ccy, showClosed) : null),
    [answer, market, ccy, showClosed]
  )

  const days = useAccountDays(account, market, range, today?.tradingDay ?? null)
  const trend = daysErrors(days.error)
  const points = useMemo(
    () => inRange(accountTrendPoints(days.data, liveDay(today)), range),
    [days.data, today, range]
  )

  return (
    <BoardLayout
      market={market}
      onMarket={setMarket}
      summary={
        <TodayBlock
          today={today}
          asOfUs={answer?.as_of_us}
          ccy={ccy}
          keys={ACCOUNT_SUMMARY_KEYS}
          error={q.error}
          loading={q.isLoading || q.isPlaceholderData}
          seriesKey={account}
          emptyText={t('board.accountNoPnl')}
        />
      }
      trend={
        <TrendGrid
          points={points}
          range={range}
          onRange={setRange}
          ccy={ccy}
          loading={days.isFetching}
          error={trend.trend}
          notServed={trend.trendNotServed}
          omit={BANK_METRICS}
        />
      }
      table={
        <SymbolTable
          table={today?.table ?? null}
          showClosed={showClosed}
          onShowClosed={setShowClosed}
          loading={q.isLoading || q.isFetching}
          error={q.error && !answer ? q.error : null}
          perAccount
        />
      }
    />
  )
}
