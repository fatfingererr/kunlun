import { useT } from '@/i18n/provider'
import {
  MAX_FUND_NAME_WIDTH,
  displayWidth,
  fundNameProblem,
} from '@/lib/fund-name'
import { cn } from '@/lib/utils'
import { Input } from '@/components/ui/input'
import { Field } from '@/components/fields'

/**
 * The fund name input with its width counter: Chinese characters count two columns, so the
 * counter reads `n/24` and turns red past the limit.
 */
export function FundNameField({
  value,
  onChange,
  autoFocus,
}: {
  value: string
  onChange: (v: string) => void
  autoFocus?: boolean
}) {
  const { t } = useT()
  const trimmed = value.trim()
  const width = displayWidth(trimmed)
  const problem = value === '' ? null : fundNameProblem(trimmed)
  return (
    <Field
      label={t('common.name')}
      error={problem ? t(`funds.name.${problem}`) : undefined}
      hint={t('funds.name.hint')}
    >
      <div className='relative'>
        <Input
          value={value}
          onChange={(e) => onChange(e.target.value)}
          autoFocus={autoFocus}
          className='pe-16'
        />
        <span
          className={cn(
            'pointer-events-none absolute end-3 top-1/2 -translate-y-1/2 text-xs tabular-nums',
            width > MAX_FUND_NAME_WIDTH
              ? 'text-destructive'
              : 'text-muted-foreground'
          )}
        >
          {width}/{MAX_FUND_NAME_WIDTH}
        </span>
      </div>
    </Field>
  )
}
