import { useState } from 'react'
import { toast } from 'sonner'
import { useT } from '@/i18n/provider'
import { fundNameOk } from '@/lib/fund-name'
import type { FundView } from '@/lib/types'
import { useManagerMutation } from '@/hooks/use-manager'
import { Button } from '@/components/ui/button'
import {
  Dialog,
  DialogContent,
  DialogDescription,
  DialogFooter,
  DialogHeader,
  DialogTitle,
} from '@/components/ui/dialog'
import { ErrorAlert } from '@/components/error-alert'
import { SubmitButton } from '@/components/submit-button'
import { FundNameField } from './fund-name-field'

/**
 * Renames a fund (`fund.update` with `name` only): an admin for any fund, a manager for the
 * funds assigned to it.
 */
export function FundRenameDialog({
  fund,
  onOpenChange,
}: {
  fund: FundView | null
  onOpenChange: (o: boolean) => void
}) {
  const { t } = useT()
  const [name, setName] = useState(fund?.name ?? '')
  const m = useManagerMutation<FundView>('fund.update', {
    onSuccess: (a) => {
      toast.success(
        t('funds.renamed', { code: a.result.code, name: a.result.name })
      )
      onOpenChange(false)
    },
  })
  if (!fund) return null
  const next = name.trim()
  return (
    <Dialog open onOpenChange={(o) => !m.isPending && onOpenChange(o)}>
      <DialogContent className='sm:max-w-md'>
        <DialogHeader>
          <DialogTitle>
            {t('funds.renameTitle', { code: fund.code })}
          </DialogTitle>
          <DialogDescription>{t('funds.renameDesc')}</DialogDescription>
        </DialogHeader>
        <div className='grid gap-3'>
          <FundNameField value={name} onChange={setName} autoFocus />
          {m.error ? <ErrorAlert error={m.error} /> : null}
        </div>
        <DialogFooter>
          <Button
            variant='ghost'
            onClick={() => onOpenChange(false)}
            disabled={m.isPending}
          >
            {t('common.cancel')}
          </Button>
          <SubmitButton
            pending={m.isPending}
            entry={m.entry}
            disabled={!fundNameOk(name) || next === fund.name}
            onClick={() =>
              m.mutate({ code: fund.code, version: fund.version, name: next })
            }
          >
            {t('common.save')}
          </SubmitButton>
        </DialogFooter>
      </DialogContent>
    </Dialog>
  )
}
