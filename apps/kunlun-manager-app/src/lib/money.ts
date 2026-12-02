/**
 * Money and quantity formatting.
 *
 * Bank and transfer amounts travel as integer minor units of their currency (`*_minor`); the
 * currency's ISO 4217 minor unit gives the decimal places (CNY and USD: 2, JPY: 0, …), the same
 * table as kunlun-common's `ccy_minor_dp`. PnL figures and position cash travel as decimal
 * strings in whole currency units and are rounded half away from zero to the currency's places
 * for display. All arithmetic is on strings and `bigint`, never on floating point, so large
 * amounts keep every digit. Amounts of different currencies are never added together.
 */

const ZERO_DP = new Set([
  'BIF',
  'CLP',
  'DJF',
  'GNF',
  'ISK',
  'JPY',
  'KMF',
  'KRW',
  'PYG',
  'RWF',
  'UGX',
  'UYI',
  'VND',
  'VUV',
  'XAF',
  'XOF',
  'XPF',
])
const THREE_DP = new Set(['BHD', 'IQD', 'JOD', 'KWD', 'LYD', 'OMR', 'TND'])
const FOUR_DP = new Set(['CLF', 'UYW'])

/** Decimal places of the currency's minor unit. */
export function minorDp(ccy: string): number {
  const c = ccy.toUpperCase()
  if (ZERO_DP.has(c)) return 0
  if (THREE_DP.has(c)) return 3
  if (FOUR_DP.has(c)) return 4
  return 2
}

/** Digits grouped by thousands with `,`. */
function group(intDigits: string): string {
  return intDigits.replace(/\B(?=(\d{3})+(?!\d))/g, ',')
}

/** An integer amount of minor units as a decimal number of the currency (`123456`, CNY → `1,234.56`). */
export function formatMinor(
  minor: number | bigint | string | null | undefined,
  ccy: string
): string {
  if (minor === null || minor === undefined || minor === '') return '—'
  const dp = minorDp(ccy)
  let v: bigint
  try {
    v = BigInt(minor)
  } catch {
    return String(minor)
  }
  const neg = v < 0n
  const digits = (neg ? -v : v).toString().padStart(dp + 1, '0')
  const intPart = digits.slice(0, digits.length - dp)
  const frac = dp > 0 ? '.' + digits.slice(digits.length - dp) : ''
  return `${neg ? '-' : ''}${group(intPart)}${frac}`
}

/** `formatMinor` followed by the currency code. */
export function formatMoney(
  minor: number | bigint | string | null | undefined,
  ccy: string
): string {
  const s = formatMinor(minor, ccy)
  return s === '—' ? s : `${s} ${ccy}`
}

const DECIMAL = /^([+-])?(\d+)(?:\.(\d+))?$/

/**
 * A decimal string rounded half away from zero to `dp` places and grouped
 * (`-170.345`, 2 → `-170.35`). Text that is not a decimal number is returned unchanged.
 */
export function formatDecimal(
  value: string | number | null | undefined,
  dp: number,
  grouped = true
): string {
  if (value === null || value === undefined || value === '') return '—'
  const text = String(value).trim()
  const m = DECIMAL.exec(text)
  if (!m) return text
  const neg = m[1] === '-'
  const intDigits = m[2]
  const fracDigits = m[3] ?? ''
  const scaled = BigInt(intDigits + fracDigits.padEnd(dp, '0').slice(0, dp))
  const roundUp = fracDigits.length > dp && fracDigits.charCodeAt(dp) >= 53 // '5'
  const units = roundUp ? scaled + 1n : scaled
  const digits = units.toString().padStart(dp + 1, '0')
  const intPart = digits.slice(0, digits.length - dp)
  const frac = dp > 0 ? '.' + digits.slice(digits.length - dp) : ''
  const isZero = units === 0n
  const body = (grouped ? group(intPart) : intPart) + frac
  return `${neg && !isZero ? '-' : ''}${body}`
}

/** A PnL or cash figure (decimal string in whole units) shown with the currency's places. */
export function formatAmount(
  value: string | number | null | undefined,
  ccy: string
): string {
  return formatDecimal(value, minorDp(ccy))
}

/** The sign of a decimal string: -1, 0 or 1 (0 for text that is not a number). */
export function decimalSign(value: string | number | null | undefined): number {
  if (value === null || value === undefined) return 0
  const m = DECIMAL.exec(String(value).trim())
  if (!m) return 0
  if (/^0*$/.test(m[2]) && /^0*$/.test(m[3] ?? '')) return 0
  return m[1] === '-' ? -1 : 1
}

/**
 * Parses an amount typed in currency units (`1,234.5`) into integer minor units (`123450`
 * for CNY). Returns `null` for anything that is not a positive amount with at most the
 * currency's decimal places.
 */
export function parseMajorToMinor(input: string, ccy: string): bigint | null {
  const dp = minorDp(ccy)
  const text = input.trim().replace(/[,\s_]/g, '')
  const m = /^(\d+)(?:\.(\d*))?$/.exec(text)
  if (!m) return null
  const frac = m[2] ?? ''
  if (frac.length > dp) return null
  const v = BigInt(m[1] + frac.padEnd(dp, '0'))
  return v > 0n ? v : null
}

/** A whole positive number of shares, or `null`. */
export function parseQty(input: string): bigint | null {
  const text = input.trim().replace(/[,\s_]/g, '')
  if (!/^\d+$/.test(text)) return null
  const v = BigInt(text)
  return v > 0n ? v : null
}

/** A share quantity grouped by thousands. */
export function formatQty(qty: number | bigint | null | undefined): string {
  if (qty === null || qty === undefined) return '—'
  const v = BigInt(qty)
  const neg = v < 0n
  return `${neg ? '-' : ''}${group((neg ? -v : v).toString())}`
}

/**
 * A minor-unit amount for the JSON of a call. The protocol's amounts are `i64`; the window's
 * numbers are exact up to 2^53, far beyond any amount it sends.
 */
export function minorToJson(v: bigint): number {
  if (v > BigInt(Number.MAX_SAFE_INTEGER)) {
    throw new RangeError('amount too large')
  }
  return Number(v)
}

/**
 * The asset of a record: its currency (named by `ccyName`), or `market symbol` for shares, the
 * symbol as `symbolLabel` shows it (`cna 贵州茅台 (600519)` with the instrument master's label).
 */
export function assetLabel(
  a:
    | { asset_kind: 'cash'; ccy: string }
    | { asset_kind: 'stock'; market: string; symbol: string },
  ccyName: (ccy: string) => string = (ccy) => ccy,
  symbolLabel: (symbol: string, market: string) => string = (symbol) => symbol
): string {
  return a.asset_kind === 'cash'
    ? ccyName(a.ccy)
    : `${a.market} ${symbolLabel(a.symbol, a.market)}`
}
