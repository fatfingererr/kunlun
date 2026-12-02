import { useT } from '@/i18n/provider'
import type {
  AccountStatus,
  FundStatus,
  StoreMode,
  TransferState,
  UserStatus,
} from '@/lib/types'
import { cn } from '@/lib/utils'
import { Badge } from '@/components/ui/badge'

const TONE = {
  ok: 'border-emerald-500/40 bg-emerald-500/10 text-emerald-700 dark:text-emerald-300',
  warn: 'border-amber-500/40 bg-amber-500/10 text-amber-700 dark:text-amber-300',
  bad: 'border-red-500/40 bg-red-500/10 text-red-700 dark:text-red-300',
  muted: 'border-border bg-muted text-muted-foreground',
  info: 'border-sky-500/40 bg-sky-500/10 text-sky-700 dark:text-sky-300',
} as const

export type Tone = keyof typeof TONE

export function ToneBadge({
  tone,
  children,
  className,
}: {
  tone: Tone
  children: React.ReactNode
  className?: string
}) {
  return (
    <Badge variant='outline' className={cn(TONE[tone], className)}>
      {children}
    </Badge>
  )
}

export function StatusBadge({
  status,
}: {
  status: AccountStatus | UserStatus | FundStatus
}) {
  const { t } = useT()
  const tone: Tone =
    status === 'active'
      ? 'ok'
      : status === 'suspended'
        ? 'warn'
        : status === 'closed'
          ? 'muted'
          : 'bad'
  return <ToneBadge tone={tone}>{t(`status.${status}`)}</ToneBadge>
}

export function TransferStateBadge({ state }: { state: TransferState }) {
  const { t } = useT()
  const tone: Tone =
    state === 'effective'
      ? 'ok'
      : state === 'pending' || state === 'requested'
        ? 'info'
        : state === 'partial'
          ? 'warn'
          : state === 'rejected'
            ? 'bad'
            : 'muted'
  return <ToneBadge tone={tone}>{t(`transfers.state.${state}`)}</ToneBadge>
}

function storeModeTone(mode: StoreMode | undefined | null): Tone {
  switch (mode) {
    case 'normal':
      return 'ok'
    case 'data_starting':
    case 'in_doubt':
      return 'warn'
    case undefined:
    case null:
      return 'muted'
    default:
      return 'bad'
  }
}

export function StoreModeBadge({
  mode,
}: {
  mode: StoreMode | undefined | null
}) {
  const { t } = useT()
  if (!mode) return null
  return <ToneBadge tone={storeModeTone(mode)}>{t(`mode.${mode}`)}</ToneBadge>
}
