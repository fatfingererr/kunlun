import { boardParams, FUND_BOARD_OP, isOpNotServed } from '@/lib/fund-wire'
import type { Market, PnlFundBoardAnswer } from '@/lib/types'
import { useManagerQuery } from './use-manager'

/** How often today's PnL of a fund is read again. */
export const FUND_BOARD_REFRESH_MS = 30_000

/**
 * Today's PnL of `fund` in `market` (`pnl.fund_board`, {@link boardParams}), read again every
 * 30 s; with `allSymbols` every symbol row of the fund, otherwise the active ones. A kunlun-system
 * that does not know the operation is not asked again.
 */
export function useFundBoard(
  fund: string | null,
  market: Market,
  allSymbols: boolean
) {
  return useManagerQuery<PnlFundBoardAnswer>(
    FUND_BOARD_OP,
    boardParams(fund ?? '', market, allSymbols),
    {
      enabled: !!fund,
      refetchInterval: (q) =>
        isOpNotServed(q.state.error) ? false : FUND_BOARD_REFRESH_MS,
    }
  )
}
