/**
 * The cost basis of a transfer of shares and the bank transfer PnL it produces.
 *
 * An allocation or a recall of shares names a cost basis (`cost_basis`): a price per share in
 * the trading currency, without fee or tax. The account opens the allocated shares at it and
 * closes the recalled shares at it; the bank takes recalled shares back at it. The difference
 * between the cost basis of an allocation and the cost of the bank batches it draws on (fees and
 * taxes included) is the fund's bank transfer PnL (`transfer_pnl`), part of the fund's PnL and of
 * no account's. A transfer of cash takes no cost basis.
 *
 * kunlun-system checks the cost basis as text (`check_cost_basis` in kunlun-common): digits, an
 * optional point followed by one to four digits, at most 28 integer digits, above 0; otherwise
 * E4005 with the reason `cost_basis_invalid` (`cost_basis_required` without one on shares,
 * `cost_basis_not_allowed` with one on cash). The form applies the same rule before it sends.
 *
 * The form starts from the symbol's current mark (标价) as kunlun-position reports it for the
 * account (`pnl.account_detail`: the symbol row, else an open lot of the symbol), rounded to four
 * places; without a mark it starts empty. The person checks it and may change it; the server
 * never fills it in.
 */
import type { PnlAccountDetailAnswer, PnlRow, TransferPnl } from './types'

/** Most decimal places of a cost basis. */
export const MAX_COST_BASIS_PLACES = 4

/** Most integer digits of a decimal stored by kunlun-system. */
const MAX_INTEGER_DIGITS = 28

/** Currency of the bank transfer PnL: the cost currency of the A-share bank batches. */
export const TRANSFER_PNL_CCY = 'CNY'

/** The `reason` values of an E4005 about a cost basis (`CostBasisReason` in kunlun-common). */
export const COST_BASIS_REASONS = [
  'cost_basis_required',
  'cost_basis_not_allowed',
  'cost_basis_invalid',
] as const

/** The result of checking a cost basis as typed. */
export type CostBasisCheck = 'ok' | 'empty' | 'invalid'

/** Checks a cost basis as kunlun-system does; surrounding spaces are ignored. */
export function checkCostBasis(input: string): CostBasisCheck {
  const s = input.trim()
  if (s === '') return 'empty'
  const m = /^(\d+)(?:\.(\d+))?$/.exec(s)
  if (!m) return 'invalid'
  const [, int, frac = ''] = m
  if (int.length > MAX_INTEGER_DIGITS || frac.length > MAX_COST_BASIS_PLACES) {
    return 'invalid'
  }
  return /[1-9]/.test(s) ? 'ok' : 'invalid'
}

/** The `cost_basis` parameter of a cost basis as typed, or `null` when it is not valid. */
export function costBasisParam(input: string): string | null {
  return checkCostBasis(input) === 'ok' ? input.trim() : null
}

/**
 * A mark price as a cost basis: rounded half away from zero to four places, trailing zeros of
 * the fraction dropped (`1688.00` → `1688`, `7.123456` → `7.1235`). `undefined` for a mark that
 * is not a price above 0.
 */
export function basisFromMark(
  mark: string | null | undefined
): string | undefined {
  if (mark === null || mark === undefined) return undefined
  const m = /^(\d+)(?:\.(\d+))?$/.exec(mark.trim())
  if (!m) return undefined
  const [, int, frac = ''] = m
  const dp = MAX_COST_BASIS_PLACES
  let units = BigInt(int + frac.padEnd(dp, '0').slice(0, dp))
  if (frac.length > dp && frac.charCodeAt(dp) >= 53) units += 1n // '5'
  if (units === 0n) return undefined
  const digits = units.toString().padStart(dp + 1, '0')
  const whole = digits.slice(0, digits.length - dp)
  const places = digits.slice(digits.length - dp).replace(/0+$/, '')
  return places ? `${whole}.${places}` : whole
}

/** A mark price with the time of its source price. */
export type MarkHit = { mark: string; tsUs?: number }

/**
 * The mark of an A-share symbol in an account's `pnl.account_detail`: its symbol row's, else
 * the mark of one of its open lots. `undefined` when the account has neither or no mark.
 */
export function markOf(
  detail: Pick<PnlAccountDetailAnswer, 'symbols' | 'lots'> | undefined,
  symbol: string
): MarkHit | undefined {
  if (!detail || !symbol) return undefined
  const hit = (
    mark: string | null | undefined,
    ts: number | null | undefined
  ) => (mark ? { mark, tsUs: ts ?? undefined } : undefined)
  const row = (detail.symbols ?? []).find(
    (r) => r.market === 'cna' && r.symbol === symbol && !!r.mark
  )
  if (row) return hit(row.mark, row.mark_ts_us)
  const lot = (detail.lots ?? []).find(
    (l) => l.market === 'cna' && l.symbol === symbol && !!l.mark
  )
  return lot ? hit(lot.mark, lot.mark_ts_us) : undefined
}

/** What the person typed into the cost basis field, and for which account and symbol. */
export type BasisEdit = { key: string; value: string }

/** The key of the account and symbol a cost basis is for. */
export function basisKey(account: string, symbol: string): string {
  return `${account.trim()}|${symbol.trim()}`
}

/** What the cost basis field shows, and whether it is the prefilled mark. */
export type BasisField = { value: string; prefilled: boolean }

/**
 * The cost basis field: what the person typed for this account and symbol; otherwise the mark
 * as a cost basis (prefilled), or empty. Typing for another account or symbol does not carry
 * over.
 */
export function basisField(
  edit: BasisEdit | null,
  key: string,
  mark: string | null | undefined
): BasisField {
  if (edit && edit.key === key) return { value: edit.value, prefilled: false }
  const value = basisFromMark(mark)
  return value === undefined
    ? { value: '', prefilled: false }
    : { value, prefilled: true }
}

/** The bank transfer PnL of a PnL row (the A-share CNY row of a fund), if the row has one. */
export function transferPnlOf(row: PnlRow): TransferPnl | undefined {
  const v = row.transfer_pnl
  if (!v || typeof v !== 'object') return undefined
  return typeof v.day === 'string' && typeof v.cum === 'string'
    ? { day: v.day, cum: v.cum }
    : undefined
}

/** Some row has a bank transfer PnL (none do from a kunlun-system that does not report it). */
export function hasTransferPnl(rows: PnlRow[]): boolean {
  return rows.some((r) => transferPnlOf(r) !== undefined)
}

/** A cost basis or a bank transfer PnL as a table shows it: the value, or `—` when absent. */
export function orDash(v: string | null | undefined): string {
  return v === null || v === undefined || v === '' ? '—' : v
}
