import { useMemo, useState } from 'react'
import { useT } from '@/i18n/provider'
import { fundToday } from '@/lib/fund-board'
import { inRange, liveDay, trendPoints } from '@/lib/fund-days'
import { boardErrors, isOpNotServed, MARKET_CCY } from '@/lib/fund-wire'
import { useBoardPrefs } from '@/hooks/use-board-prefs'
import { useFundBoard } from '@/hooks/use-fund-board'
import { useFundDays } from '@/hooks/use-fund-days'
import { Alert, AlertDescription } from '@/components/ui/alert'
import { BoardLayout, TodayBlock } from './board-layout'
import { SymbolTable } from './symbol-table'
import { TrendGrid } from './trend-grid'

/**
 * The PnL of one fund on the dashboard, per market tab (A-shares):
 *
 * 1. today's summary (`pnl.fund_board`, read every 30 s), with the day net PnL sampled on this
 *    computer under it (`当日盈亏走势`, collapsed at first);
 * 2. the daily trend of the summary figures (`pnl.fund_days`, read again on entering, on another
 *    tab, fund or range and once today's trading day changes; today's point from the summary);
 * 3. the fund's symbol table, the accounts added up per instrument (`显示已平仓` reads every
 *    symbol row).
 *
 * The tab and the range are kept for the next visit. A system service that does not know
 * `pnl.fund_board` gets `fallback` under a notice; one that does not know `pnl.fund_days` gets
 * the summary and the table with a notice in place of the trend. A failed read of today leaves
 * the trend, and a failed read of the days today's blocks, as they are.
 */
export function FundBoard({
  fund,
  header,
  fallback,
}: {
  fund: string
  /** Shown above the tabs (the fund picker of a manager of several funds). */
  header?: React.ReactNode
  /** What to show when the system service does not provide `pnl.fund_board`. */
  fallback: React.ReactNode
}) {
  const { t } = useT()
  const { market, setMarket, range, setRange } = useBoardPrefs()
  const [showClosed, setShowClosed] = useState(false)

  const ccy = MARKET_CCY[market] ?? 'CNY'
  const board = useFundBoard(fund, market, showClosed)
  const notServed = isOpNotServed(board.error)
  const answer = board.data
  const today = useMemo(
    () => (answer ? fundToday(answer, market, ccy, showClosed) : null),
    [answer, market, ccy, showClosed]
  )

  const days = useFundDays(
    fund,
    market,
    range,
    today?.tradingDay ?? null,
    !notServed
  )
  const errors = boardErrors(board.error, days.error)
  const points = useMemo(
    () => inRange(trendPoints(days.data, liveDay(today)), range),
    [days.data, today, range]
  )

  if (errors.fallback) {
    return (
      <div className='space-y-4'>
        <Alert>
          <AlertDescription>{t('board.notServed')}</AlertDescription>
        </Alert>
        {fallback}
      </div>
    )
  }

  const tableError = errors.today && !board.data ? errors.today : null
  return (
    <BoardLayout
      header={header}
      market={market}
      onMarket={setMarket}
      summary={
        <TodayBlock
          today={today}
          asOfUs={answer?.as_of_us}
          ccy={ccy}
          error={errors.today}
          loading={board.isLoading}
          seriesKey={fund}
          emptyText={t('dashboard.noPnl')}
        />
      }
      trend={
        <TrendGrid
          points={points}
          range={range}
          onRange={setRange}
          ccy={ccy}
          loading={days.isFetching}
          error={errors.trend}
          notServed={errors.trendNotServed}
        />
      }
      table={
        <SymbolTable
          table={today?.table ?? null}
          showClosed={showClosed}
          onShowClosed={setShowClosed}
          loading={board.isLoading || board.isFetching}
          error={tableError}
        />
      }
    />
  )
}
