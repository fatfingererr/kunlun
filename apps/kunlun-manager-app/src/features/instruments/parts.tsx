import { useT } from '@/i18n/provider'
import {
  boardName,
  dayTone,
  flagNames,
  instrumentLabel,
  instrumentText,
  isWarningFlag,
  statusName,
  todayTone,
  type TodayStatus,
} from '@/lib/instruments'
import type { InstrumentDayStatus, InstrumentView } from '@/lib/types'
import { cn } from '@/lib/utils'
import { useInstruments } from '@/hooks/use-instruments'
import { ToneBadge } from '@/components/badges'

const BADGE = 'px-1.5 py-0 text-[11px]'

/** `已就绪` / `更新中` / `更新失败` / `非交易日`: the state of a stored day. */
export function DayStatusBadge({ status }: { status: InstrumentDayStatus }) {
  const { lang } = useT()
  return (
    <ToneBadge tone={dayTone(status)}>
      {instrumentText(lang, 'dayStatus', status)}
    </ToneBadge>
  )
}

/** `当日已更新` / `当日未更新` / …: today's master. */
export function TodayBadge({ status }: { status: TodayStatus }) {
  const { lang } = useT()
  return (
    <ToneBadge tone={todayTone(status)}>
      {instrumentText(lang, 'today', status)}
    </ToneBadge>
  )
}

/**
 * The state (when not trading normally, unless `withStatus` is off) and the flags of an
 * instrument as small badges: ST, *ST and the delisting period as warnings, the others muted.
 * Inline elements only, so it fits in a line of text.
 */
export function InstrumentBadges({
  item,
  withStatus = true,
  className,
}: {
  item: InstrumentView
  withStatus?: boolean
  className?: string
}) {
  const { lang } = useT()
  const status = withStatus ? statusName(item.status) : null
  const flags = flagNames(item.flags)
  if ((!status || status === 'normal') && flags.length === 0) return null
  return (
    <span className={cn('inline-flex flex-wrap gap-1', className)}>
      {status && status !== 'normal' ? (
        <ToneBadge
          tone={status === 'suspended' ? 'warn' : 'info'}
          className={BADGE}
        >
          {instrumentText(lang, 'status', status)}
        </ToneBadge>
      ) : null}
      {flags.map((f) => (
        <ToneBadge
          key={f}
          tone={isWarningFlag(f) ? 'bad' : 'muted'}
          className={BADGE}
        >
          {instrumentText(lang, 'flag', f)}
        </ToneBadge>
      ))}
    </span>
  )
}

/**
 * What the instrument master says about a code typed in a code field: `贵州茅台 (600519) ·
 * 上证主板` with its state and flags, or `商品档中没有此代码`. Nothing for an incomplete code,
 * another market, or while the master is not loaded. Inline elements only, so it fits in a
 * field's hint line.
 */
export function InstrumentHint({
  symbol,
  market = 'cna',
  className,
}: {
  symbol: string
  market?: string
  className?: string
}) {
  const { t, lang } = useT()
  const { master, find } = useInstruments()
  if (market !== 'cna' || !/^\d{6}$/.test(symbol) || !master) return null
  const item = find(symbol)
  if (!item) {
    return (
      <span
        className={cn('text-xs text-amber-600 dark:text-amber-400', className)}
      >
        {t('instrument.notInMaster')}
      </span>
    )
  }
  return (
    <span
      className={cn(
        'inline-flex flex-wrap items-center gap-x-1.5 gap-y-1 text-xs text-muted-foreground',
        className
      )}
    >
      <span>
        {instrumentLabel(item.symbol, item.name)} ·{' '}
        {instrumentText(lang, 'board', boardName(item.board))}
      </span>
      <InstrumentBadges item={item} />
    </span>
  )
}
