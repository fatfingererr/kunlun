import { useQueryClient } from '@tanstack/react-query'
import { useNavigate } from '@tanstack/react-router'
import { useT } from '@/i18n/provider'
import { useSession } from '@/stores/session'
import { ipc } from '@/lib/ipc'
import { ConfirmDialog } from '@/components/confirm-dialog'

interface SignOutDialogProps {
  open: boolean
  onOpenChange: (open: boolean) => void
}

/** Ends the session at kunlun-system; the kept retry queue stays for the next sign-in. */
export function SignOutDialog({ open, onOpenChange }: SignOutDialogProps) {
  const navigate = useNavigate()
  const qc = useQueryClient()
  const { t } = useT()

  const handleSignOut = async () => {
    await ipc.logout().catch(() => undefined)
    useSession.getState().clear()
    qc.clear()
    onOpenChange(false)
    void navigate({ to: '/sign-in', replace: true })
  }

  return (
    <ConfirmDialog
      open={open}
      onOpenChange={onOpenChange}
      title={t('auth.signOutTitle')}
      desc={t('auth.signOutDesc')}
      confirmText={t('common.signOut')}
      destructive
      handleConfirm={() => void handleSignOut()}
      className='sm:max-w-sm'
    />
  )
}
