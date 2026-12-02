/**
 * The liquidation cost (LC) cell of a symbol row of the PnL page, as kunlun-position reports it.
 *
 * A round runs from the trade that opens a position from flat to the trade that brings it back
 * to zero. The LC of the running round is what its closing fills brought in, net of their fees
 * and taxes, per closed share; the established cost (`avg_cost`) is the cost of the shares still
 * held.
 *
 * | Row | Cell | Hover |
 * |---|---|---|
 * | position held, closes in its round | `lc` | closed quantity, start day, LC of a round that ended on the trading day |
 * | position held, no close yet | 0 | LC of a round that ended on the trading day, when there is one |
 * | flat, a round ended on the trading day | `ended_lc`, muted | that round's closed quantity |
 * | flat, no round ended | 0 | none |
 *
 * The start day is `YYYYMMDD`, or 0 for a position held before tracking started. A cell without
 * a figure, of the LC or of the established cost, shows 0 (`costOrZero`).
 */
import type { PnlRow } from './types'

/** What the LC cell of one row shows. */
export type LiqCostCell = {
  /** The figure in the cell (decimal string); absent for an empty cell. */
  value?: string
  /** The figure is the LC of a round that ended on the trading day (a flat row). */
  ended: boolean
  /** Closed quantity of the shown figure. */
  closedQty?: number
  /** Start day of the running round (`YYYYMMDD`, 0 when held before tracking started). */
  sinceDay?: number
  /** LC of the round that ended on the trading day, in the hover of a running round. */
  endedLc?: string
}

type RoundFields = Pick<
  PnlRow,
  'qty' | 'lc' | 'lc_qty' | 'round_since_day' | 'ended_lc' | 'ended_qty'
>

const present = (v: string | null | undefined): v is string =>
  v !== null && v !== undefined && v !== ''

/** A cost figure as shown: the figure, or `'0'` without one. */
export function costOrZero(v: string | null | undefined): string {
  return present(v) ? v : '0'
}

/** The LC cell of a symbol row. */
export function liqCostCell(row: RoundFields): LiqCostCell {
  const held = Number(row.qty ?? 0) !== 0
  if (!held) {
    if (!present(row.ended_lc)) return { ended: false }
    return {
      value: row.ended_lc,
      ended: true,
      closedQty: row.ended_qty ?? undefined,
    }
  }
  const endedLc = present(row.ended_lc) ? row.ended_lc : undefined
  if (!present(row.lc)) return { ended: false, endedLc }
  return {
    value: row.lc,
    ended: false,
    closedQty: row.lc_qty ?? undefined,
    sinceDay: row.round_since_day ?? undefined,
    endedLc,
  }
}

/** The cell has a hover. */
export function hasLiqCostHover(cell: LiqCostCell): boolean {
  return cell.value !== undefined || cell.endedLc !== undefined
}
