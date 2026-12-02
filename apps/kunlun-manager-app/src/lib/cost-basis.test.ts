import { describe, expect, it } from 'vitest'
import {
  basisField,
  basisFromMark,
  basisKey,
  checkCostBasis,
  COST_BASIS_REASONS,
  costBasisParam,
  hasTransferPnl,
  markOf,
  orDash,
  transferPnlOf,
} from './cost-basis'
import { codeEntry, describeError, errorDictionary } from './errors'
import type { LotRow, PnlRow } from './types'

const figures = {
  carry: '0',
  trading: '0',
  day_pnl: '0',
  fee: '0',
  tax: '0',
  day_net: '0',
  realized: '0',
  unrealized: '0',
  market_value: '0',
  cum_realized: '0',
  cum_fee: '0',
  cum_tax: '0',
}

function symbolRow(symbol: string, mark: string | null, ts?: number): PnlRow {
  return {
    ...figures,
    level: 'symbol',
    node_key: `S|B0010000001|${symbol}`,
    full_account: 'B0010000001',
    market: 'cna',
    ccy: 'CNY',
    symbol,
    qty: 500,
    mark,
    mark_ts_us: ts ?? null,
  }
}

function lot(symbol: string, mark: string | null, ts?: number): LotRow {
  return {
    market: 'cna',
    fund: 'B001',
    full_account: 'B0010000001',
    symbol,
    ccy: 'CNY',
    open_exec_id: `XFER-${symbol}-1`,
    open_day: 20261112,
    qty: 500,
    open_px: '12',
    open_fee: '0',
    open_tax: '0',
    cost: '6000',
    mark,
    mark_ts_us: ts ?? null,
  }
}

describe('cost basis check', () => {
  it('takes a decimal above 0 with at most four places, as kunlun-system does', () => {
    for (const ok of ['12', '12.5', '1712.3456', '0.0001', ' 14.00 ', '007']) {
      expect(checkCostBasis(ok), ok).toBe('ok')
    }
    expect(checkCostBasis('')).toBe('empty')
    expect(checkCostBasis('   ')).toBe('empty')
    for (const bad of [
      '0',
      '0.0000',
      '-12',
      '+12',
      '12.34567',
      '12.50000',
      '1e3',
      '.5',
      '12.',
      '1,712.5',
      '12 .5',
      'abc',
      '1'.repeat(29),
    ]) {
      expect(checkCostBasis(bad), bad).toBe('invalid')
    }
    expect(checkCostBasis('9'.repeat(28) + '.9999')).toBe('ok')
  })

  it('sends the trimmed text of a valid cost basis and nothing otherwise', () => {
    expect(costBasisParam(' 1500.00 ')).toBe('1500.00')
    expect(costBasisParam('12.34567')).toBeNull()
    expect(costBasisParam('')).toBeNull()
  })

  it('describes every refusal of a cost basis in both languages', () => {
    for (const r of COST_BASIS_REASONS) {
      const texts = errorDictionary.reasons[r]
      expect(texts?.en, r).toBeTruthy()
      expect(texts?.['zh-CN'], r).toMatch(/成本计价/)
    }
    expect(errorDictionary.reasons.cost_basis_required['zh-CN']).toBe(
      '股票划转必须填写成本计价'
    )
    expect(errorDictionary.reasons.cost_basis_required.en).toBe(
      'cost basis is required for shares'
    )
    const d = describeError(
      {
        kind: 'server',
        message: 'x',
        retriable: false,
        error: {
          code: 4005,
          slug: 'invalid_field',
          retriable: false,
          reason: 'cost_basis_required',
          message: 'E4005: cost basis is required for shares',
        },
      },
      'zh-CN'
    )
    expect(d.title).toBe(codeEntry(4005)!['zh-CN'])
    expect(d.reason).toBe('股票划转必须填写成本计价')
    expect(d.code).toBe('E4005')
  })
})

describe('prefilling from the mark', () => {
  it('rounds a mark to four places and drops trailing zeros', () => {
    expect(basisFromMark('1688.00')).toBe('1688')
    expect(basisFromMark('12.50')).toBe('12.5')
    expect(basisFromMark('1712.3456')).toBe('1712.3456')
    expect(basisFromMark('7.123456')).toBe('7.1235')
    expect(basisFromMark('7.123449')).toBe('7.1234')
    expect(basisFromMark('9.99995')).toBe('10')
    expect(basisFromMark('0.00004')).toBeUndefined()
    expect(basisFromMark('0.00')).toBeUndefined()
    expect(basisFromMark('-1.00')).toBeUndefined()
    expect(basisFromMark(null)).toBeUndefined()
    expect(basisFromMark(undefined)).toBeUndefined()
    for (const m of ['1688.00', '7.123456', '9.99995']) {
      expect(checkCostBasis(basisFromMark(m) ?? ''), m).toBe('ok')
    }
  })

  it("takes the symbol row's mark, else a lot's, else none", () => {
    const detail = {
      symbols: [symbolRow('600519', '1688.00', 1_762_300_800_000_000)],
      lots: [lot('600519', '1690.00'), lot('000001', '10.52', 7)],
    }
    expect(markOf(detail, '600519')).toEqual({
      mark: '1688.00',
      tsUs: 1_762_300_800_000_000,
    })
    expect(markOf(detail, '000001')).toEqual({ mark: '10.52', tsUs: 7 })
    expect(markOf(detail, '300750')).toBeUndefined()
    expect(markOf(undefined, '600519')).toBeUndefined()
    expect(markOf(detail, '')).toBeUndefined()
    const noMark = {
      symbols: [symbolRow('600519', null)],
      lots: [lot('600519', null)],
    }
    expect(markOf(noMark, '600519')).toBeUndefined()
    const lotOnly = {
      symbols: [symbolRow('600519', null)],
      lots: [lot('600519', '1690.00')],
    }
    expect(markOf(lotOnly, '600519')?.mark).toBe('1690.00')
  })

  it('shows the mark until the person types, and only for the same account and symbol', () => {
    const key = basisKey('B0010000001', '600519')
    expect(key).toBe('B0010000001|600519')
    expect(basisField(null, key, '1688.00')).toEqual({
      value: '1688',
      prefilled: true,
    })
    expect(basisField(null, key, undefined)).toEqual({
      value: '',
      prefilled: false,
    })
    const typed = { key, value: '1700.5' }
    expect(basisField(typed, key, '1688.00')).toEqual({
      value: '1700.5',
      prefilled: false,
    })
    const cleared = { key, value: '' }
    expect(basisField(cleared, key, '1688.00')).toEqual({
      value: '',
      prefilled: false,
    })
    const other = basisKey('B0010000001', '000001')
    expect(basisField(typed, other, '10.52')).toEqual({
      value: '10.52',
      prefilled: true,
    })
    expect(basisField(typed, other, null)).toEqual({
      value: '',
      prefilled: false,
    })
  })
})

describe('bank transfer PnL', () => {
  const fundRow = (extra: Partial<PnlRow>): PnlRow => ({
    ...figures,
    level: 'fund',
    node_key: 'F|B001',
    fund: 'B001',
    market: 'cna',
    ccy: 'CNY',
    ...extra,
  })

  it('is read from the A-share CNY row of a fund, and absent elsewhere', () => {
    const row = fundRow({ transfer_pnl: { day: '3000', cum: '-656.24' } })
    expect(transferPnlOf(row)).toEqual({ day: '3000', cum: '-656.24' })
    expect(transferPnlOf(fundRow({}))).toBeUndefined()
    expect(transferPnlOf(fundRow({ transfer_pnl: null }))).toBeUndefined()
    const broken = fundRow({})
    broken.transfer_pnl = { day: 1 } as unknown as PnlRow['transfer_pnl']
    expect(transferPnlOf(broken)).toBeUndefined()
    expect(hasTransferPnl([fundRow({ market: 'fx', ccy: 'USD' }), row])).toBe(
      true
    )
    expect(hasTransferPnl([fundRow({})])).toBe(false)
    expect(hasTransferPnl([])).toBe(false)
  })

  it('shows a dash for a transfer without a cost basis or transfer PnL', () => {
    expect(orDash('1512.3')).toBe('1512.3')
    expect(orDash('0')).toBe('0')
    expect(orDash(null)).toBe('—')
    expect(orDash(undefined)).toBe('—')
    expect(orDash('')).toBe('—')
  })
})
