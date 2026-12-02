import { decimalSign, formatAmount, formatMinor, formatQty } from '@/lib/money'
import type { Asset } from '@/lib/types'
import { cn } from '@/lib/utils'

/** A bank or transfer amount in minor units, shown in currency units with its currency. */
export function Money({
  minor,
  ccy,
  className,
}: {
  minor: number | null | undefined
  ccy: string
  className?: string
}) {
  return (
    <span className={cn('font-mono tabular-nums', className)}>
      {formatMinor(minor, ccy)}
      <span className='ms-1 text-xs text-muted-foreground'>{ccy}</span>
    </span>
  )
}

/**
 * A PnL or position cash figure (decimal string), coloured by its sign as the trading app colours
 * prices: a gain red, a loss green (the A-share convention).
 */
export function Amount({
  value,
  ccy,
  signed = true,
  className,
}: {
  value: string | null | undefined
  ccy: string
  signed?: boolean
  className?: string
}) {
  return (
    <Figure
      text={formatAmount(value, ccy)}
      sign={signed ? decimalSign(value) : 0}
      className={className}
    />
  )
}

/**
 * A figure already formatted (a percentage, a ratio) in the font of amounts, coloured as
 * {@link Amount} colours a PnL figure: `sign` 1 red, -1 green, 0 the default colour.
 */
export function Figure({
  text,
  sign = 0,
  className,
}: {
  text: string
  sign?: number
  className?: string
}) {
  return (
    <span
      className={cn(
        'font-mono tabular-nums',
        sign > 0 && 'text-red-600 dark:text-red-400',
        sign < 0 && 'text-green-600 dark:text-green-400',
        className
      )}
    >
      {text}
    </span>
  )
}

/** A cash amount or a share quantity of a record, whichever its asset uses. */
export function Quantity({
  asset,
  minor,
  qty,
}: {
  asset: Asset
  minor?: number | null
  qty?: number | null
}) {
  if (asset.asset_kind === 'cash') {
    return minor == null ? (
      <span>—</span>
    ) : (
      <Money minor={minor} ccy={asset.ccy} />
    )
  }
  return (
    <span className='font-mono tabular-nums'>
      {qty == null ? '—' : formatQty(qty)}
    </span>
  )
}
