/**
 * System announcements as the window holds them.
 *
 * kunlun-system pushes an `announcement` event when an announcement for the manager-app opens its
 * window, is sent as an instant one, or ends early; natural expiry sends nothing (`end_ms` says
 * when it is over). At every sign-in or reconnection the window reads the ones in force with
 * `announcement.list` (`state: "current"`) and merges them with what the events brought.
 *
 * - **Keys**: `(id, occ)`, as the trading clients key them. The same `rev` again is a duplicate; a
 *   higher one replaces. An `ended` one is kept as a tombstone (never shown) until its `end_ms`,
 *   so a list answer read before the end cannot bring it back.
 * - **Merging a list answer**: it is the server's view at the time of the read. Active windowed
 *   announcements held from before the read are replaced by it (those that ended or expired while
 *   the window was away drop out); instant ones and tombstones stay, and so does anything that
 *   arrived after the read started.
 * - **Banner**: active announcements of severity `warning` and above (`critical` first), until
 *   their `end_ms` (an instant one, which has none, until it is closed); any banner can be closed,
 *   which is remembered for the session only.
 */
import { dayToUs, getDisplayTz } from './time'
import type {
  AnnouncementAudience,
  AnnouncementCategory,
  AnnouncementEvent,
  AnnouncementListState,
  AnnouncementSeverity,
  AnnouncementState,
  AnnouncementTexts,
  AnnouncementView,
  Lang,
} from './types'

/** One announcement as the window shows it. */
export type AnnouncementItem = {
  id: number
  rev: number
  occ: string | null
  state: 'active' | 'ended'
  flash: boolean
  code: number
  slug: string
  cat: AnnouncementCategory
  sev: AnnouncementSeverity
  audience: AnnouncementAudience
  /** UTC milliseconds */
  start_ms: number | null
  /** UTC milliseconds; `null` for an instant announcement */
  end_ms: number | null
  texts: AnnouncementTexts
}

/** An announcement held by the window, with the order in which it was received. */
export type HeldAnnouncement = AnnouncementItem & { seq: number }

/** The announcements held, by key. */
export type HeldAnnouncements = Record<string, HeldAnnouncement>

/**
 * What an event did: `new` (shown for the first time), `updated` (a higher revision),
 * `ended` (one shown is taken down), `duplicate` (nothing new) or `ignored` (an end of one not
 * shown, or one already over).
 */
export type AnnouncementChange =
  | 'new'
  | 'updated'
  | 'ended'
  | 'duplicate'
  | 'ignored'

/** How long an instant announcement is held when nobody closes it. */
export const FLASH_KEEP_MS = 24 * 60 * 60 * 1000

/** Most announcements held; the oldest received go first. */
export const MAX_HELD = 200

/** Banners shown at once; the rest are counted. */
export const BANNER_MAX = 2

/** Rows asked for by the read at sign-in (`[announcements] max_active` is at most 100). */
export const CURRENT_LIMIT = 100

/** The states the history page filters by; no state is every one. */
export const LIST_STATES: Exclude<AnnouncementListState, 'all'>[] = [
  'current',
  'scheduled',
  'active',
  'ended',
  'expired',
]

/**
 * The parameters of `announcement.list` for the history page's filters: a state (`''` for every
 * one) and the creation dates `YYYY-MM-DD` from and to (both included, in the display time zone).
 */
export function listParams(f: {
  state: string
  from: string
  to: string
}): Record<string, unknown> {
  const toEnd = dayToUs(f.to, true)
  return {
    state: f.state || undefined,
    from_us: dayToUs(f.from),
    to_us: toEnd === undefined ? undefined : toEnd + 1,
  }
}

/** The key of an announcement: `id|occ`. */
export function announcementKey(a: {
  id: number
  occ?: string | null
}): string {
  return `${a.id}|${a.occ ?? ''}`
}

/** `A1001` for code 1001. */
export function codeText(code: number): string {
  return `A${String(code).padStart(4, '0')}`
}

/** Rank of a severity: 0 info, 1 warning (and unknown ones), 2 critical. */
export function severityRank(sev: AnnouncementSeverity): number {
  if (sev === 'critical') return 2
  if (sev === 'info') return 0
  return 1
}

/** Whether a severity is shown as a banner: `warning` and above. */
export function isBannerSeverity(sev: AnnouncementSeverity): boolean {
  return severityRank(sev) >= 1
}

/** Whether the manager-app is in the audience. */
export function forManagers(audience: AnnouncementAudience): boolean {
  return audience !== 'clients'
}

/** The text in `lang`, else the other language, else the slug. */
export function announcementText(
  a: { texts?: AnnouncementTexts | null; slug: string },
  lang: Lang
): string {
  const zh = a.texts?.['zh-CN']?.trim()
  const en = a.texts?.en?.trim()
  const [first, second] = lang === 'zh-CN' ? [zh, en] : [en, zh]
  return first || second || a.slug
}

/** An event as the window holds it. */
export function itemOfEvent(ev: AnnouncementEvent): AnnouncementItem {
  return {
    id: ev.id,
    rev: ev.rev,
    occ: ev.occ ?? null,
    state: ev.state === 'ended' ? 'ended' : 'active',
    flash: !!ev.flash,
    code: ev.code,
    slug: ev.slug,
    cat: ev.cat,
    sev: ev.sev,
    audience: ev.audience,
    start_ms: ev.start_ms ?? null,
    end_ms: ev.end_ms ?? null,
    texts: ev.texts ?? {},
  }
}

/**
 * A row of `announcement.list` as the window holds it: an active one for the manager-app in its
 * window; `null` for any other (scheduled, ended, expired, or for the trading clients only).
 */
export function itemOfView(v: AnnouncementView): AnnouncementItem | null {
  if (v.state !== 'active' || !forManagers(v.audience) || !v.window) return null
  return {
    id: v.id,
    rev: v.rev,
    occ: v.window.occ ?? null,
    state: 'active',
    flash: v.flash,
    code: v.code,
    slug: v.slug,
    cat: v.category,
    sev: v.severity,
    audience: v.audience,
    start_ms: Math.floor(v.window.start_us / 1000),
    end_ms: v.window.end_us == null ? null : Math.floor(v.window.end_us / 1000),
    texts: v.texts ?? {},
  }
}

/** Whether a held announcement is over at `nowMs` and can be forgotten. */
function isOver(a: HeldAnnouncement, nowMs: number): boolean {
  if (a.end_ms != null) return a.end_ms <= nowMs
  return a.start_ms != null && a.start_ms + FLASH_KEEP_MS <= nowMs
}

/** The held announcements without those over, at most [`MAX_HELD`] (the newest received). */
export function pruneHeld(
  held: HeldAnnouncements,
  nowMs: number
): HeldAnnouncements {
  const kept = Object.entries(held).filter(([, a]) => !isOver(a, nowMs))
  kept.sort((x, y) => y[1].seq - x[1].seq)
  return Object.fromEntries(kept.slice(0, MAX_HELD))
}

/** Applies one announcement from an event, received as number `seq`. */
export function applyAnnouncement(
  held: HeldAnnouncements,
  a: AnnouncementItem,
  seq: number,
  nowMs: number
): { held: HeldAnnouncements; change: AnnouncementChange } {
  const key = announcementKey(a)
  const cur = held[key]
  if (cur && cur.rev >= a.rev) return { held, change: 'duplicate' }
  if (a.end_ms != null && a.end_ms <= nowMs) {
    return { held, change: 'ignored' }
  }
  const next = pruneHeld({ ...held, [key]: { ...a, seq } }, nowMs)
  let change: AnnouncementChange
  if (a.state === 'ended') {
    change = cur && cur.state === 'active' ? 'ended' : 'ignored'
  } else {
    change = cur ? 'updated' : 'new'
  }
  return { held: next, change }
}

/**
 * Merges the announcements in force read by a list call that started at `loadSeq` (see the
 * module's notes).
 */
export function mergeCurrent(
  held: HeldAnnouncements,
  rows: AnnouncementItem[],
  loadSeq: number,
  nowMs: number
): HeldAnnouncements {
  const next: HeldAnnouncements = {}
  for (const [key, a] of Object.entries(held)) {
    if (a.state === 'ended' || a.flash || a.seq > loadSeq) next[key] = a
  }
  for (const row of rows) {
    const key = announcementKey(row)
    const cur = next[key]
    if (!cur || cur.rev < row.rev) next[key] = { ...row, seq: loadSeq }
  }
  return pruneHeld(next, nowMs)
}

/** The banners at `nowMs`: `critical` first, then the newest. */
export function bannerItems(
  held: HeldAnnouncements,
  nowMs: number,
  dismissed: Record<string, true>
): HeldAnnouncement[] {
  return Object.entries(held)
    .filter(
      ([key, a]) =>
        a.state === 'active' &&
        isBannerSeverity(a.sev) &&
        forManagers(a.audience) &&
        !dismissed[key] &&
        (a.end_ms == null || a.end_ms > nowMs)
    )
    .map(([, a]) => a)
    .sort(
      (x, y) =>
        severityRank(y.sev) - severityRank(x.sev) ||
        (y.start_ms ?? 0) - (x.start_ms ?? 0) ||
        y.id - x.id
    )
}

/** Badge tones of the history page (the tones of `components/badges`). */
export type AnnouncementTone = 'ok' | 'warn' | 'bad' | 'muted' | 'info'

/** Badge tone of a severity: info blue, warning amber, critical red. */
export function severityTone(sev: AnnouncementSeverity): AnnouncementTone {
  const rank = severityRank(sev)
  return rank >= 2 ? 'bad' : rank === 1 ? 'warn' : 'info'
}

/** Badge tone of a state: active green, scheduled blue, ended and expired grey. */
export function stateTone(state: AnnouncementState): AnnouncementTone {
  switch (state) {
    case 'active':
      return 'ok'
    case 'scheduled':
      return 'info'
    default:
      return 'muted'
  }
}

/** The toast of a severity: its kind and how long it stays (`Infinity`: until closed). */
export function toastStyle(sev: AnnouncementSeverity): {
  kind: 'info' | 'warning' | 'error'
  duration: number | undefined
} {
  switch (severityRank(sev)) {
    case 2:
      return { kind: 'error', duration: Infinity }
    case 1:
      return { kind: 'warning', duration: 15_000 }
    default:
      return { kind: 'info', duration: undefined }
  }
}

function localParts(ms: number, tz: string): Record<string, string> {
  const parts = new Intl.DateTimeFormat('en-US', {
    timeZone: tz,
    year: 'numeric',
    month: '2-digit',
    day: '2-digit',
    hour: '2-digit',
    minute: '2-digit',
    hourCycle: 'h23',
  }).formatToParts(new Date(ms))
  return Object.fromEntries(parts.map((p) => [p.type, p.value]))
}

/**
 * The end of a window as people read it in `tz`: `16:25` on the day of `nowMs`, else
 * `11-19 16:25`.
 */
export function formatUntil(
  endMs: number,
  nowMs: number,
  tz: string = getDisplayTz()
): string {
  const end = localParts(endMs, tz)
  const now = localParts(nowMs, tz)
  const time = `${end.hour}:${end.minute}`
  return end.year === now.year && end.month === now.month && end.day === now.day
    ? time
    : `${end.month}-${end.day} ${time}`
}
