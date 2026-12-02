import { describe, expect, it } from 'vitest'
import {
  assetLabel,
  decimalSign,
  formatAmount,
  formatDecimal,
  formatMinor,
  formatMoney,
  formatQty,
  minorDp,
  minorToJson,
  parseMajorToMinor,
  parseQty,
} from './money'

describe('minor units', () => {
  it('follow the ISO 4217 minor unit of the currency', () => {
    expect(minorDp('CNY')).toBe(2)
    expect(minorDp('USD')).toBe(2)
    expect(minorDp('usd')).toBe(2)
    expect(minorDp('JPY')).toBe(0)
    expect(minorDp('KWD')).toBe(3)
    expect(minorDp('CLF')).toBe(4)
  })

  it('format as currency units with grouping', () => {
    expect(formatMinor(123456, 'CNY')).toBe('1,234.56')
    expect(formatMinor(1_000_000_000, 'CNY')).toBe('10,000,000.00')
    expect(formatMinor(5, 'USD')).toBe('0.05')
    expect(formatMinor(-170, 'CNY')).toBe('-1.70')
    expect(formatMinor(0, 'CNY')).toBe('0.00')
    expect(formatMinor(1234, 'JPY')).toBe('1,234')
    expect(formatMinor(1234, 'KWD')).toBe('1.234')
    expect(formatMinor(null, 'CNY')).toBe('—')
    expect(formatMinor('9007199254740993', 'CNY')).toBe('90,071,992,547,409.93')
    expect(formatMoney(200000000, 'CNY')).toBe('2,000,000.00 CNY')
  })

  it('parse typed amounts exactly', () => {
    expect(parseMajorToMinor('1,234.5', 'CNY')).toBe(123450n)
    expect(parseMajorToMinor(' 10000000 ', 'CNY')).toBe(1_000_000_000n)
    expect(parseMajorToMinor('0.01', 'USD')).toBe(1n)
    expect(parseMajorToMinor('0.001', 'USD')).toBeNull()
    expect(parseMajorToMinor('12.5', 'JPY')).toBeNull()
    expect(parseMajorToMinor('0', 'CNY')).toBeNull()
    expect(parseMajorToMinor('-5', 'CNY')).toBeNull()
    expect(parseMajorToMinor('abc', 'CNY')).toBeNull()
    expect(minorToJson(123450n)).toBe(123450)
    expect(() => minorToJson(2n ** 60n)).toThrow(RangeError)
  })
})

describe('decimal figures', () => {
  it('round half away from zero to the currency places', () => {
    expect(formatDecimal('-170.345', 2)).toBe('-170.35')
    expect(formatDecimal('170.344', 2)).toBe('170.34')
    expect(formatDecimal('108345', 2)).toBe('108,345.00')
    expect(formatDecimal('0.004', 2)).toBe('0.00')
    expect(formatDecimal('-0.004', 2)).toBe('0.00')
    expect(formatDecimal('1234567.8', 0)).toBe('1,234,568')
    expect(formatDecimal('n/a', 2)).toBe('n/a')
    expect(formatDecimal(undefined, 2)).toBe('—')
    expect(formatAmount('-108.345', 'USD')).toBe('-108.35')
    expect(formatAmount('12345.6', 'JPY')).toBe('12,346')
  })

  it('report their sign', () => {
    expect(decimalSign('-0.01')).toBe(-1)
    expect(decimalSign('0.000')).toBe(0)
    expect(decimalSign('15')).toBe(1)
    expect(decimalSign(null)).toBe(0)
  })
})

describe('quantities and assets', () => {
  it('parse and format shares', () => {
    expect(parseQty('1,000')).toBe(1000n)
    expect(parseQty('1.5')).toBeNull()
    expect(parseQty('0')).toBeNull()
    expect(formatQty(500000)).toBe('500,000')
    expect(formatQty(-200)).toBe('-200')
  })

  it('label cash and shares', () => {
    expect(assetLabel({ asset_kind: 'cash', ccy: 'CNY' })).toBe('CNY')
    expect(
      assetLabel({ asset_kind: 'cash', ccy: 'CNY' }, (c) => `name of ${c}`)
    ).toBe('name of CNY')
    expect(
      assetLabel({ asset_kind: 'stock', market: 'cna', symbol: '600519' })
    ).toBe('cna 600519')
    const label = (symbol: string, market: string) =>
      market === 'cna' && symbol === '600519' ? `贵州茅台 (${symbol})` : symbol
    expect(
      assetLabel(
        { asset_kind: 'stock', market: 'cna', symbol: '600519' },
        undefined,
        label
      )
    ).toBe('cna 贵州茅台 (600519)')
    expect(
      assetLabel({ asset_kind: 'cash', ccy: 'CNY' }, undefined, label)
    ).toBe('CNY')
  })
})
