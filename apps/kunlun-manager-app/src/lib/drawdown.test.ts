import { describe, expect, it } from 'vitest'
import {
  bpPctText,
  centiText,
  drawdownCells,
  drawdownShown,
  type DrawdownFields,
  mddBp,
  NO_FIGURE,
  recoveryCenti,
  rowDrawdown,
  shownRecoveryCenti,
} from './drawdown'
import { AMOUNT_SCALE, parseScaled } from './risk'

/** A decimal amount as the scaled integer the helpers take. */
const a = (s: string): bigint => {
  const v = parseScaled(s, AMOUNT_SCALE)
  if (v === null) throw new Error(`not an amount: ${s}`)
  return v
}

/** The shown texts of a window P&L and a max drawdown over a capital. */
function texts(pnl: string, mdd: string, capital: string | null) {
  const s = drawdownShown(a(pnl), a(mdd), capital === null ? null : a(capital))
  return [
    s.mddBp === null ? NO_FIGURE : bpPctText(s.mddBp),
    centiText(s.recoveryCenti),
  ]
}

const FIGURES = {
  cum_realized: '0',
  unrealized: '0',
}

describe('max drawdown percentage', () => {
  it('rounds basis points half away from zero (rounding table)', () => {
    const rows: [string, string, bigint | null, string][] = [
      ['6000', '1000000', 60n, '0.60%'],
      ['6500', '1000000', 65n, '0.65%'],
      ['303.03', '1000000', 3n, '0.03%'],
      ['3.03', '1000000', 0n, '0.00%'],
      ['50', '1000000', 1n, '0.01%'],
      ['5500', '2000000', 28n, '0.28%'],
      ['700.98', '1000000', 7n, '0.07%'],
      ['6000', '0', null, NO_FIGURE],
      ['6000', '-1', null, NO_FIGURE],
    ]
    for (const [mdd, capital, bp, text] of rows) {
      const got = mddBp(a(mdd), a(capital))
      expect(got, `${mdd} ÷ ${capital}`).toBe(bp)
      expect(got === null ? NO_FIGURE : bpPctText(got)).toBe(text)
    }
  })
})

describe('recovery factor', () => {
  it('rounds hundredths half away from zero and never shows -0.00 (rounding table)', () => {
    const rows: [string, string, bigint, string][] = [
      ['5459.10', '6000', 91n, '0.91'],
      ['-40.90', '6000', -1n, '-0.01'],
      ['-1040.90', '6500', -16n, '-0.16'],
      ['459.10', '6000', 8n, '0.08'],
      ['1429.10', '6000', 24n, '0.24'],
      ['1126.07', '6000', 19n, '0.19'],
      ['-303.03', '303.03', -100n, '-1.00'],
      ['-3.03', '3.03', -100n, '-1.00'],
      ['50000', '30', 166_667n, '1666.67'],
      ['1', '8', 13n, '0.13'],
      ['-1', '8', -13n, '-0.13'],
      ['-0.24', '100', 0n, '0.00'],
      ['-0.004', '1', 0n, '0.00'],
      ['123', '0', 0n, '0.00'],
      ['-123', '0', 0n, '0.00'],
    ]
    for (const [pnl, mdd, centi, text] of rows) {
      const got = recoveryCenti(a(pnl), a(mdd))
      expect(got, `${pnl} ÷ ${mdd}`).toBe(centi)
      expect(centiText(got)).toBe(text)
    }
  })

  it('shows 0.00 when the max drawdown shows 0.00%, otherwise by amount', () => {
    expect(shownRecoveryCenti(a('-3.03'), a('3.03'), 0n)).toBe(0n)
    expect(shownRecoveryCenti(a('-3.03'), a('3.03'), null)).toBe(-100n)
    expect(shownRecoveryCenti(a('-3.03'), a('3.03'), 1n)).toBe(-100n)
    // The two rows of the rounding table that show 0.00% and the one that does not.
    expect(texts('-3.03', '3.03', '1000000')).toEqual(['0.00%', '0.00'])
    expect(texts('50000', '30', '1000000')).toEqual(['0.00%', '0.00'])
    expect(texts('50000', '30', '100000')).toEqual(['0.03%', '1666.67'])
  })

  it('follows the max drawdown shown, without a capital by amount (T17)', () => {
    const cases: [string, string, string | null, string, string][] = [
      ['-3.03', '3.03', '1000000', '0.00%', '0.00'],
      ['-3.03', '3.03', null, NO_FIGURE, '-1.00'],
      ['-3.03', '0', null, NO_FIGURE, '0.00'],
      ['50000', '30', '1000000', '0.00%', '0.00'],
      ['50000', '30', '100000', '0.03%', '1666.67'],
      ['-3.03', '3.03', '0', NO_FIGURE, '-1.00'],
    ]
    for (const [pnl, mdd, capital, pct, rf] of cases) {
      expect(texts(pnl, mdd, capital), `${pnl} ${mdd} ${capital}`).toEqual([
        pct,
        rf,
      ])
    }
    // No drawdown at all: 0.00% and 0.00.
    expect(texts('12', '0', '1000000')).toEqual(['0.00%', '0.00'])
  })
})

describe('texts', () => {
  it('have two decimals and a sign only below zero', () => {
    expect(centiText(0n)).toBe('0.00')
    expect(centiText(5n)).toBe('0.05')
    expect(centiText(-1n)).toBe('-0.01')
    expect(centiText(166_667n)).toBe('1666.67')
    expect(centiText(-9_223_372_036_854_775_808n)).toBe('-92233720368547758.08')
    expect(bpPctText(65n)).toBe('0.65%')
    expect(bpPctText(-5042n)).toBe('-50.42%')
  })
})

describe('cells of a row', () => {
  /** A row with a window started at `base`, its P&L to date `s`. */
  const windowRow = (
    s: string,
    base: string,
    peak: string,
    mdd: string,
    capital?: string
  ): DrawdownFields => ({
    cum_realized: s,
    unrealized: '0',
    dd_since_day: 20261113,
    dd_base: base,
    dd_peak: peak,
    mdd,
    mdd_capital: capital,
  })

  it('show the window of a position: its round P&L over its max drawdown', () => {
    // During D6 at 9.50: realized 1,464.10 and unrealized -2,505.00 of the round started at 0.
    const row: DrawdownFields = {
      cum_realized: '1464.1',
      unrealized: '-2505',
      dd_since_day: 20261113,
      dd_base: '0',
      dd_peak: '5459.1',
      mdd: '6500',
      mdd_capital: '1000000',
    }
    expect(drawdownCells(row)).toEqual({
      mdd: '0.65%',
      recovery: '-0.16',
      recoverySign: -1,
    })
    // Bought again on D7 after the round ended at 1,429.10, closed at 10.00.
    expect(
      drawdownCells({
        ...row,
        cum_realized: '1429.1',
        unrealized: '-303.03',
        dd_since_day: 20261119,
        dd_base: '1429.1',
        dd_peak: '1429.1',
        mdd: '303.03',
      })
    ).toEqual({ mdd: '0.03%', recovery: '-1.00', recoverySign: -1 })
  })

  it('show 0.00 as the recovery factor when the max drawdown shows 0.00%', () => {
    // Right after buying again: the opening fee of 3.03 is the whole drawdown.
    const row = windowRow('1426.07', '1429.1', '1429.1', '3.03', '1000000')
    expect(drawdownCells(row)).toEqual({
      mdd: '0.00%',
      recovery: '0.00',
      recoverySign: 0,
    })
    expect(rowDrawdown(row)).toEqual({ mddBp: 0n, recoveryCenti: 0n })
  })

  it("show an account's and a fund's P&L since the start day over the max drawdown", () => {
    expect(
      drawdownCells(windowRow('1126.07', '0', '5459.1', '6000', '1000000'))
    ).toEqual({ mdd: '0.60%', recovery: '0.19', recoverySign: 1 })
    expect(
      drawdownCells(windowRow('6000', '0', '6000', '1500', '3000000'))
    ).toEqual({ mdd: '0.05%', recovery: '4.00', recoverySign: 1 })
    // A window that started later: P&L since the start day 1,000 − 4,000.
    expect(
      drawdownCells(windowRow('1000', '4000', '6000', '5000', '2000000'))
    ).toEqual({ mdd: '0.25%', recovery: '-0.60', recoverySign: -1 })
  })

  it('show 0.00% and 0.00 without a drawdown', () => {
    expect(
      drawdownCells(windowRow('112', '100', '112', '0', '1000000'))
    ).toEqual({ mdd: '0.00%', recovery: '0.00', recoverySign: 0 })
  })

  it('show no percentage without a capital above zero, the recovery factor by amount', () => {
    for (const capital of [undefined, '0', '-5']) {
      expect(
        drawdownCells(windowRow('-3.03', '0', '0', '3.03', capital)),
        String(capital)
      ).toEqual({ mdd: NO_FIGURE, recovery: '-1.00', recoverySign: -1 })
      expect(
        drawdownCells(windowRow('0', '0', '0', '0', capital)),
        String(capital)
      ).toEqual({ mdd: NO_FIGURE, recovery: '0.00', recoverySign: 0 })
    }
  })

  it('show 0.00% and 0.00 on a flat position whose round ended on the trading day', () => {
    const flat: DrawdownFields = {
      ...FIGURES,
      cum_realized: '1429.1',
      mdd_capital: '1000000',
      ended_mdd: '6000',
    }
    expect(drawdownCells(flat)).toEqual({
      mdd: '0.00%',
      recovery: '0.00',
      recoverySign: 0,
    })
    expect(drawdownCells({ ...flat, mdd_capital: null })).toEqual({
      mdd: NO_FIGURE,
      recovery: '0.00',
      recoverySign: 0,
    })
  })

  it('show — without drawdown state', () => {
    const none = { mdd: NO_FIGURE, recovery: NO_FIGURE, recoverySign: 0 }
    // A position service without drawdowns, or a held position before its first close.
    expect(drawdownCells(FIGURES)).toEqual(none)
    expect(drawdownCells({ ...FIGURES, mdd_capital: '1000000' })).toEqual(none)
    expect(rowDrawdown(FIGURES)).toBeNull()
    // A window with a field missing or not a number.
    const full = windowRow('1', '0', '1', '0', '1000000')
    for (const key of ['dd_since_day', 'dd_base', 'dd_peak', 'mdd'] as const) {
      expect(drawdownCells({ ...full, [key]: null }), key).toEqual(none)
    }
    expect(drawdownCells({ ...full, mdd: 'n/a' })).toEqual(none)
    expect(drawdownCells({ ...full, unrealized: '' })).toEqual(none)
  })

  it('keep every digit of the amounts', () => {
    expect(
      drawdownCells(
        windowRow(
          '-0.0000000001',
          '0',
          '0',
          '0.0000000008',
          '123456789012345678.9'
        )
      )
    ).toEqual({ mdd: '0.00%', recovery: '0.00', recoverySign: 0 })
    expect(
      drawdownCells(windowRow('-0.0000000001', '0', '0', '0.0000000008'))
    ).toEqual({ mdd: NO_FIGURE, recovery: '-0.13', recoverySign: -1 })
    expect(
      drawdownCells(
        windowRow(
          '99999999999999999999.5',
          '0',
          '99999999999999999999.5',
          '0.5',
          '1'
        )
      )
    ).toEqual({
      mdd: '50.00%',
      recovery: '199999999999999999999.00',
      recoverySign: 1,
    })
  })
})
