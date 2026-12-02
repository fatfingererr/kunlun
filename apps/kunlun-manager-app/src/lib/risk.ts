/**
 * Risk settings as the risk page edits them: the day's trading limit of each currency pool of an
 * account and the inventory levels of each symbol, with the linked percentage ⇄ amount (or
 * quantity) inputs.
 *
 * The figures follow the rules of the account service's risk engine:
 *
 * | Figure | Rule |
 * |---|---|
 * | effective baseline cash | `max(0, base_cash − margin + funding_adj)` |
 * | limit of a percentage | `floor_minor(base × bp / 10000)` |
 * | limit of an amount | the amount itself, `0 ≤ amount ≤ base` |
 * | lower level of a percentage | `base + ceil(abs(base) × bp / 10000)` |
 * | upper level of a percentage | `base + floor(abs(base) × bp / 10000)` |
 * | percentage of a number | half away from zero to 0.01 % |
 * | a level given as 0 (a field left empty, 0 or 0 %) | no level on that side, sent as `{"qty":0}` |
 * | defaults | limit 100 %; levels −50 % / +50 %; `[0, 0]` for a symbol not held |
 *
 * Of the two linked fields, the one edited last drives: it keeps the text as typed and the other
 * one shows the converted value, recomputed whenever the baseline changes. Amounts are scaled
 * integers of 10 decimal places (the precision of kunlun-common's `Amount`); every computation is
 * on strings and `bigint`. The checks here give immediate hints only; kunlun-system checks every
 * write with the engine's own rules.
 */
import { formatDecimal, minorDp } from './money'
import type {
  LevelBound,
  LevelRow,
  LimitInput,
  Market,
  RiskEventRow,
  RiskLevelState,
  RiskLimitState,
  RiskPoolView,
  RiskSummary,
} from './types'

/** 100 % in basis points. */
export const BP_WHOLE = 10_000
/** Default limit of a pool: 100 % of its baseline cash. */
export const DEFAULT_LIMIT_BP = 10_000
/** Default lower inventory level: −50 % of the absolute baseline position. */
export const DEFAULT_LOWER_BP = -5_000
/** Default upper inventory level: +50 % of the absolute baseline position. */
export const DEFAULT_UPPER_BP = 5_000
/** Decimal places of an amount. */
export const AMOUNT_SCALE = 10
/** Most symbols of one `risk.set_levels`. */
export const MAX_RISK_ROWS = 200
/** `op` of the history row kunlun-system may write for the day's baseline. */
export const RISK_OP_BASELINE = 'system.baseline'
/** `op` of the history row of an intraday funding adjustment. */
export const RISK_OP_FUNDING_ADJ = 'system.funding_adj'

const BP = BigInt(BP_WHOLE)
const I32_MAX = 2_147_483_647n
const MAX_SAFE = BigInt(Number.MAX_SAFE_INTEGER)

export type Side = 'lower' | 'upper'
export type LimitDriver = 'pct' | 'amount'
export type BoundDriver = 'pct' | 'qty'

/** The text a user typed into one of two linked fields, and which field it was. */
export type FieldDraft<D extends string> = { driver: D; text: string }

// ========== Decimal arithmetic ==========

const DECIMAL = /^([+-])?(\d+)(?:\.(\d*))?$/

/**
 * A decimal (`"-27850.5"`, `600000`) as an integer scaled by `10^scale`; `null` for text that is
 * not a number or carries non-zero digits beyond `scale` places.
 */
export function parseScaled(
  value: string | number | null | undefined,
  scale: number
): bigint | null {
  if (value === null || value === undefined) return null
  const m = DECIMAL.exec(String(value).trim())
  if (!m) return null
  const frac = m[3] ?? ''
  if (frac.length > scale && !/^0*$/.test(frac.slice(scale))) return null
  const v = BigInt(m[2] + frac.slice(0, scale).padEnd(scale, '0'))
  return m[1] === '-' ? -v : v
}

/** An integer scaled by `10^scale` as a plain decimal with exactly `scale` places. */
export function scaledToDecimal(v: bigint, scale: number): string {
  const neg = v < 0n
  const digits = (neg ? -v : v).toString().padStart(scale + 1, '0')
  const int = digits.slice(0, digits.length - scale)
  const frac = scale > 0 ? '.' + digits.slice(digits.length - scale) : ''
  return `${neg ? '-' : ''}${int}${frac}`
}

/** `floor(n / d)` for `d > 0`. */
export function floorDiv(n: bigint, d: bigint): bigint {
  const q = n / d
  return n % d !== 0n && n < 0n ? q - 1n : q
}

/** `ceil(n / d)` for `d > 0`. */
export function ceilDiv(n: bigint, d: bigint): bigint {
  const q = n / d
  return n % d !== 0n && n > 0n ? q + 1n : q
}

/** `n / d` rounded half away from zero, for `d > 0`. */
export function roundHalfAway(n: bigint, d: bigint): bigint {
  const a = n < 0n ? -n : n
  let q = a / d
  if ((a % d) * 2n >= d) q += 1n
  return n < 0n ? -q : q
}

function abs(v: bigint): bigint {
  return v < 0n ? -v : v
}

/** One minor unit of `ccy` as a scaled amount (`0.01` → `10^8`). */
function minorUnit(ccy: string): bigint {
  return 10n ** BigInt(AMOUNT_SCALE - minorDp(ccy))
}

/** A scaled amount shown with the currency's places, grouped (`1,200,000.00`). */
export function formatScaled(
  v: bigint | null | undefined,
  ccy: string
): string {
  if (v === null || v === undefined) return '—'
  return formatDecimal(scaledToDecimal(v, AMOUNT_SCALE), minorDp(ccy))
}

/** Minor units as a plain decimal of the currency for the JSON of a call (`60000000` → `600000.00`). */
export function minorToDecimal(minor: bigint, ccy: string): string {
  return scaledToDecimal(minor, minorDp(ccy))
}

/** Minor units as a scaled amount. */
export function minorToScaled(minor: bigint, ccy: string): bigint {
  return minor * minorUnit(ccy)
}

// ========== Percentages ==========

/**
 * A percentage typed as `50`, `50%`, `12.5` or (when `signed`) `-20`, `+10`, with at most two
 * decimals, in basis points; `null` for anything else.
 */
export function parsePct(text: string, signed = false): number | null {
  const s = text.trim().replace(/%$/, '').trim()
  const m = /^([+-])?(\d+)(?:\.(\d{0,2}))?$/.exec(s)
  if (!m) return null
  if (m[1] === '-' && !signed) return null
  const v = BigInt(m[2] + (m[3] ?? '').padEnd(2, '0'))
  if (v > I32_MAX) return null
  return m[1] === '-' ? -Number(v) : Number(v)
}

/** Basis points as a percentage with two decimals (`5000` → `50.00`, signed `+50.00`). */
export function formatPct(
  bp: number | null | undefined,
  signed = false
): string {
  if (bp === null || bp === undefined) return '—'
  const text = formatDecimal(scaledToDecimal(BigInt(Math.abs(bp)), 2), 2)
  return `${bp < 0 ? '-' : signed && bp > 0 ? '+' : ''}${text}`
}

// ========== Limit pools ==========

/** How a limit is given. */
export function limitMode(input: LimitInput): LimitDriver {
  return input.mode ?? (input.pct_bp !== undefined ? 'pct' : 'amount')
}

/** The default limit: 100 %. */
export const DEFAULT_LIMIT: LimitInput = {
  mode: 'pct',
  pct_bp: DEFAULT_LIMIT_BP,
}

/** Whether two limits are given the same way with the same value. */
export function sameLimit(a: LimitInput, b: LimitInput): boolean {
  const ma = limitMode(a)
  if (ma !== limitMode(b)) return false
  if (ma === 'pct') return a.pct_bp === b.pct_bp
  return (
    parseScaled(a.amount, AMOUNT_SCALE) === parseScaled(b.amount, AMOUNT_SCALE)
  )
}

/** The effective baseline cash of a pool (scaled); `null` before the day's baseline. */
export function effectiveBase(
  pool: Pick<RiskPoolView, 'base_cash' | 'adjustments'>
): bigint | null {
  const base = parseScaled(pool.base_cash, AMOUNT_SCALE)
  if (base === null) return null
  const margin =
    parseScaled(pool.adjustments?.margin ?? '0', AMOUNT_SCALE) ?? 0n
  const funding =
    parseScaled(pool.adjustments?.funding_adj ?? '0', AMOUNT_SCALE) ?? 0n
  const v = base - margin + funding
  return v < 0n ? 0n : v
}

/** The limit of `bp` of a (scaled) base, floored to the currency's minor unit, in minor units. */
export function limitFromPct(base: bigint, bp: number, ccy: string): bigint {
  return floorDiv(base * BigInt(bp), BP * minorUnit(ccy))
}

/** The percentage an amount (minor units) is of a (scaled) base; `null` for a zero base. */
export function pctFromAmount(
  minor: bigint,
  base: bigint,
  ccy: string
): number | null {
  if (base <= 0n) return null
  return Number(roundHalfAway(minor * minorUnit(ccy) * BP, base))
}

/**
 * An amount typed in currency units (`1,234.5`) in minor units; zero is allowed. `null` for a
 * negative amount, more places than the currency has, or other text.
 */
export function parseAmountMinor(text: string, ccy: string): bigint | null {
  const t = text.trim().replace(/[,\s_]/g, '')
  const m = /^\+?(\d+)(?:\.(\d*))?$/.exec(t)
  if (!m) return null
  const frac = m[2] ?? ''
  if (frac.length > minorDp(ccy)) return null
  return BigInt(m[1] + frac.padEnd(minorDp(ccy), '0'))
}

/** What a limit field pair says. */
export type LimitError = 'invalid' | 'negative' | 'pctRange' | 'overCash'

export type LimitCalc = {
  /** Text of the percentage field. */
  pctText: string
  /** Text of the amount field. */
  amountText: string
  /** The limit the fields give; `null` while they hold an error. */
  input: LimitInput | null
  /** The limit as minor units; `null` while unknown (no baseline, or an error). */
  amountMinor: bigint | null
  /** The percentage in basis points; `null` while unknown. */
  pctBp: number | null
  error: LimitError | null
  /** The fields give a limit other than the current one. */
  changed: boolean
}

function formatMinorText(minor: bigint, ccy: string): string {
  return formatDecimal(minorToDecimal(minor, ccy), minorDp(ccy))
}

/**
 * The two linked fields of a pool's limit. Without a draft they show the current limit (`limit`
 * is kunlun-system's amount of it); with one, the drafted field keeps its text and the other shows
 * the converted value of `base` (the effective baseline cash, `null` while it is pending: then an
 * amount is not checked against it).
 */
export function computeLimit(args: {
  draft: FieldDraft<LimitDriver> | null
  current: LimitInput
  limit?: string | null
  base: bigint | null
  ccy: string
}): LimitCalc {
  const { draft, current, base, ccy } = args
  if (!draft) {
    const serverLimit = parseScaled(args.limit, AMOUNT_SCALE)
    let minor: bigint | null = null
    if (serverLimit !== null) minor = floorDiv(serverLimit, minorUnit(ccy))
    else if (limitMode(current) === 'pct' && base !== null)
      minor = limitFromPct(base, current.pct_bp ?? 0, ccy)
    else if (limitMode(current) === 'amount') {
      const a = parseScaled(current.amount, AMOUNT_SCALE)
      if (a !== null) minor = floorDiv(a, minorUnit(ccy))
    }
    const pctBp =
      limitMode(current) === 'pct'
        ? (current.pct_bp ?? null)
        : minor !== null && base !== null
          ? pctFromAmount(minor, base, ccy)
          : null
    return {
      pctText: pctBp === null ? '' : formatPct(pctBp),
      amountText: minor === null ? '' : formatMinorText(minor, ccy),
      input: current,
      amountMinor: minor,
      pctBp,
      error: null,
      changed: false,
    }
  }
  const negative = draft.text.trim().startsWith('-')
  if (draft.driver === 'pct') {
    const bp = parsePct(draft.text)
    const error: LimitError | null = negative
      ? 'negative'
      : bp === null
        ? 'invalid'
        : bp > BP_WHOLE
          ? 'pctRange'
          : null
    if (error || bp === null) {
      return {
        pctText: draft.text,
        amountText: '',
        input: null,
        amountMinor: null,
        pctBp: null,
        error: error ?? 'invalid',
        changed: true,
      }
    }
    const input: LimitInput = { mode: 'pct', pct_bp: bp }
    const minor = base === null ? null : limitFromPct(base, bp, ccy)
    return {
      pctText: draft.text,
      amountText: minor === null ? '' : formatMinorText(minor, ccy),
      input,
      amountMinor: minor,
      pctBp: bp,
      error: null,
      changed: !sameLimit(input, current),
    }
  }
  const minor = parseAmountMinor(draft.text, ccy)
  const error: LimitError | null = negative
    ? 'negative'
    : minor === null
      ? 'invalid'
      : base !== null && minorToScaled(minor, ccy) > base
        ? 'overCash'
        : null
  if (minor === null || error === 'negative' || error === 'invalid') {
    return {
      pctText: '',
      amountText: draft.text,
      input: null,
      amountMinor: null,
      pctBp: null,
      error: error ?? 'invalid',
      changed: true,
    }
  }
  const input: LimitInput = {
    mode: 'amount',
    amount: minorToDecimal(minor, ccy),
  }
  const pctBp = base === null ? null : pctFromAmount(minor, base, ccy)
  return {
    pctText: pctBp === null ? '' : formatPct(pctBp),
    amountText: draft.text,
    input: error ? null : input,
    amountMinor: minor,
    pctBp,
    error,
    changed: !sameLimit(input, current),
  }
}

/** A limit given as an amount or a percentage, for a short text (`50.00%`, `600,000.00`). */
export function formatLimitInput(input: LimitInput, ccy: string): string {
  if (limitMode(input) === 'pct') return `${formatPct(input.pct_bp ?? 0)}%`
  const a = parseScaled(input.amount, AMOUNT_SCALE)
  return a === null ? String(input.amount) : formatScaled(a, ccy)
}

/** Figures of a pool as scaled amounts. */
export type PoolFigures = {
  /** Effective baseline cash. */
  base: bigint | null
  limit: bigint | null
  used: bigint | null
  /** `limit − used`; negative when the limit was lowered below what is used. */
  remaining: bigint | null
  /** The limit as a percentage of the base. */
  pctBp: number | null
}

/** The figures of a pool as kunlun-system reports them. */
export function poolFigures(pool: RiskPoolView): PoolFigures {
  const base = effectiveBase(pool)
  const limit = parseScaled(pool.limit, AMOUNT_SCALE)
  const used = parseScaled(pool.used_est, AMOUNT_SCALE)
  const pctBp =
    limitMode(pool.limit_input) === 'pct'
      ? (pool.limit_input.pct_bp ?? null)
      : limit !== null && base !== null && base > 0n
        ? Number(roundHalfAway(limit * BP, base))
        : null
  return {
    base,
    limit,
    used,
    remaining: limit !== null && used !== null ? limit - used : null,
    pctBp,
  }
}

// ========== Inventory levels ==========

/** Whether a market allows short positions (a negative lower level). */
export function allowsShort(market: Market): boolean {
  return market === 'fx'
}

/**
 * Decimal places of a quantity in the market's display unit: A-shares in lots of 100 shares with
 * two places (a share is 0.01 lot), FX in whole base-currency units.
 */
export function qtyDisplayDp(market: Market): number {
  return market === 'cna' ? 2 : 0
}

/** A quantity (shares, base units) in the market's display unit, grouped. */
export function formatLevelQty(
  qty: bigint | number | null | undefined,
  market: Market
): string {
  if (qty === null || qty === undefined) return '—'
  const dp = qtyDisplayDp(market)
  return formatDecimal(scaledToDecimal(BigInt(qty), dp), dp)
}

/**
 * A quantity typed in the market's display unit (A-shares: lots with at most two decimals; FX:
 * whole units), signed, in shares or base units; `null` for anything else.
 */
export function parseLevelQty(text: string, market: Market): bigint | null {
  const t = text.trim().replace(/[,\s_]/g, '')
  const m = DECIMAL.exec(t)
  if (!m) return null
  const dp = qtyDisplayDp(market)
  const frac = m[3] ?? ''
  if (frac.length > dp) return null
  const v = BigInt(m[2] + frac.padEnd(dp, '0'))
  if (v > MAX_SAFE) return null
  return m[1] === '-' ? -v : v
}

/** Whether a symbol has the shape of the market: six digits (A-shares), six capitals (FX). */
export function isLevelSymbol(market: Market, symbol: string): boolean {
  return market === 'cna'
    ? /^\d{6}$/.test(symbol)
    : market === 'fx'
      ? /^[A-Z]{6}$/.test(symbol)
      : false
}

/** A symbol as typed, trimmed (and upper-cased for FX). */
export function normalizeSymbol(market: Market, text: string): string {
  const s = text.trim()
  return market === 'fx' ? s.toUpperCase() : s
}

/** The base currency of an FX pair (the unit of its quantities). */
export function fxBaseCcy(symbol: string): string {
  return symbol.slice(0, 3)
}

/** No level on a side, as it is sent: a quantity of 0. */
export const NO_LEVEL: LevelBound = { qty: 0 }

/** Whether a level sets none on its side: it is given as 0 (a quantity of 0 or 0 %). */
export function isNoLevel(b: LevelBound | null | undefined): boolean {
  return !!b && (b.qty ?? b.pct_bp) === 0
}

/** The default level of a side. */
export function defaultBound(side: Side): LevelBound {
  return { pct_bp: side === 'lower' ? DEFAULT_LOWER_BP : DEFAULT_UPPER_BP }
}

/** Whether a level is the side's default (−50 % / +50 %). */
export function isDefaultBound(side: Side, b: LevelBound): boolean {
  return b.qty === undefined && b.pct_bp === defaultBound(side).pct_bp
}

/** Whether two levels are given the same way with the same value. */
export function sameBound(a: LevelBound, b: LevelBound): boolean {
  return a.pct_bp === b.pct_bp && a.qty === b.qty
}

/**
 * The level of a percentage of the absolute baseline position: the lower one rounds up, the upper
 * one down (the band is the narrower one).
 */
export function boundFromPct(base: bigint, bp: number, side: Side): bigint {
  const n = abs(base) * BigInt(bp)
  return base + (side === 'lower' ? ceilDiv(n, BP) : floorDiv(n, BP))
}

/** The percentage of the absolute baseline position a level is off it; `null` for a zero base. */
export function pctFromBound(base: bigint, qty: bigint): number | null {
  if (base === 0n) return null
  return Number(roundHalfAway((qty - base) * BP, abs(base)))
}

/**
 * The quantity of a level; `null` for a percentage while the baseline is pending, and for a side
 * without a level.
 */
export function boundQty(
  b: LevelBound,
  base: bigint | null,
  side: Side
): bigint | null {
  if (isNoLevel(b)) return null
  if (b.qty !== undefined) return BigInt(b.qty)
  if (base === null) return null
  return boundFromPct(base, b.pct_bp ?? 0, side)
}

export type BoundError = 'invalid' | 'pctZeroBase'

export type BoundCalc = {
  pctText: string
  qtyText: string
  /** The level the fields give; `null` while they hold an error. */
  input: LevelBound | null
  /** The level as a quantity; `null` while unknown and without a level. */
  qty: bigint | null
  /** No level on this side: the field is empty or 0. */
  open: boolean
  error: BoundError | null
  changed: boolean
  /** The baseline position is zero: only a quantity can be given. */
  pctDisabled: boolean
}

/**
 * The two linked fields of one side of a symbol's levels. Without a draft they show the current
 * level (`serverQty` is kunlun-system's quantity of it); with one, the drafted field keeps its text
 * and the other shows the converted value of `base` (the baseline position, `null` while pending).
 * A field left empty or given 0 (0 %) sets no level on the side: both fields are then empty.
 */
export function computeBound(args: {
  side: Side
  draft: FieldDraft<BoundDriver> | null
  current: LevelBound
  serverQty?: number | null
  base: bigint | null
  market: Market
}): BoundCalc {
  const { side, draft, current, base, market } = args
  const pctDisabled = base === 0n
  const pctOf = (qty: bigint | null): string => {
    if (qty === null || base === null || base === 0n) return ''
    return formatPct(pctFromBound(base, qty), true)
  }
  if (!draft) {
    if (isNoLevel(current)) {
      return {
        pctText: '',
        qtyText: '',
        input: current,
        qty: null,
        open: true,
        error: null,
        changed: false,
        pctDisabled,
      }
    }
    const qty =
      args.serverQty !== null && args.serverQty !== undefined
        ? BigInt(args.serverQty)
        : boundQty(current, base, side)
    const pctText =
      current.pct_bp !== undefined
        ? pctDisabled
          ? ''
          : formatPct(current.pct_bp, true)
        : pctOf(qty)
    return {
      pctText,
      qtyText: qty === null ? '' : formatLevelQty(qty, market),
      input: current,
      qty,
      open: false,
      error: null,
      changed: false,
      pctDisabled,
    }
  }
  const typed = draft.text.trim()
  const zero =
    typed === '' ||
    (draft.driver === 'pct'
      ? parsePct(typed, true) === 0
      : parseLevelQty(typed, market) === 0n)
  if (zero) {
    return {
      pctText: draft.driver === 'pct' ? draft.text : '',
      qtyText: draft.driver === 'qty' ? draft.text : '',
      input: NO_LEVEL,
      qty: null,
      open: true,
      error: null,
      changed: !isNoLevel(current),
      pctDisabled,
    }
  }
  if (draft.driver === 'pct') {
    const bp = parsePct(draft.text, true)
    if (pctDisabled || bp === null) {
      return {
        pctText: draft.text,
        qtyText: '',
        input: null,
        qty: null,
        open: false,
        error: pctDisabled ? 'pctZeroBase' : 'invalid',
        changed: true,
        pctDisabled,
      }
    }
    const input: LevelBound = { pct_bp: bp }
    const qty = base === null ? null : boundFromPct(base, bp, side)
    return {
      pctText: draft.text,
      qtyText: qty === null ? '' : formatLevelQty(qty, market),
      input,
      qty,
      open: false,
      error: null,
      changed: !sameBound(input, current),
      pctDisabled,
    }
  }
  const qty = parseLevelQty(draft.text, market)
  if (qty === null) {
    return {
      pctText: '',
      qtyText: draft.text,
      input: null,
      qty: null,
      open: false,
      error: 'invalid',
      changed: true,
      pctDisabled,
    }
  }
  const input: LevelBound = { qty: Number(qty) }
  return {
    pctText: pctOf(qty),
    qtyText: draft.text,
    input,
    qty,
    open: false,
    error: null,
    changed: !sameBound(input, current),
    pctDisabled,
  }
}

export type LevelError = BoundError | 'negative' | 'lowerAboveUpper'

export type LevelCheck = {
  lower: LevelError | null
  upper: LevelError | null
  /** An error of the pair (`lowerAboveUpper`). */
  row: LevelError | null
}

/**
 * The errors of a symbol's two levels: each field, no negative level where short is not allowed,
 * lower not above upper; a side without a level has none of them.
 */
export function checkLevels(
  lower: BoundCalc,
  upper: BoundCalc,
  market: Market
): LevelCheck {
  const neg = (c: BoundCalc): LevelError | null =>
    c.error ??
    (!allowsShort(market) && c.qty !== null && c.qty < 0n ? 'negative' : null)
  const l = neg(lower)
  const u = neg(upper)
  const row =
    !l &&
    !u &&
    lower.qty !== null &&
    upper.qty !== null &&
    lower.qty > upper.qty
      ? 'lowerAboveUpper'
      : null
  return { lower: l, upper: u, row }
}

/** Whether a check has any error. */
export function hasLevelError(c: LevelCheck): boolean {
  return !!(c.lower || c.upper || c.row)
}

/**
 * The row `risk.set_levels` gets for a symbol, or `null` when neither side changed. The row holds
 * the symbol's whole setting: a changed side as given, an unchanged one as it is unless it is the
 * default (a side left out keeps the default), so the row means the same whether the server reads
 * it as a replacement or as a change of the sides it names.
 */
export function levelRowToSend(
  symbol: string,
  lower: BoundCalc,
  upper: BoundCalc
): LevelRow | null {
  if (!lower.changed && !upper.changed) return null
  if (!lower.input || !upper.input) return null
  const row: LevelRow = { symbol }
  if (lower.changed || !isDefaultBound('lower', lower.input))
    row.lower = lower.input
  if (upper.changed || !isDefaultBound('upper', upper.input))
    row.upper = upper.input
  return row
}

/** A level as a short text (`-20.00%`, `1,000.00`), or `none` for a side without a level. */
export function formatBound(b: LevelBound, market: Market, none = '—'): string {
  if (isNoLevel(b)) return none
  return b.qty !== undefined
    ? formatLevelQty(b.qty, market)
    : `${formatPct(b.pct_bp ?? 0, true)}%`
}

/** What a symbol can still buy and sell inside its levels (`max(0, upper − now)`, `max(0, now − lower)`). */
export function headroom(
  qtyNow: bigint | null,
  lower: bigint | null,
  upper: bigint | null
): { buy: bigint | null; sell: bigint | null } {
  const max0 = (v: bigint) => (v < 0n ? 0n : v)
  return {
    buy: qtyNow !== null && upper !== null ? max0(upper - qtyNow) : null,
    sell: qtyNow !== null && lower !== null ? max0(qtyNow - lower) : null,
  }
}

/** What a symbol can still buy or sell: a quantity, unknown (`null`), or without a limit. */
export type Room = bigint | null | 'none'

/**
 * What a symbol can still buy and sell inside the levels of its two sides: `'none'` without a
 * level on that side, except that an A-share position without a lower level can be sold to zero.
 */
export function roomOf(
  qtyNow: bigint | null,
  lower: BoundCalc,
  upper: BoundCalc,
  market: Market
): { buy: Room; sell: Room } {
  const floor = lower.open ? (allowsShort(market) ? null : 0n) : lower.qty
  const h = headroom(qtyNow, floor, upper.qty)
  return {
    buy: upper.open ? 'none' : h.buy,
    sell: lower.open && allowsShort(market) ? 'none' : h.sell,
  }
}

/** A row of a levels table for ordering. */
export type OrderedLevel = {
  symbol: string
  /** Position now (or at the baseline). */
  qty: bigint | null
  /** Market value (scaled), when known. */
  value?: bigint | null
}

/**
 * The order of the levels table: symbols with a position first, by market value from the largest
 * (by absolute position while a value is unknown), then the others by symbol.
 */
export function compareLevels(a: OrderedLevel, b: OrderedLevel): number {
  const held = (r: OrderedLevel) => r.qty !== null && r.qty !== 0n
  if (held(a) !== held(b)) return held(a) ? -1 : 1
  if (held(a)) {
    const va = a.value !== null && a.value !== undefined ? abs(a.value) : null
    const vb = b.value !== null && b.value !== undefined ? abs(b.value) : null
    if (va !== null && vb !== null && va !== vb) return va > vb ? -1 : 1
    if ((va === null) !== (vb === null)) return va !== null ? -1 : 1
    const qa = abs(a.qty ?? 0n)
    const qb = abs(b.qty ?? 0n)
    if (qa !== qb) return qa > qb ? -1 : 1
  }
  return a.symbol < b.symbol ? -1 : a.symbol > b.symbol ? 1 : 0
}

/** The key of a symbol of a market in maps of the levels tables. */
export function levelKey(market: string, symbol: string): string {
  return `${market}|${symbol}`
}

/** Market values (scaled) of PnL symbol rows by {@link levelKey}; rows without a value are left out. */
export function marketValues(
  rows:
    | { market: string; market_value?: string | null; symbol?: unknown }[]
    | undefined
): Map<string, bigint> {
  const out = new Map<string, bigint>()
  for (const r of rows ?? []) {
    if (typeof r.symbol !== 'string') continue
    const v = parseScaled(r.market_value, AMOUNT_SCALE)
    if (v !== null) out.set(levelKey(r.market, r.symbol), v)
  }
  return out
}

// ========== List and history ==========

/** One line of the risk list: an account with one of its pools. */
export type RiskListLine = {
  summary: RiskSummary
  /** `null` for an account without a pool. */
  pool: RiskPoolView | null
  /** The account's first line. */
  first: boolean
}

/** The lines of the risk list: one per account and currency (only `ccy` when given). */
export function riskListLines(
  items: RiskSummary[],
  ccy?: string
): RiskListLine[] {
  return items.flatMap((summary): RiskListLine[] => {
    const pools = ccy
      ? summary.pools.filter((p) => p.ccy === ccy)
      : summary.pools
    if (pools.length === 0) return [{ summary, pool: null, first: true }]
    return pools.map((pool, i) => ({ summary, pool, first: i === 0 }))
  })
}

/** Whether an event state is a limit state. */
export function isLimitState(v: unknown): v is RiskLimitState {
  return !!v && typeof v === 'object' && ('pct_bp' in v || 'amount' in v)
}

/** Whether an event state is an inventory level state. */
export function isLevelState(v: unknown): v is RiskLevelState {
  return !!v && typeof v === 'object' && 'lower_input' in v
}

/** A line of the history: a recorded event, or the day's baseline. */
export type HistoryItem =
  | { kind: 'event'; row: RiskEventRow }
  | { kind: 'baseline'; day: string; synced_us: number }

/**
 * The history with the day's baseline among the events (newest first) when kunlun-system has
 * not recorded it itself. While more pages may follow (`complete` false) a baseline older than
 * every loaded row waits for them.
 */
export function withBaselineRow(
  rows: RiskEventRow[],
  baseline: { day?: string | null; synced_us?: number | null } | null,
  complete: boolean
): HistoryItem[] {
  const items: HistoryItem[] = rows.map((row) => ({ kind: 'event', row }))
  const day = baseline?.day
  const synced = baseline?.synced_us
  if (!day || !synced) return items
  if (rows.some((r) => r.op === RISK_OP_BASELINE && r.day === day)) return items
  const marker: HistoryItem = { kind: 'baseline', day, synced_us: synced }
  const at = rows.findIndex((r) => r.created_us < synced)
  if (at === -1) return complete ? [...items, marker] : items
  return [...items.slice(0, at), marker, ...items.slice(at)]
}
