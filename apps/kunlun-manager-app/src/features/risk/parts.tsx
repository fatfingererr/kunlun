import { TriangleAlert } from 'lucide-react'
import { useT } from '@/i18n/provider'
import { errorCode } from '@/lib/errors'
import { formatScaled } from '@/lib/risk'
import type { RiskMode, SettingSource } from '@/lib/types'
import { cn } from '@/lib/utils'
import { Alert, AlertDescription } from '@/components/ui/alert'
import { Button } from '@/components/ui/button'
import {
  Tooltip,
  TooltipContent,
  TooltipTrigger,
} from '@/components/ui/tooltip'
import { ToneBadge } from '@/components/badges'
import { ErrorAlert } from '@/components/error-alert'

/** A scaled amount with the currency's places; a negative one in red when `warnNegative`. */
export function Figure({
  value,
  ccy,
  warnNegative,
  className,
}: {
  value: bigint | null | undefined
  ccy: string
  warnNegative?: boolean
  className?: string
}) {
  return (
    <span
      className={cn(
        'font-mono tabular-nums',
        warnNegative &&
          value !== null &&
          value !== undefined &&
          value < 0n &&
          'text-red-600 dark:text-red-400',
        className
      )}
    >
      {formatScaled(value, ccy)}
    </span>
  )
}

/** A labelled figure of a card; hovering it shows `hint`. */
export function Stat({
  label,
  hint,
  children,
}: {
  label: React.ReactNode
  hint?: React.ReactNode
  children: React.ReactNode
}) {
  const body = <div className='text-lg font-semibold'>{children}</div>
  return (
    <div className='min-w-0 space-y-0.5'>
      <div className='text-xs text-muted-foreground'>{label}</div>
      {hint ? (
        <Tooltip>
          <TooltipTrigger asChild>
            <div className='w-fit cursor-default underline decoration-muted-foreground/50 decoration-dotted underline-offset-4'>
              {body}
            </div>
          </TooltipTrigger>
          <TooltipContent className='max-w-sm text-start'>
            {hint}
          </TooltipContent>
        </Tooltip>
      ) : (
        body
      )}
    </div>
  )
}

/** `默认` / `已调整`: whether a limit or a level is the default or set by a manager. */
export function SourceBadge({ source }: { source: SettingSource }) {
  const { t } = useT()
  return source === 'manager' ? (
    <ToneBadge tone='info'>{t('risk.adjusted')}</ToneBadge>
  ) : (
    <ToneBadge tone='muted'>{t('risk.default')}</ToneBadge>
  )
}

/** The day's baseline has not been synced yet. */
export function PendingSyncBadge() {
  const { t } = useT()
  return <ToneBadge tone='warn'>{t('risk.pendingSync')}</ToneBadge>
}

/** The settings changed elsewhere while an edit was open: the versions and a reload button. */
export function StaleAlert({
  from,
  to,
  onReload,
}: {
  from: number
  to: number
  onReload: () => void
}) {
  const { t } = useT()
  return (
    <Alert>
      <TriangleAlert />
      <AlertDescription className='flex flex-wrap items-center gap-2'>
        <span>{t('risk.stale', { from, to })}</span>
        <Button variant='outline' size='sm' onClick={onReload}>
          {t('risk.reload')}
        </Button>
      </AlertDescription>
    </Alert>
  )
}

/** The error of a write; a stale version (E4103) comes with a reload button. */
export function WriteError({
  error,
  onReload,
}: {
  error: unknown
  onReload: () => void
}) {
  const { t } = useT()
  if (!error) return null
  return (
    <div className='space-y-2'>
      <ErrorAlert error={error} />
      {errorCode(error) === 4103 ? (
        <Button variant='outline' size='sm' onClick={onReload}>
          {t('risk.reload')}
        </Button>
      ) : null}
    </div>
  )
}

/** A market the account service does not track (`未启用`) or only observes (`试运行`). */
export function MarketModeBadge({
  off,
  mode,
  className,
}: {
  off: boolean
  mode?: RiskMode | null
  className?: string
}) {
  const { t } = useT()
  if (off)
    return (
      <ToneBadge tone='warn' className={className}>
        {t('risk.off')}
      </ToneBadge>
    )
  if (mode === 'shadow')
    return (
      <ToneBadge tone='info' className={className}>
        {t('risk.shadow')}
      </ToneBadge>
    )
  return null
}
