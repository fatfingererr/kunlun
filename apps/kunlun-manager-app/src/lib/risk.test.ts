import { describe, expect, it } from 'vitest'
import {
  boundFromPct,
  boundQty,
  ceilDiv,
  checkLevels,
  compareLevels,
  computeBound,
  computeLimit,
  DEFAULT_LIMIT,
  defaultBound,
  effectiveBase,
  floorDiv,
  formatBound,
  formatLevelQty,
  formatLimitInput,
  formatPct,
  formatScaled,
  fxBaseCcy,
  hasLevelError,
  headroom,
  isDefaultBound,
  isNoLevel,
  NO_LEVEL,
  roomOf,
  isLevelState,
  isLevelSymbol,
  isLimitState,
  levelKey,
  levelRowToSend,
  limitFromPct,
  marketValues,
  minorToDecimal,
  normalizeSymbol,
  parseAmountMinor,
  parseLevelQty,
  parsePct,
  parseScaled,
  pctFromAmount,
  pctFromBound,
  poolFigures,
  riskListLines,
  roundHalfAway,
  sameLimit,
  scaledToDecimal,
  withBaselineRow,
  type OrderedLevel,
} from './risk'
import type { RiskEventRow, RiskPoolView, RiskSummary } from './types'

/** A scaled amount of whole units. */
const units = (n: number | bigint) => BigInt(n) * 10n ** 10n

function pool(p: Partial<RiskPoolView> = {}): RiskPoolView {
  return {
    ccy: 'CNY',
    base_cash: '1200000',
    adjustments: { margin: '0', funding_adj: '0' },
    limit_input: { mode: 'pct', pct_bp: 10000 },
    limit: '1200000',
    clamped: false,
    used_est: '0',
    source: 'default',
    markets: ['cna'],
    ...p,
  }
}

describe('decimal arithmetic', () => {
  it('parses and prints scaled decimals exactly', () => {
    expect(parseScaled('600000', 10)).toBe(units(600000))
    expect(parseScaled('-27850.5', 10)).toBe(-units(27850) - 5n * 10n ** 9n)
    expect(parseScaled('1.000000000000', 10)).toBe(units(1))
    expect(parseScaled('1.00000000001', 10)).toBeNull()
    expect(parseScaled(5, 2)).toBe(500n)
    expect(parseScaled('abc', 2)).toBeNull()
    expect(parseScaled(null, 2)).toBeNull()
    expect(scaledToDecimal(123456n, 2)).toBe('1234.56')
    expect(scaledToDecimal(-5n, 2)).toBe('-0.05')
    expect(scaledToDecimal(7n, 0)).toBe('7')
    expect(formatScaled(units(1200000), 'CNY')).toBe('1,200,000.00')
    expect(formatScaled(null, 'CNY')).toBe('—')
    expect(minorToDecimal(60000000n, 'CNY')).toBe('600000.00')
    expect(minorToDecimal(500n, 'JPY')).toBe('500')
  })

  it('rounds integer quotients the way the rules say', () => {
    expect(floorDiv(-3n, 2n)).toBe(-2n)
    expect(floorDiv(3n, 2n)).toBe(1n)
    expect(ceilDiv(-3n, 2n)).toBe(-1n)
    expect(ceilDiv(3n, 2n)).toBe(2n)
    expect(ceilDiv(4n, 2n)).toBe(2n)
    expect(roundHalfAway(5n, 10n)).toBe(1n)
    expect(roundHalfAway(-5n, 10n)).toBe(-1n)
    expect(roundHalfAway(4n, 10n)).toBe(0n)
  })
})

describe('percentages', () => {
  it('parse at most two decimals, signed only where allowed', () => {
    expect(parsePct('50')).toBe(5000)
    expect(parsePct('50%')).toBe(5000)
    expect(parsePct(' 12.34 % ')).toBe(1234)
    expect(parsePct('12.5')).toBe(1250)
    expect(parsePct('0')).toBe(0)
    expect(parsePct('12.345')).toBeNull()
    expect(parsePct('-20')).toBeNull()
    expect(parsePct('-20', true)).toBe(-2000)
    expect(parsePct('+10', true)).toBe(1000)
    expect(parsePct('')).toBeNull()
    expect(parsePct('abc')).toBeNull()
  })

  it('print with two decimals', () => {
    expect(formatPct(5000)).toBe('50.00')
    expect(formatPct(5000, true)).toBe('+50.00')
    expect(formatPct(-2000, true)).toBe('-20.00')
    expect(formatPct(0, true)).toBe('0.00')
    expect(formatPct(1234567)).toBe('12,345.67')
    expect(formatPct(null)).toBe('—')
  })
})

describe('limit pools', () => {
  it('take margin and intraday funding off the baseline cash, never below zero', () => {
    expect(effectiveBase(pool())).toBe(units(1200000))
    expect(
      effectiveBase(
        pool({
          base_cash: '100000',
          adjustments: { margin: '5000', funding_adj: '0' },
        })
      )
    ).toBe(units(95000))
    expect(
      effectiveBase(
        pool({ adjustments: { margin: '0', funding_adj: '-200000.5' } })
      )
    ).toBe(units(999999) + 5n * 10n ** 9n)
    expect(
      effectiveBase(
        pool({
          base_cash: '100000',
          adjustments: { margin: '0', funding_adj: '-200000' },
        })
      )
    ).toBe(0n)
    expect(effectiveBase(pool({ base_cash: null }))).toBeNull()
  })

  it('convert a percentage to an amount floored to the minor unit', () => {
    expect(limitFromPct(units(1200000), 5000, 'CNY')).toBe(60000000n)
    expect(limitFromPct(parseScaled('1234.57', 10)!, 3333, 'CNY')).toBe(41148n)
    expect(limitFromPct(units(1001), 5000, 'JPY')).toBe(500n)
    expect(limitFromPct(units(95000), 10000, 'USD')).toBe(9500000n)
    expect(limitFromPct(units(5), 0, 'CNY')).toBe(0n)
  })

  it('convert an amount to a percentage rounded half away from zero', () => {
    expect(pctFromAmount(60000000n, units(1200000), 'CNY')).toBe(5000)
    expect(pctFromAmount(40000000n, units(1200000), 'CNY')).toBe(3333)
    expect(pctFromAmount(1n, units(8), 'CNY')).toBe(13)
    expect(pctFromAmount(1n, units(3), 'CNY')).toBe(33)
    expect(pctFromAmount(1n, 0n, 'CNY')).toBeNull()
  })

  it('parse typed amounts with zero allowed', () => {
    expect(parseAmountMinor('600,000', 'CNY')).toBe(60000000n)
    expect(parseAmountMinor('0', 'CNY')).toBe(0n)
    expect(parseAmountMinor('1.5', 'CNY')).toBe(150n)
    expect(parseAmountMinor('1.555', 'CNY')).toBeNull()
    expect(parseAmountMinor('1.5', 'JPY')).toBeNull()
    expect(parseAmountMinor('-1', 'CNY')).toBeNull()
    expect(parseAmountMinor('x', 'CNY')).toBeNull()
  })

  it('compare limits by mode and value', () => {
    expect(sameLimit(DEFAULT_LIMIT, { pct_bp: 10000 })).toBe(true)
    expect(
      sameLimit({ mode: 'amount', amount: '600000' }, { amount: '600000.00' })
    ).toBe(true)
    expect(
      sameLimit(
        { mode: 'amount', amount: '600000' },
        { mode: 'pct', pct_bp: 5000 }
      )
    ).toBe(false)
  })

  it('link the percentage and the amount, the field edited last driving', () => {
    const base = units(1200000)
    const current = DEFAULT_LIMIT
    const idle = computeLimit({
      draft: null,
      current,
      limit: '1200000',
      base,
      ccy: 'CNY',
    })
    expect(idle).toMatchObject({
      pctText: '100.00',
      amountText: '1,200,000.00',
      changed: false,
      error: null,
    })

    const byPct = computeLimit({
      draft: { driver: 'pct', text: '50' },
      current,
      base,
      ccy: 'CNY',
    })
    expect(byPct).toMatchObject({
      pctText: '50',
      amountText: '600,000.00',
      input: { mode: 'pct', pct_bp: 5000 },
      amountMinor: 60000000n,
      changed: true,
      error: null,
    })

    const byAmount = computeLimit({
      draft: { driver: 'amount', text: '600000' },
      current,
      base,
      ccy: 'CNY',
    })
    expect(byAmount).toMatchObject({
      pctText: '50.00',
      amountText: '600000',
      input: { mode: 'amount', amount: '600000.00' },
      pctBp: 5000,
      changed: true,
    })

    const same = computeLimit({
      draft: { driver: 'pct', text: '100%' },
      current,
      base,
      ccy: 'CNY',
    })
    expect(same.changed).toBe(false)
  })

  it('flag what kunlun-system would refuse', () => {
    const base = units(1200000)
    const at = (
      driver: 'pct' | 'amount',
      text: string,
      b: bigint | null = base
    ) =>
      computeLimit({
        draft: { driver, text },
        current: DEFAULT_LIMIT,
        base: b,
        ccy: 'CNY',
      })
    expect(at('amount', '1200000.01').error).toBe('overCash')
    expect(at('amount', '1200000.01').input).toBeNull()
    expect(at('amount', '1200000').error).toBeNull()
    expect(at('pct', '100.01').error).toBe('pctRange')
    expect(at('pct', '-1').error).toBe('negative')
    expect(at('amount', '-1').error).toBe('negative')
    expect(at('amount', 'abc').error).toBe('invalid')
    expect(at('pct', '1.234').error).toBe('invalid')
  })

  it('take any amount and convert nothing while the baseline is pending', () => {
    const pct = computeLimit({
      draft: { driver: 'pct', text: '50' },
      current: DEFAULT_LIMIT,
      base: null,
      ccy: 'CNY',
    })
    expect(pct).toMatchObject({
      amountText: '',
      input: { mode: 'pct', pct_bp: 5000 },
      error: null,
    })
    const amount = computeLimit({
      draft: { driver: 'amount', text: '5000000' },
      current: DEFAULT_LIMIT,
      base: null,
      ccy: 'CNY',
    })
    expect(amount).toMatchObject({
      pctText: '',
      error: null,
      input: { mode: 'amount', amount: '5000000.00' },
    })
    const idle = computeLimit({
      draft: null,
      current: { mode: 'amount', amount: '480000' },
      limit: null,
      base: null,
      ccy: 'CNY',
    })
    expect(idle).toMatchObject({ pctText: '', amountText: '480,000.00' })
  })

  it('show an amount limit with its share of the baseline', () => {
    const idle = computeLimit({
      draft: null,
      current: { mode: 'amount', amount: '480000' },
      limit: '480000',
      base: units(1200000),
      ccy: 'CNY',
    })
    expect(idle).toMatchObject({
      pctText: '40.00',
      amountText: '480,000.00',
      pctBp: 4000,
    })
  })

  it('report a negative remainder once the limit is lowered below what is used', () => {
    const f = poolFigures(
      pool({
        limit_input: { mode: 'pct', pct_bp: 4000 },
        limit: '480000',
        used_est: '507850',
      })
    )
    expect(f.remaining).toBe(-units(27850))
    expect(f.pctBp).toBe(4000)
    expect(f.base).toBe(units(1200000))
    const amount = poolFigures(
      pool({
        limit_input: { mode: 'amount', amount: '600000' },
        limit: '600000',
      })
    )
    expect(amount.pctBp).toBe(5000)
    const pending = poolFigures(
      pool({ base_cash: null, limit: null, used_est: null })
    )
    expect(pending).toMatchObject({
      base: null,
      limit: null,
      remaining: null,
      pctBp: 10000,
    })
  })

  it('print a limit as given', () => {
    expect(formatLimitInput({ mode: 'pct', pct_bp: 5000 }, 'CNY')).toBe(
      '50.00%'
    )
    expect(formatLimitInput({ mode: 'amount', amount: '50000' }, 'USD')).toBe(
      '50,000.00'
    )
  })
})

describe('inventory levels', () => {
  it('convert percentages of the absolute baseline, the band rounding inwards', () => {
    expect(boundFromPct(2000n, -5000, 'lower')).toBe(1000n)
    expect(boundFromPct(2000n, 5000, 'upper')).toBe(3000n)
    expect(boundFromPct(-100000n, -5000, 'lower')).toBe(-150000n)
    expect(boundFromPct(-100000n, 5000, 'upper')).toBe(-50000n)
    expect(boundFromPct(3n, -5000, 'lower')).toBe(2n)
    expect(boundFromPct(3n, 5000, 'upper')).toBe(4n)
    expect(boundFromPct(-3n, -5000, 'lower')).toBe(-4n)
    expect(boundFromPct(-3n, 5000, 'upper')).toBe(-2n)
    expect(boundFromPct(0n, -5000, 'lower')).toBe(0n)
    expect(boundFromPct(0n, 5000, 'upper')).toBe(0n)
  })

  it('convert quantities back to percentages half away from zero', () => {
    expect(pctFromBound(2000n, 1000n)).toBe(-5000)
    expect(pctFromBound(2000n, 2001n)).toBe(5)
    expect(pctFromBound(3n, 4n)).toBe(3333)
    expect(pctFromBound(-100000n, -150000n)).toBe(-5000)
    expect(pctFromBound(80000n, 80004n)).toBe(1)
    expect(pctFromBound(80000n, 79996n)).toBe(-1)
    expect(pctFromBound(80000n, 80003n)).toBe(0)
    expect(pctFromBound(0n, 5n)).toBeNull()
  })

  it('take the quantity of a level as given or of the baseline', () => {
    expect(boundQty({ qty: 5000 }, null, 'upper')).toBe(5000n)
    expect(boundQty({ pct_bp: -2000 }, 10000n, 'lower')).toBe(8000n)
    expect(boundQty({ pct_bp: -2000 }, null, 'lower')).toBeNull()
  })

  it('show A-shares in lots with two decimals and FX in base units', () => {
    expect(formatLevelQty(2000, 'cna')).toBe('20.00')
    expect(formatLevelQty(2050n, 'cna')).toBe('20.50')
    expect(formatLevelQty(1, 'cna')).toBe('0.01')
    expect(formatLevelQty(-50000, 'fx')).toBe('-50,000')
    expect(formatLevelQty(null, 'fx')).toBe('—')
    expect(parseLevelQty('20', 'cna')).toBe(2000n)
    expect(parseLevelQty('20.5', 'cna')).toBe(2050n)
    expect(parseLevelQty('0.01', 'cna')).toBe(1n)
    expect(parseLevelQty('1,000', 'cna')).toBe(100000n)
    expect(parseLevelQty('-1', 'cna')).toBe(-100n)
    expect(parseLevelQty('20.555', 'cna')).toBeNull()
    expect(parseLevelQty('100,000', 'fx')).toBe(100000n)
    expect(parseLevelQty('-50000', 'fx')).toBe(-50000n)
    expect(parseLevelQty('1.5', 'fx')).toBeNull()
    expect(parseLevelQty('', 'fx')).toBeNull()
    expect(parseLevelQty('99999999999999999', 'fx')).toBeNull()
  })

  it('check symbols by market', () => {
    expect(isLevelSymbol('cna', '600519')).toBe(true)
    expect(isLevelSymbol('cna', '60051')).toBe(false)
    expect(isLevelSymbol('cna', 'EURUSD')).toBe(false)
    expect(isLevelSymbol('fx', 'EURUSD')).toBe(true)
    expect(isLevelSymbol('fx', 'eurusd')).toBe(false)
    expect(isLevelSymbol('fx', '600519')).toBe(false)
    expect(normalizeSymbol('fx', ' eurusd ')).toBe('EURUSD')
    expect(normalizeSymbol('cna', ' 600519 ')).toBe('600519')
    expect(fxBaseCcy('USDJPY')).toBe('USD')
  })

  it('know the default of each side', () => {
    expect(defaultBound('lower')).toEqual({ pct_bp: -5000 })
    expect(isDefaultBound('upper', { pct_bp: 5000 })).toBe(true)
    expect(isDefaultBound('upper', { qty: 5000 })).toBe(false)
    expect(formatBound({ pct_bp: -2000 }, 'cna')).toBe('-20.00%')
    expect(formatBound({ qty: 5000 }, 'cna')).toBe('50.00')
  })

  it('link the percentage and the quantity of a held symbol', () => {
    const base = 2000n
    const idle = computeBound({
      side: 'lower',
      draft: null,
      current: defaultBound('lower'),
      base,
      market: 'cna',
    })
    expect(idle).toMatchObject({
      pctText: '-50.00',
      qtyText: '10.00',
      qty: 1000n,
      changed: false,
      pctDisabled: false,
    })

    const byPct = computeBound({
      side: 'lower',
      draft: { driver: 'pct', text: '-20' },
      current: defaultBound('lower'),
      base,
      market: 'cna',
    })
    expect(byPct).toMatchObject({
      qtyText: '16.00',
      qty: 1600n,
      input: { pct_bp: -2000 },
      changed: true,
    })

    const byQty = computeBound({
      side: 'upper',
      draft: { driver: 'qty', text: '30' },
      current: defaultBound('upper'),
      base,
      market: 'cna',
    })
    expect(byQty).toMatchObject({
      pctText: '+50.00',
      qty: 3000n,
      input: { qty: 3000 },
      changed: true,
    })

    const server = computeBound({
      side: 'upper',
      draft: null,
      current: { qty: 3000 },
      serverQty: 3000,
      base,
      market: 'cna',
    })
    expect(server).toMatchObject({
      pctText: '+50.00',
      qtyText: '30.00',
      changed: false,
    })
  })

  it('allow only quantities for a symbol not held', () => {
    const idle = computeBound({
      side: 'lower',
      draft: null,
      current: defaultBound('lower'),
      base: 0n,
      market: 'cna',
    })
    expect(idle).toMatchObject({ pctText: '', qty: 0n, pctDisabled: true })
    const pct = computeBound({
      side: 'upper',
      draft: { driver: 'pct', text: '10' },
      current: defaultBound('upper'),
      base: 0n,
      market: 'cna',
    })
    expect(pct.error).toBe('pctZeroBase')
    const qty = computeBound({
      side: 'upper',
      draft: { driver: 'qty', text: '50' },
      current: defaultBound('upper'),
      base: 0n,
      market: 'cna',
    })
    expect(qty).toMatchObject({
      qty: 5000n,
      input: { qty: 5000 },
      pctText: '',
      error: null,
    })
  })

  it('keep a percentage unconverted while the baseline is pending', () => {
    const c = computeBound({
      side: 'lower',
      draft: { driver: 'pct', text: '-20' },
      current: defaultBound('lower'),
      base: null,
      market: 'cna',
    })
    expect(c).toMatchObject({
      qty: null,
      qtyText: '',
      input: { pct_bp: -2000 },
      error: null,
    })
    const bad = computeBound({
      side: 'lower',
      draft: { driver: 'qty', text: 'x' },
      current: defaultBound('lower'),
      base: null,
      market: 'cna',
    })
    expect(bad.error).toBe('invalid')
  })

  it('refuse a negative level where short positions are not allowed, and a lower above the upper', () => {
    const at = (
      side: 'lower' | 'upper',
      text: string,
      market: 'cna' | 'fx',
      base = 0n
    ) =>
      computeBound({
        side,
        draft: { driver: 'qty', text },
        current: defaultBound(side),
        base,
        market,
      })
    expect(
      checkLevels(at('lower', '-1', 'cna'), at('upper', '0', 'cna'), 'cna')
        .lower
    ).toBe('negative')
    const fx = checkLevels(
      at('lower', '-50000', 'fx'),
      at('upper', '0', 'fx'),
      'fx'
    )
    expect(hasLevelError(fx)).toBe(false)
    const crossed = checkLevels(
      at('lower', '20', 'cna'),
      at('upper', '10', 'cna'),
      'cna'
    )
    expect(crossed).toEqual({
      lower: null,
      upper: null,
      row: 'lowerAboveUpper',
    })
    const pct = computeBound({
      side: 'lower',
      draft: { driver: 'pct', text: '-150' },
      current: defaultBound('lower'),
      base: 2000n,
      market: 'cna',
    })
    expect(pct.qty).toBe(-1000n)
    expect(checkLevels(pct, at('upper', '30', 'cna'), 'cna').lower).toBe(
      'negative'
    )
  })

  it('take a level given as 0 or left empty as no level on its side', () => {
    expect([
      isNoLevel({ qty: 0 }),
      isNoLevel({ pct_bp: 0 }),
      isNoLevel({ qty: 1 }),
      isNoLevel(defaultBound('lower')),
      isNoLevel(null),
    ]).toEqual([true, true, false, false, false])
    expect(boundQty(NO_LEVEL, 2000n, 'upper')).toBeNull()
    expect(formatBound(NO_LEVEL, 'cna', '不限')).toBe('不限')
    expect(formatBound({ pct_bp: 0 }, 'fx')).toBe('—')
    const base = 2000n
    const at = (side: 'lower' | 'upper', driver: 'pct' | 'qty', text: string) =>
      computeBound({
        side,
        draft: { driver, text },
        current: defaultBound(side),
        base,
        market: 'cna',
      })
    for (const c of [
      at('upper', 'qty', ''),
      at('upper', 'qty', '0'),
      at('upper', 'qty', ' 0.00 '),
      at('upper', 'pct', '0'),
      at('upper', 'pct', '-0%'),
    ]) {
      expect(c).toMatchObject({
        input: NO_LEVEL,
        qty: null,
        open: true,
        error: null,
        changed: true,
      })
    }
    // The other field is empty too.
    expect(at('lower', 'qty', '0')).toMatchObject({ pctText: '', qtyText: '0' })
    expect(at('lower', 'pct', '')).toMatchObject({ pctText: '', qtyText: '' })
    // A stored side without a level shows empty fields, unchanged.
    const stored = computeBound({
      side: 'lower',
      draft: null,
      current: { qty: 0 },
      serverQty: null,
      base,
      market: 'cna',
    })
    expect(stored).toMatchObject({
      pctText: '',
      qtyText: '',
      open: true,
      changed: false,
    })
    // A symbol not held may leave a side open as well.
    const notHeld = computeBound({
      side: 'upper',
      draft: { driver: 'qty', text: '' },
      current: defaultBound('upper'),
      base: 0n,
      market: 'cna',
    })
    expect(notHeld).toMatchObject({ open: true, error: null })
    // No checks on an open side: no negative, no lower above the upper.
    const open = at('upper', 'qty', '')
    expect(
      hasLevelError(checkLevels(at('lower', 'qty', '90'), open, 'cna'))
    ).toBe(false)
    // The row sends a quantity of 0 for the open side.
    const idleLower = computeBound({
      side: 'lower',
      draft: null,
      current: defaultBound('lower'),
      base,
      market: 'cna',
    })
    expect(levelRowToSend('600519', idleLower, open)).toEqual({
      symbol: '600519',
      upper: { qty: 0 },
    })
    expect(levelRowToSend('600519', stored, open)).toEqual({
      symbol: '600519',
      lower: { qty: 0 },
      upper: { qty: 0 },
    })
  })

  it('have no room to count on a side without a level', () => {
    const base = 2000n
    const side = (s: 'lower' | 'upper', text: string, market: 'cna' | 'fx') =>
      computeBound({
        side: s,
        draft: text === 'idle' ? null : { driver: 'qty', text },
        current: defaultBound(s),
        base,
        market,
      })
    // A-shares: no lower level sells down to zero; no upper level buys without a limit.
    expect(
      roomOf(2300n, side('lower', '', 'cna'), side('upper', '', 'cna'), 'cna')
    ).toEqual({
      buy: 'none',
      sell: 2300n,
    })
    // FX: no lower level sells without a limit too.
    expect(
      roomOf(2300n, side('lower', '0', 'fx'), side('upper', 'idle', 'fx'), 'fx')
    ).toEqual({
      buy: 700n,
      sell: 'none',
    })
    // Both set: the plain headroom.
    expect(
      roomOf(
        2300n,
        side('lower', 'idle', 'cna'),
        side('upper', 'idle', 'cna'),
        'cna'
      )
    ).toEqual(headroom(2300n, 1000n, 3000n))
  })

  it('send the whole setting of a changed symbol and nothing for an unchanged one', () => {
    const base = 2000n
    const idleLower = computeBound({
      side: 'lower',
      draft: null,
      current: defaultBound('lower'),
      base,
      market: 'cna',
    })
    const idleUpper = computeBound({
      side: 'upper',
      draft: null,
      current: defaultBound('upper'),
      base,
      market: 'cna',
    })
    expect(levelRowToSend('600519', idleLower, idleUpper)).toBeNull()

    const upper = computeBound({
      side: 'upper',
      draft: { driver: 'pct', text: '10' },
      current: defaultBound('upper'),
      base,
      market: 'cna',
    })
    expect(levelRowToSend('600519', idleLower, upper)).toEqual({
      symbol: '600519',
      upper: { pct_bp: 1000 },
    })

    const setUpper = computeBound({
      side: 'upper',
      draft: null,
      current: { qty: 5000 },
      base: 0n,
      market: 'cna',
    })
    const lower = computeBound({
      side: 'lower',
      draft: { driver: 'qty', text: '1' },
      current: defaultBound('lower'),
      base: 0n,
      market: 'cna',
    })
    expect(levelRowToSend('000002', lower, setUpper)).toEqual({
      symbol: '000002',
      lower: { qty: 100 },
      upper: { qty: 5000 },
    })

    const bad = computeBound({
      side: 'lower',
      draft: { driver: 'qty', text: '?' },
      current: defaultBound('lower'),
      base,
      market: 'cna',
    })
    expect(levelRowToSend('600519', bad, idleUpper)).toBeNull()
  })

  it('tell what can still be bought and sold inside the levels', () => {
    expect(headroom(2800n, 1000n, 3000n)).toEqual({ buy: 200n, sell: 1800n })
    expect(headroom(0n, 0n, 5000n)).toEqual({ buy: 5000n, sell: 0n })
    expect(headroom(3500n, 1000n, 3000n)).toEqual({ buy: 0n, sell: 2500n })
    expect(headroom(null, 0n, 0n)).toEqual({ buy: null, sell: null })
  })

  it('order held symbols by market value, then the others by symbol', () => {
    const rows: OrderedLevel[] = [
      { symbol: '000002', qty: 0n },
      { symbol: '000001', qty: 10000n, value: units(100000) },
      { symbol: '300750', qty: null },
      { symbol: '600519', qty: 2000n, value: units(3400000) },
      { symbol: '000003', qty: 500n, value: null },
      { symbol: '000004', qty: -900n },
    ]
    expect([...rows].sort(compareLevels).map((r) => r.symbol)).toEqual([
      '600519',
      '000001',
      '000004',
      '000003',
      '000002',
      '300750',
    ])
  })

  it('take market values from PnL symbol rows', () => {
    const values = marketValues([
      { market: 'cna', symbol: '600519', market_value: '3400000.5' },
      { market: 'fx', symbol: 'EURUSD', market_value: '-12' },
      { market: 'cna', market_value: '1' },
      { market: 'cna', symbol: '000001', market_value: null },
    ])
    expect(values.get(levelKey('cna', '600519'))).toBe(
      units(3400000) + 5n * 10n ** 9n
    )
    expect(values.get(levelKey('fx', 'EURUSD'))).toBe(-units(12))
    expect(values.size).toBe(2)
    expect(marketValues(undefined).size).toBe(0)
  })
})

describe('list and history', () => {
  const summary = (pools: RiskPoolView[]): RiskSummary => ({
    full_account: 'B0010000001',
    fund_code: 'B001',
    name: 'One',
    version: 3,
    pools,
    markets: [],
  })

  it('give one line per account and currency', () => {
    const lines = riskListLines([
      summary([pool(), pool({ ccy: 'USD' })]),
      { ...summary([]), full_account: 'B0010000002' },
    ])
    expect(
      lines.map((l) => [l.summary.full_account, l.pool?.ccy ?? null, l.first])
    ).toEqual([
      ['B0010000001', 'CNY', true],
      ['B0010000001', 'USD', false],
      ['B0010000002', null, true],
    ])
    expect(
      riskListLines([summary([pool(), pool({ ccy: 'USD' })])], 'USD').map(
        (l) => l.pool?.ccy
      )
    ).toEqual(['USD'])
  })

  it('tell limit states from level states', () => {
    expect(isLimitState({ mode: 'pct', pct_bp: 5000, source: 'manager' })).toBe(
      true
    )
    expect(
      isLevelState({
        lower_input: { pct_bp: -5000 },
        upper_input: { qty: 1 },
        source: 'manager',
      })
    ).toBe(true)
    expect(isLimitState(null)).toBe(false)
    expect(isLevelState({ pct_bp: 1 })).toBe(false)
  })

  const event = (
    id: number,
    created_us: number,
    op = 'risk.set_limit'
  ): RiskEventRow => ({
    event_id: id,
    day: '2026-11-10',
    full_account: 'B0010000001',
    fund_code: 'B001',
    version: id,
    op,
    target_kind: 'limit',
    ccy: 'CNY',
    target_key: 'limit:CNY',
    after: { mode: 'pct', pct_bp: 5000, source: 'manager' },
    request_id: `r${id}`,
    created_us,
    pending_replay: false,
  })

  it('place the day baseline among the events by time', () => {
    const rows = [event(3, 300), event(2, 200), event(1, 100)]
    const kinds = (items: ReturnType<typeof withBaselineRow>) =>
      items.map((i) => (i.kind === 'event' ? i.row.event_id : 'baseline'))
    const baseline = { day: '2026-11-10', synced_us: 150 }
    expect(kinds(withBaselineRow(rows, baseline, false))).toEqual([
      3,
      2,
      'baseline',
      1,
    ])
    expect(
      kinds(withBaselineRow(rows, { ...baseline, synced_us: 50 }, false))
    ).toEqual([3, 2, 1])
    expect(
      kinds(withBaselineRow(rows, { ...baseline, synced_us: 50 }, true))
    ).toEqual([3, 2, 1, 'baseline'])
    expect(kinds(withBaselineRow([], baseline, true))).toEqual(['baseline'])
    expect(
      kinds(withBaselineRow(rows, { day: null, synced_us: null }, true))
    ).toEqual([3, 2, 1])
    const recorded = [event(4, 160, 'system.baseline'), ...rows]
    expect(kinds(withBaselineRow(recorded, baseline, true))).toEqual([
      4, 3, 2, 1,
    ])
  })
})
