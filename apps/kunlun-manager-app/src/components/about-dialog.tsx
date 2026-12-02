import { useT } from '@/i18n/provider'
import { useSession } from '@/stores/session'
import { COPYRIGHT, DISCLAIMER_POINTS } from '@/lib/about'
import { Button } from '@/components/ui/button'
import {
  Dialog,
  DialogContent,
  DialogDescription,
  DialogFooter,
  DialogHeader,
  DialogTitle,
} from '@/components/ui/dialog'

/**
 * The About dialog's contents: the App's name and version, the copyright notice, the licenses and
 * the whole disclaimer, its points numbered. `version` is left out when unknown (outside the shell).
 */
export function AboutContent({ version }: { version: string | null }) {
  const { t } = useT()
  return (
    <div className='space-y-4 text-sm'>
      <div className='space-y-1'>
        <p className='font-medium'>{t('app.name')}</p>
        {version ? (
          <p className='text-muted-foreground'>
            {t('about.version', { version })}
          </p>
        ) : null}
        <p>{COPYRIGHT}</p>
        <p>{t('about.license')}</p>
        <p className='text-xs text-muted-foreground'>{t('about.thirdParty')}</p>
      </div>
      <section aria-labelledby='about-disclaimer'>
        <h3 id='about-disclaimer' className='mb-1 font-medium'>
          {t('about.disclaimer')}
        </h3>
        <ol className='list-decimal space-y-1 ps-5 text-xs text-muted-foreground'>
          {DISCLAIMER_POINTS.map((k) => (
            <li key={k}>{t(k)}</li>
          ))}
        </ol>
      </section>
    </div>
  )
}

/** The About dialog, opened from the sign-in screen and from the user menu of the sidebar. */
export function AboutDialog({
  open,
  onOpenChange,
}: {
  open: boolean
  onOpenChange: (open: boolean) => void
}) {
  const { t } = useT()
  const version = useSession((s) => s.config?.version ?? null)
  return (
    <Dialog open={open} onOpenChange={onOpenChange}>
      <DialogContent className='sm:max-w-lg'>
        <DialogHeader>
          <DialogTitle>{t('about.title')}</DialogTitle>
          <DialogDescription>{t('app.tagline')}</DialogDescription>
        </DialogHeader>
        <div className='max-h-[60vh] overflow-y-auto pe-1'>
          <AboutContent version={version} />
        </div>
        <DialogFooter>
          <Button onClick={() => onOpenChange(false)}>
            {t('common.close')}
          </Button>
        </DialogFooter>
      </DialogContent>
    </Dialog>
  )
}

/**
 * The line under the sign-in card: what the App is for, and the button that opens the About
 * dialog with the whole disclaimer.
 */
export function DisclaimerNote({ onOpen }: { onOpen: () => void }) {
  const { t } = useT()
  return (
    <p className='pt-2 text-center text-xs text-muted-foreground'>
      {t('auth.disclaimer')}{' '}
      <button
        type='button'
        className='underline underline-offset-4 hover:text-foreground'
        onClick={onOpen}
      >
        {t('auth.disclaimerLink')}
      </button>
    </p>
  )
}
