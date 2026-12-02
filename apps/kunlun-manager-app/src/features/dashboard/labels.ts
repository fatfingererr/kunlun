import type { MessageKey } from '@/i18n/translate'
import type { SummaryKey } from '@/lib/fund-board'

/**
 * The label and the formula (shown on hovering the label) of each figure of the summary of a
 * fund or an account and of its trend: the trading App's positions tab words for its sixteen
 * (`当日…` where the trading App says `今日…`), the PnL page's for the fund's bank transfer PnL.
 */
export const FIGURE_TEXT: Record<
  SummaryKey,
  { label: MessageKey; tip: MessageKey }
> = {
  cash: { label: 'board.cash', tip: 'board.cashTip' },
  marketValue: { label: 'board.marketValue', tip: 'board.marketValueTip' },
  exposure: { label: 'board.exposure', tip: 'board.exposureTip' },
  equity: { label: 'board.equity', tip: 'board.equityTip' },
  unrealizedPrior: {
    label: 'board.unrealizedPrior',
    tip: 'board.unrealizedPriorTip',
  },
  realizedPrior: {
    label: 'board.realizedPrior',
    tip: 'board.realizedPriorTip',
  },
  baseline: { label: 'board.baseline', tip: 'board.baselineTip' },
  unrealizedDay: {
    label: 'board.unrealizedDay',
    tip: 'board.unrealizedDayTip',
  },
  realizedDay: { label: 'board.realizedDay', tip: 'board.realizedDayTip' },
  charges: { label: 'board.charges', tip: 'board.chargesTip' },
  trading: { label: 'board.trading', tip: 'board.tradingTip' },
  dayPnl: { label: 'board.dayPnl', tip: 'board.dayPnlTip' },
  toDate: { label: 'board.toDate', tip: 'board.toDateTip' },
  pct: { label: 'board.pct', tip: 'board.pctTip' },
  mdd: { label: 'pnl.mdd', tip: 'board.mddTip' },
  recovery: { label: 'pnl.recovery', tip: 'board.recoveryTip' },
  transferDay: { label: 'pnl.transferPnlDay', tip: 'pnl.transferPnlTip' },
  transferCum: { label: 'pnl.transferPnlCum', tip: 'pnl.transferPnlTip' },
}
