/**
 * The system announcements the window holds for this session: those pushed as `announcement`
 * events and those in force read at sign-in or after a reconnection (`announcement.list` with
 * `state: "current"`). A new one gets a toast styled by its severity; the banner on top of every
 * page shows those of severity `warning` and above (`components/announcement-banner.tsx`). Closed
 * banners are remembered for the session only. Nothing is created or ended from the window.
 */
import { toast } from 'sonner'
import { create } from 'zustand'
import { getLang, tr } from '@/i18n/translate'
import {
  CURRENT_LIMIT,
  announcementText,
  applyAnnouncement,
  formatUntil,
  itemOfEvent,
  itemOfView,
  mergeCurrent,
  toastStyle,
  type AnnouncementChange,
  type AnnouncementItem,
  type HeldAnnouncements,
} from '@/lib/announcements'
import { errorCode } from '@/lib/errors'
import { ipc, toAppError } from '@/lib/ipc'
import type { AnnouncementEvent, AnnouncementView, Page } from '@/lib/types'

type AnnouncementsState = {
  held: HeldAnnouncements
  /** Keys of the banners the user closed. */
  dismissed: Record<string, true>
}

export const useAnnouncements = create<AnnouncementsState>()(() => ({
  held: {},
  dismissed: {},
}))

/** Order of receipt: every event and every list read takes the next number. */
let seq = 0
/** Number of the latest list read; an older answer is dropped. */
let loadGen = 0

/** The toast of a new announcement, in the window's language. */
function toastAnnouncement(a: AnnouncementItem, nowMs: number): void {
  const lang = getLang()
  const text = announcementText(a, lang)
  const until =
    a.end_ms != null
      ? tr('announce.until', { time: formatUntil(a.end_ms, nowMs) })
      : null
  const { kind, duration } = toastStyle(a.sev)
  const cat = tr(`announce.cat.${a.cat}` as const)
  toast[kind](tr('announce.toast', { cat }), {
    description: until ? `${text} ${until}` : text,
    duration,
  })
}

/** Applies an `announcement` event; returns what it did. */
export function onAnnouncementEvent(
  ev: AnnouncementEvent,
  nowMs: number = Date.now()
): AnnouncementChange {
  const item = itemOfEvent(ev)
  const before = useAnnouncements.getState().held
  const { held, change } = applyAnnouncement(before, item, ++seq, nowMs)
  if (held !== before) useAnnouncements.setState({ held })
  if (change === 'new') toastAnnouncement(item, nowMs)
  return change
}

/**
 * Reads the announcements in force and merges them with those held. A system service without
 * announcements (E4004) leaves nothing to show; other failures are logged, and the pushes still
 * bring what opens later.
 */
export async function loadCurrentAnnouncements(): Promise<void> {
  const gen = ++loadGen
  const loadSeq = ++seq
  try {
    const answer = await ipc.call<Page<AnnouncementView>>('announcement.list', {
      state: 'current',
      limit: CURRENT_LIMIT,
    })
    if (gen !== loadGen) return
    const rows = answer.result.items
      .map(itemOfView)
      .filter((a): a is AnnouncementItem => a !== null)
    useAnnouncements.setState((s) => ({
      held: mergeCurrent(s.held, rows, loadSeq, Date.now()),
    }))
  } catch (e) {
    if (gen !== loadGen || errorCode(e) === 4004) return
    void ipc.log(
      'warn',
      `announcements: reading the current ones failed: ${toAppError(e).message}`
    )
  }
}

/** Closes a banner for the rest of the session. */
export function dismissAnnouncement(key: string): void {
  useAnnouncements.setState((s) => ({
    dismissed: { ...s.dismissed, [key]: true },
  }))
}

/** Forgets everything (sign-out); a list read still under way is dropped. */
export function clearAnnouncements(): void {
  loadGen++
  useAnnouncements.setState({ held: {}, dismissed: {} })
}
