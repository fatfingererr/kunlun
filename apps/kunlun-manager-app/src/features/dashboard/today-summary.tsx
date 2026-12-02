import { useT } from '@/i18n/provider'
import {
  summaryCells,
  summaryHeading,
  SUMMARY_KEYS,
  type BoardFigures,
  type SummaryKey,
} from '@/lib/fund-board'
import { useNow } from '@/hooks/use-now'
import { Figure } from '@/components/money'
import { HeaderTip } from '@/features/pnl/pnl-table'
import { HoverLines } from './hover-lines'
import { FIGURE_TEXT } from './labels'

/** How often the heading's `上次更新` is worked out again between two reads of the figures. */
const AGO_TICK_MS = 10_000

/**
 * The size of a summary figure: in step with the width of its cell (`12cqi`), so even a figure
 * of fifteen characters (`-40,736,721.23*`, about 0.55 em each in the monospace font of
 * amounts) fits its cell at six cells to a row in a content area about 1,000 px wide (about
 * 16 px there), growing to 1.75rem, twice the table text, on a wide window.
 */
export const SUMMARY_FIGURE_SIZE = 'clamp(0.75rem, 12cqi, 1.75rem)'

/**
 * Today's summary of a fund or an account, the trading App's positions tab summary
 * (`@/lib/fund-board`): the cells of `keys` (a fund's sixteen and its bank transfer PnL of the
 * day and in total, an account's sixteen), each label (its formula on hover) centred above its
 * right-aligned figure (its numbers on hover), PnL red above zero and green below; six cells to
 * a row on a wide window, three or two on narrower ones. The heading names the latest trading
 * day and how long ago the figures were taken, counting on between two reads; hovering it gives
 * their time and says they are at the server's marks.
 */
export function TodaySummary({
  figures,
  tradingDay,
  asOfUs,
  ccy,
  keys = SUMMARY_KEYS,
}: {
  figures: BoardFigures
  tradingDay: number | null
  asOfUs: number | undefined
  ccy: string
  keys?: readonly SummaryKey[]
}) {
  const { t, lang } = useT()
  const now = useNow(!!asOfUs, AGO_TICK_MS)
  const heading = summaryHeading(tradingDay, asOfUs, lang, now)
  const cells = summaryCells(figures, lang, ccy, keys)
  return (
    <div className='space-y-2'>
      <h4 className='text-sm font-medium'>
        <HoverLines lines={heading.hover}>{heading.text}</HoverLines>
      </h4>
      <div className='@container'>
        <div className='grid grid-cols-2 gap-px overflow-hidden rounded-md border bg-border @md:grid-cols-3 @4xl:grid-cols-6'>
          {cells.map((c) => {
            const text = FIGURE_TEXT[c.key]
            return (
              <div key={c.key} className='@container min-w-0 bg-card px-3 py-2'>
                <div className='text-center text-xs text-muted-foreground'>
                  <HeaderTip tip={t(text.tip)}>{t(text.label)}</HeaderTip>
                </div>
                <div
                  className='mt-1 text-end leading-tight whitespace-nowrap'
                  style={{ fontSize: SUMMARY_FIGURE_SIZE }}
                >
                  <HoverLines lines={c.hover}>
                    <Figure text={c.text} sign={c.sign} />
                  </HoverLines>
                </div>
              </div>
            )
          })}
        </div>
      </div>
    </div>
  )
}
