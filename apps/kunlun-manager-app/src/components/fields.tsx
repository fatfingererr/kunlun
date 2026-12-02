import { useT } from '@/i18n/provider'
import { fundLabel } from '@/lib/fund-name'
import { cn } from '@/lib/utils'
import { useFunds } from '@/hooks/use-funds'
import { useViewer } from '@/hooks/use-viewer'
import { Label } from '@/components/ui/label'
import {
  Select,
  SelectContent,
  SelectItem,
  SelectTrigger,
  SelectValue,
} from '@/components/ui/select'

/** A labelled form row. */
export function Field({
  label,
  hint,
  error,
  children,
  className,
  center,
}: {
  label: React.ReactNode
  hint?: React.ReactNode
  error?: React.ReactNode
  children: React.ReactNode
  className?: string
  /** Centers the label (and the hint) above the control. */
  center?: boolean
}) {
  return (
    <div className={cn('grid gap-1.5', center && 'text-center', className)}>
      <Label className={cn(center && 'justify-center')}>{label}</Label>
      {children}
      {error ? (
        <p className='text-sm text-destructive'>{error}</p>
      ) : hint ? (
        <p className='text-xs text-muted-foreground'>{hint}</p>
      ) : null}
    </div>
  )
}

/** A select with fixed options; `''` is "all" when `allLabel` is given. */
export function OptionSelect({
  value,
  onChange,
  options,
  allLabel,
  placeholder,
  className,
  disabled,
}: {
  value: string
  onChange: (v: string) => void
  options: { value: string; label: string }[]
  allLabel?: string
  placeholder?: string
  className?: string
  disabled?: boolean
}) {
  const ALL = '__all__'
  return (
    <Select
      value={value === '' && allLabel ? ALL : value}
      onValueChange={(v) => onChange(v === ALL ? '' : v)}
      disabled={disabled}
    >
      <SelectTrigger className={cn('h-9 min-w-36', className)}>
        <SelectValue placeholder={placeholder} />
      </SelectTrigger>
      <SelectContent>
        {allLabel ? <SelectItem value={ALL}>{allLabel}</SelectItem> : null}
        {options.map((o) => (
          <SelectItem key={o.value} value={o.value}>
            {o.label}
          </SelectItem>
        ))}
      </SelectContent>
    </Select>
  )
}

/**
 * A fund select over the funds the session sees. As a filter (`allowAll`) it is left out for a
 * manager of one fund: "all" is that fund already.
 */
export function FundSelect({
  value,
  onChange,
  allowAll,
  className,
  disabled,
}: {
  value: string
  onChange: (v: string) => void
  allowAll?: boolean
  className?: string
  disabled?: boolean
}) {
  const { t } = useT()
  const { funds } = useFunds()
  const { soleFund } = useViewer()
  if (allowAll && soleFund) return null
  return (
    <OptionSelect
      value={value}
      onChange={onChange}
      allLabel={allowAll ? t('common.all') : undefined}
      placeholder={t('common.fund')}
      options={funds.map((b) => ({
        value: b.code,
        label: fundLabel(b.code, b.name),
      }))}
      className={className}
      disabled={disabled}
    />
  )
}

/** Labelled values in two columns. */
export function KeyValues({
  items,
  className,
  valueClassName,
}: {
  items: [React.ReactNode, React.ReactNode][]
  className?: string
  /** Classes of every value, such as `text-end` for a column of amounts. */
  valueClassName?: string
}) {
  return (
    <dl
      className={cn(
        'grid grid-cols-[max-content_1fr] gap-x-6 gap-y-1.5 text-sm',
        className
      )}
    >
      {items.map(([k, v], i) => (
        <div key={i} className='contents'>
          <dt className='text-muted-foreground'>{k}</dt>
          <dd className={cn('min-w-0 break-words', valueClassName)}>
            {v ?? '—'}
          </dd>
        </div>
      ))}
    </dl>
  )
}

/** JSON shown as text (audit before/after, details). */
export function JsonBlock({ value }: { value: unknown }) {
  if (value === null || value === undefined) return <span>—</span>
  return (
    <pre className='max-h-80 overflow-auto rounded-md bg-muted p-3 font-mono text-xs leading-relaxed'>
      {JSON.stringify(value, null, 2)}
    </pre>
  )
}
