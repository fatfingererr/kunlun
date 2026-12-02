import { toast } from 'sonner'
import { tr } from '@/i18n/translate'
import { ipc } from '@/lib/ipc'
import { browserStore, loadQueue } from '@/lib/queue-persist'
import type { LoginView } from '@/lib/types'

/**
 * Gives the shell the retry queue this user left at the last run, so its young entries resume
 * with their request ids and the older ones are shown. Called once the session may write (after
 * a sign-in, or after the required password change).
 */
export async function restoreKeptQueue(view: LoginView): Promise<void> {
  const store = browserStore()
  if (!store) return
  const kept = loadQueue(store, view.queue_key)
  if (!kept) return
  try {
    const n = await ipc.queueRestore(kept)
    if (n > 0) toast.info(tr('pending.restored', { n }))
  } catch (e) {
    void ipc.log('warn', `queue.restore.failed ${JSON.stringify(e)}`)
  }
}
