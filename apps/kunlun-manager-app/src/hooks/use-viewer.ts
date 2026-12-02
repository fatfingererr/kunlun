import { useMemo } from 'react'
import { useSession } from '@/stores/session'
import { viewerOf, type Viewer } from '@/lib/viewer'

/** The viewer of the current session ({@link viewerOf}). */
export function useViewer(): Viewer {
  const user = useSession((s) => s.login?.session.user)
  return useMemo(() => viewerOf(user), [user])
}
