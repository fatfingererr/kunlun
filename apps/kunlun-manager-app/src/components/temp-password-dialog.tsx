import { useState } from 'react'
import { Copy } from 'lucide-react'
import { useT } from '@/i18n/provider'
import { Button } from '@/components/ui/button'
import {
  Dialog,
  DialogContent,
  DialogDescription,
  DialogFooter,
  DialogHeader,
  DialogTitle,
} from '@/components/ui/dialog'

export type TempPassword = { who: string; password: string }

/**
 * Shows a one-time password kunlun-system generated. It exists only in this answer (it is not
 * kept in the retry queue, the audit trail or the log), so the dialog is the only place to read it.
 */
export function TempPasswordDialog({
  value,
  onClose,
}: {
  value: TempPassword | null
  onClose: () => void
}) {
  const { t } = useT()
  const [copied, setCopied] = useState(false)
  return (
    <Dialog
      open={!!value}
      onOpenChange={(o) => {
        if (!o) {
          setCopied(false)
          onClose()
        }
      }}
    >
      <DialogContent className='sm:max-w-md'>
        <DialogHeader>
          <DialogTitle>{t('tempPw.title')}</DialogTitle>
          <DialogDescription>
            {t('tempPw.desc', { who: value?.who ?? '' })}
          </DialogDescription>
        </DialogHeader>
        <div className='flex items-center gap-2'>
          <code className='flex-1 rounded-md bg-muted px-3 py-2 font-mono text-lg tracking-wider select-all'>
            {value?.password}
          </code>
          <Button
            variant='outline'
            size='icon'
            aria-label={t('common.copy')}
            onClick={() => {
              if (value) {
                void navigator.clipboard
                  ?.writeText(value.password)
                  .then(() => setCopied(true))
              }
            }}
          >
            <Copy />
          </Button>
        </div>
        {copied ? (
          <p className='text-sm text-muted-foreground'>{t('common.copied')}</p>
        ) : null}
        <DialogFooter>
          <Button onClick={onClose}>{t('common.close')}</Button>
        </DialogFooter>
      </DialogContent>
    </Dialog>
  )
}
