/**
 * Times as the window shows them: server times are UTC unix microseconds (`*_us`), the queue's
 * times unix milliseconds (`*_ms`), trading days `YYYYMMDD` numbers. Everything is shown in the
 * display time zone (`KUNLUN_GUI_TZ`, Asia/Shanghai by default).
 */
import type { Lang } from './types'

let displayTz = 'Asia/Shanghai'

/** Sets the display time zone (an IANA name). */
export function setDisplayTz(tz: string): void {
  try {
    new Intl.DateTimeFormat('en', { timeZone: tz })
    displayTz = tz
  } catch {
    displayTz = 'UTC'
  }
}

/** The display time zone. */
export function getDisplayTz(): string {
  return displayTz
}

function formatter(lang: Lang, tz: string): Intl.DateTimeFormat {
  return new Intl.DateTimeFormat(lang === 'zh-CN' ? 'zh-CN' : 'en-GB', {
    timeZone: tz,
    year: 'numeric',
    month: '2-digit',
    day: '2-digit',
    hour: '2-digit',
    minute: '2-digit',
    second: '2-digit',
    hour12: false,
  })
}

/** Unix milliseconds as `YYYY-MM-DD HH:MM:SS` in `tz`. */
export function formatMs(
  ms: number | null | undefined,
  lang: Lang = 'en',
  tz: string = displayTz
): string {
  if (ms === null || ms === undefined || !Number.isFinite(ms) || ms <= 0)
    return '—'
  const parts = formatter(lang, tz).formatToParts(new Date(ms))
  const get = (t: string) => parts.find((p) => p.type === t)?.value ?? '00'
  const hour = get('hour') === '24' ? '00' : get('hour')
  return `${get('year')}-${get('month')}-${get('day')} ${hour}:${get('minute')}:${get('second')}`
}

/** UTC unix microseconds in the display time zone. */
export function formatUs(
  us: number | null | undefined,
  lang: Lang = 'en',
  tz: string = displayTz
): string {
  if (us === null || us === undefined) return '—'
  return formatMs(Math.floor(us / 1000), lang, tz)
}

/**
 * UTC unix microseconds as `M/D HH:MM` in `tz` (`11/5 14:55`): the short form of a recent time,
 * such as the time of a mark price.
 */
export function formatMonthDayTimeUs(
  us: number | null | undefined,
  tz: string = displayTz
): string {
  if (us === null || us === undefined || !Number.isFinite(us) || us <= 0)
    return '—'
  const parts = new Intl.DateTimeFormat('en-US', {
    timeZone: tz,
    month: 'numeric',
    day: 'numeric',
    hour: '2-digit',
    minute: '2-digit',
    hourCycle: 'h23',
  }).formatToParts(new Date(Math.floor(us / 1000)))
  const get = (t: string) => parts.find((p) => p.type === t)?.value ?? ''
  return `${get('month')}/${get('day')} ${get('hour')}:${get('minute')}`
}

/** A trading day `20261105` as `2026-11-05`. */
export function formatDay(day: number | null | undefined): string {
  if (!day) return '—'
  const s = String(day)
  return s.length === 8
    ? `${s.slice(0, 4)}-${s.slice(4, 6)}-${s.slice(6, 8)}`
    : s
}

/** A trading day `20261127` as `2026/11/27`. */
export function formatDaySlashed(day: number | null | undefined): string {
  if (!day) return '—'
  const s = String(day)
  return s.length === 8
    ? `${s.slice(0, 4)}/${s.slice(4, 6)}/${s.slice(6, 8)}`
    : s
}

/** A trading day `20261113` as its month and day, `11/13`. */
export function formatMonthDay(day: number | null | undefined): string {
  if (!day) return '—'
  const s = String(day)
  return s.length === 8 ? `${s.slice(4, 6)}/${s.slice(6, 8)}` : s
}

const ZH_WEEKDAYS = ['日', '一', '二', '三', '四', '五', '六']
const EN_WEEKDAYS = ['Sun', 'Mon', 'Tue', 'Wed', 'Thu', 'Fri', 'Sat']

/** The day of the week of a `YYYYMMDD` day (0 Sunday … 6 Saturday); `null` for one that is not a date. */
export function weekdayOf(day: number): number | null {
  const y = Math.floor(day / 10_000)
  const m = Math.floor(day / 100) % 100
  const d = day % 100
  const date = new Date(Date.UTC(y, m - 1, d))
  return date.getUTCFullYear() === y &&
    date.getUTCMonth() === m - 1 &&
    date.getUTCDate() === d
    ? date.getUTCDay()
    : null
}

/** The short name of the day of the week of a `YYYYMMDD` day: `五`, `Fri`; `null` for one that is not a date. */
export function weekdayName(day: number, lang: Lang): string | null {
  const w = weekdayOf(day)
  if (w === null) return null
  return lang === 'zh-CN' ? ZH_WEEKDAYS[w] : EN_WEEKDAYS[w]
}

/** Whole seconds from `nowMs` until `atMs` (0 when past). */
export function secondsUntil(
  atMs: number | null | undefined,
  nowMs: number
): number {
  if (!atMs) return 0
  return Math.max(0, Math.ceil((atMs - nowMs) / 1000))
}

/** Offset of `tz` from UTC at `utcMs`, in milliseconds. */
function zoneOffsetMs(utcMs: number, tz: string): number {
  const parts = new Intl.DateTimeFormat('en-US', {
    timeZone: tz,
    hourCycle: 'h23',
    year: 'numeric',
    month: '2-digit',
    day: '2-digit',
    hour: '2-digit',
    minute: '2-digit',
    second: '2-digit',
  }).formatToParts(new Date(utcMs))
  const n = (t: string) => Number(parts.find((p) => p.type === t)?.value ?? 0)
  const asUtc = Date.UTC(
    n('year'),
    n('month') - 1,
    n('day'),
    n('hour'),
    n('minute'),
    n('second')
  )
  return asUtc - Math.floor(utcMs / 1000) * 1000
}

/**
 * The start (or the end, with `endOfDay`) of a calendar day `YYYY-MM-DD` in `tz` as UTC unix
 * microseconds, for date filters; `undefined` for an empty or invalid date.
 */
export function dayToUs(
  date: string,
  endOfDay = false,
  tz: string = displayTz
): number | undefined {
  const m = /^(\d{4})-(\d{2})-(\d{2})$/.exec(date.trim())
  if (!m) return undefined
  const local = Date.UTC(Number(m[1]), Number(m[2]) - 1, Number(m[3]))
  const guess = local - zoneOffsetMs(local, tz)
  const start = local - zoneOffsetMs(guess, tz)
  const ms = endOfDay ? start + 86_400_000 - 1 : start
  return ms * 1000 + (endOfDay ? 999 : 0)
}
