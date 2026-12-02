import { describe, expect, it } from 'vitest'
import { costOrZero, hasLiqCostHover, liqCostCell } from './liq-cost'

describe('liquidation cost cell', () => {
  it('shows the LC of the running round with its closed quantity and start day', () => {
    const cell = liqCostCell({
      qty: 300,
      lc: '109.890000',
      lc_qty: 200,
      round_since_day: 20261110,
    })
    expect(cell).toEqual({
      value: '109.890000',
      ended: false,
      closedQty: 200,
      sinceDay: 20261110,
      endedLc: undefined,
    })
    expect(hasLiqCostHover(cell)).toBe(true)
  })

  it('keeps start day 0 for a position held before tracking started', () => {
    const cell = liqCostCell({
      qty: -100,
      lc: '-0.120000',
      lc_qty: 100,
      round_since_day: 0,
    })
    expect(cell.value).toBe('-0.120000')
    expect(cell.sinceDay).toBe(0)
  })

  it('is empty while the running round has no close', () => {
    const cell = liqCostCell({
      qty: 100,
      lc: null,
      lc_qty: 0,
      round_since_day: 20261113,
    })
    expect(cell).toEqual({ ended: false, endedLc: undefined })
    expect(hasLiqCostHover(cell)).toBe(false)
  })

  it('names the round that ended on the trading day in the hover of a running round', () => {
    const open = liqCostCell({
      qty: 100,
      round_since_day: 20261113,
      ended_lc: '10.500000',
      ended_qty: 200,
    })
    expect(open).toEqual({ ended: false, endedLc: '10.500000' })
    expect(hasLiqCostHover(open)).toBe(true)

    const closed = liqCostCell({
      qty: 100,
      lc: '11.000000',
      lc_qty: 50,
      round_since_day: 20261113,
      ended_lc: '10.500000',
      ended_qty: 200,
    })
    expect(closed.value).toBe('11.000000')
    expect(closed.endedLc).toBe('10.500000')
  })

  it('shows the round that ended on the trading day on a flat row, marked as ended', () => {
    const cell = liqCostCell({
      qty: 0,
      round_since_day: null,
      ended_lc: '10.500000',
      ended_qty: 200,
    })
    expect(cell).toEqual({ value: '10.500000', ended: true, closedQty: 200 })
    expect(hasLiqCostHover(cell)).toBe(true)
  })

  it('is empty on a flat row without an ended round and on rows without round fields', () => {
    expect(liqCostCell({ qty: 0, ended_lc: null, ended_qty: 0 })).toEqual({
      ended: false,
    })
    expect(liqCostCell({ qty: 0 })).toEqual({ ended: false })
    expect(liqCostCell({ qty: 100 })).toEqual({
      ended: false,
      endedLc: undefined,
    })
  })

  it('shows 0 for a cost without a figure', () => {
    expect(costOrZero('1708.290000')).toBe('1708.290000')
    expect(costOrZero(undefined)).toBe('0')
    expect(costOrZero(null)).toBe('0')
    expect(costOrZero('')).toBe('0')
    expect(costOrZero(liqCostCell({ qty: 100, lc: null }).value)).toBe('0')
  })
})
