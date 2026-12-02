/**
 * The A-share trading calendar as the window shows it: kunlun-quote's status
 * (`calendar.status`, which kunlun-system reads from kunlun-quote over K31) on the trading
 * calendar page and the admin dashboard's calendar card.
 *
 * The window only reads the status. Every change (apply or reject a pending version, crawl now,
 * import a year, emergency closures) is made on the quote host through kunlun-quote's local admin
 * interface; the page lists those commands, filled in from the status, for admins to copy
 * ({@link adminCommands}).
 *
 * Literals of the status travel as text: a value with a text under `calendar.<group>.<value>` is
 * translated, any other value (from a newer kunlun-quote) is shown as it is.
 */
import {
  isMessageKey,
  translate,
  type MessageKey,
  type Vars,
} from '@/i18n/translate'
import type {
  CalendarAlert,
  CalendarStatus,
  CalendarYearStatus,
  Lang,
} from './types'

/** kunlun-quote's admin interface, bound to the loopback of the quote host. */
export const QUOTE_ADMIN_URL = 'http://127.0.0.1:9131'

/** Refresh interval of the page; the calendar changes once or twice a day at most. */
export const CALENDAR_REFRESH_MS = 60_000

/** Time zone of the A-share market, whose days the calendar lists. */
export const CALENDAR_TZ = 'Asia/Shanghai'

/** Badge tones of the page (the tones of `components/badges`). */
export type CalendarTone = 'ok' | 'warn' | 'bad' | 'muted' | 'info'

/** Literal fields of the status, with texts under `calendar.<group>.<value>`. */
export type LiteralGroup =
  | 'state'
  | 'source'
  | 'crossCheck'
  | 'trigger'
  | 'outcome'
  | 'reason'
  | 'level'
  | 'decidedBy'

/** The text key of a literal; `undefined` for a value without a text. */
export function literalKey(
  group: LiteralGroup,
  value: string | null | undefined
): MessageKey | undefined {
  if (!value) return undefined
  const key = `calendar.${group}.${value}`
  return isMessageKey(key) ? key : undefined
}

/** A literal as shown: its text, the value itself without one, `—` when absent. */
export function literalText(
  lang: Lang,
  group: LiteralGroup,
  value: string | null | undefined
): string {
  if (!value) return '—'
  const key = literalKey(group, value)
  return key ? translate(lang, key) : value
}

/**
 * The text key of an alert event: `calendar.next_year.missing` has
 * `calendar.alert.next_year_missing`.
 */
export function alertKey(event: string): MessageKey | undefined {
  const name = event.replace(/^calendar\./, '').replace(/\./g, '_')
  const key = `calendar.alert.${name}`
  return name && isMessageKey(key) ? key : undefined
}

/** An alert event as shown: its text, or the event name without one. */
export function alertText(lang: Lang, event: string): string {
  const key = alertKey(event)
  return key ? translate(lang, key) : event
}

/** Dates `YYYY-MM-DD` as one list in `lang`. */
export function joinDates(lang: Lang, dates: string[]): string {
  return dates.join(lang === 'zh-CN' ? '、' : ', ')
}

/** The short weekday of a date `YYYY-MM-DD` in `lang` (`Fri`, `周五`); empty when invalid. */
export function weekdayOf(date: string, lang: Lang): string {
  const m = /^(\d{4})-(\d{2})-(\d{2})$/.exec(date)
  if (!m) return ''
  const [y, mo, d] = [Number(m[1]), Number(m[2]), Number(m[3])]
  const day = new Date(Date.UTC(y, mo - 1, d))
  if (day.getUTCMonth() !== mo - 1 || day.getUTCDate() !== d) return ''
  return new Intl.DateTimeFormat(lang === 'zh-CN' ? 'zh-CN' : 'en-GB', {
    weekday: 'short',
    timeZone: 'UTC',
  }).format(day)
}

/** `sha256:` and the first 12 hex digits of a content hash. */
export function shortHash(sha: string | null | undefined): string {
  if (!sha) return '—'
  const hex = sha.replace(/^sha256:/, '')
  return hex.length > 12 ? `sha256:${hex.slice(0, 12)}…` : sha
}

/** The year of `us` (UTC unix microseconds; now when not positive) in `tz`. */
export function yearOf(us: number, tz: string = CALENDAR_TZ): number {
  const ms = Number.isFinite(us) && us > 0 ? Math.floor(us / 1000) : Date.now()
  return Number(
    new Intl.DateTimeFormat('en-US', { timeZone: tz, year: 'numeric' }).format(
      new Date(ms)
    )
  )
}

/**
 * The rows of the year table, ascending: every year of the status, and last year, this year and
 * next year (of `as_of_us` in the market's zone) as `missing` when the status leaves one out.
 */
export function yearRows(s: CalendarStatus): CalendarYearStatus[] {
  const y = yearOf(s.as_of_us)
  const rows = new Map<number, CalendarYearStatus>()
  for (const r of s.years ?? []) rows.set(r.year, r)
  for (const year of [y - 1, y, y + 1]) {
    if (!rows.has(year)) rows.set(year, { year, state: 'missing' })
  }
  return [...rows.values()].sort((a, b) => a.year - b.year)
}

/**
 * The year to watch: this year while it has no applied version (from 1 January until its
 * notice is applied), otherwise next year. The dashboard card shows it, and the missing-year
 * alert is about it.
 */
export function watchedYear(s: CalendarStatus): CalendarYearStatus {
  const y = yearOf(s.as_of_us)
  const rows = yearRows(s)
  const thisYear = rows.find((r) => r.year === y)
  if (thisYear && thisYear.state !== 'applied') return thisYear
  return rows.find((r) => r.year === y + 1) ?? { year: y + 1, state: 'missing' }
}

/** A year's state as shown, with its provisional closures when it has any. */
export function yearStateText(lang: Lang, row: CalendarYearStatus): string {
  const state = literalText(lang, 'state', row.state)
  const dates = row.provisional ?? []
  if (dates.length === 0) return state
  return translate(lang, 'calendar.stateWithProvisional', {
    state,
    provisional: translate(lang, 'calendar.provisional', {
      dates: joinDates(lang, dates),
    }),
  })
}

/** The dashboard card's line: the watched year and its state (`2027 年：尚未公布（…）`). */
export function watchedYearLine(lang: Lang, s: CalendarStatus): string {
  const row = watchedYear(s)
  return translate(lang, 'dashboard.calendarNextYear', {
    year: row.year,
    state: yearStateText(lang, row),
  })
}

const LEVEL_RANK: Record<string, number> = { info: 1, warn: 2, error: 3 }

/** Rank of an alert level; a level this window does not know counts as `warn`. */
function levelRank(level: string): number {
  return LEVEL_RANK[level] ?? LEVEL_RANK.warn
}

/** The highest level among the alerts in force; `null` without alerts. */
export function highestAlertLevel(alerts: CalendarAlert[]): string | null {
  let best: string | null = null
  for (const a of alerts) {
    if (best === null || levelRank(a.level) > levelRank(best)) best = a.level
  }
  return best
}

/** Tone of an alert level; `ok` for none. */
export function levelTone(level: string | null | undefined): CalendarTone {
  switch (level) {
    case null:
    case undefined:
      return 'ok'
    case 'error':
      return 'bad'
    case 'info':
      return 'info'
    default:
      return 'warn'
  }
}

/** Tone of a year's state. */
export function stateTone(state: string): CalendarTone {
  switch (state) {
    case 'applied':
      return 'ok'
    case 'waiting_szse':
      return 'info'
    case 'pending_admin':
      return 'warn'
    default:
      return 'muted'
  }
}

/** Tone of an SZSE cross-check. */
export function crossCheckTone(check: string | null | undefined): CalendarTone {
  switch (check) {
    case 'szse_match':
      return 'ok'
    case 'szse_mismatch':
      return 'bad'
    case 'szse_unavailable':
      return 'warn'
    case 'szse_unpublished':
      return 'info'
    default:
      return 'muted'
  }
}

/** Tone of a crawl's outcome. */
export function outcomeTone(outcome: string | null | undefined): CalendarTone {
  switch (outcome) {
    case 'ok':
    case 'unchanged':
      return 'ok'
    case 'failed':
    case 'layout_changed':
    case 'parse_failed':
      return 'bad'
    default:
      return 'muted'
  }
}

/**
 * What the page adds to an alert's detail: the provisional closures of the watched year for
 * `calendar.next_year.missing`.
 */
export function alertNote(
  lang: Lang,
  s: CalendarStatus,
  a: CalendarAlert
): string | undefined {
  if (a.event !== 'calendar.next_year.missing') return undefined
  const dates = watchedYear(s).provisional ?? []
  if (dates.length === 0) return undefined
  return translate(lang, 'calendar.provisional', {
    dates: joinDates(lang, dates),
  })
}

/** One command of the admin block: what it does (a text and its values) and the command line. */
export type AdminCommand = {
  label: MessageKey
  vars?: Vars
  command: string
}

/** A username as kunlun-system allows it, safe inside a URL and a single-quoted shell word. */
const ACTOR = /^[A-Za-z0-9._-]{1,64}$/

/**
 * The commands an admin runs on the quote host for the current status, in this order: the full
 * status, crawling now (while kunlun-quote crawls), applying and rejecting each pending version,
 * importing each missing year from this year on, an emergency closure, and revoking each
 * emergency change in force. Writes name `actor` (the signed-in admin) when it is a valid
 * username; kunlun-quote records `admin` otherwise. Templates hold `YYYY-MM-DD` and `<reason>`
 * to fill in; run unchanged, kunlun-quote refuses them.
 */
export function adminCommands(
  s: CalendarStatus,
  actor?: string | null
): AdminCommand[] {
  const who = actor && ACTOR.test(actor) ? actor : undefined
  const post = (path: string, args: string[] = []) => {
    const all = who ? [...args, `actor=${who}`] : args
    return all.length > 0
      ? `curl -X POST '${QUOTE_ADMIN_URL}${path}?${all.join('&')}'`
      : `curl -X POST ${QUOTE_ADMIN_URL}${path}`
  }
  const postJson = (path: string, body: Record<string, unknown>) =>
    `curl -X POST ${QUOTE_ADMIN_URL}${path} -H 'Content-Type: application/json' -d '${JSON.stringify(
      who ? { ...body, actor: who } : body
    )}'`

  const out: AdminCommand[] = [
    {
      label: 'calendar.cmd.status',
      command: `curl -s ${QUOTE_ADMIN_URL}/admin/calendar`,
    },
  ]
  if (s.next_run_us != null) {
    out.push({
      label: 'calendar.cmd.check',
      command: `curl -X POST ${QUOTE_ADMIN_URL}/admin/calendar/check`,
    })
  }
  for (const p of s.pending ?? []) {
    const vars = { year: p.year, revision: p.revision }
    const args = [`year=${p.year}`, `revision=${p.revision}`]
    out.push(
      {
        label: 'calendar.cmd.apply',
        vars,
        command: post('/admin/calendar/apply', args),
      },
      {
        label: 'calendar.cmd.reject',
        vars,
        command: post('/admin/calendar/reject', args),
      }
    )
  }
  const y = yearOf(s.as_of_us)
  for (const r of yearRows(s)) {
    if (r.year < y || r.state !== 'missing') continue
    out.push({
      label: 'calendar.cmd.import',
      vars: { year: r.year },
      command: postJson('/admin/calendar/import', {
        year: r.year,
        text: 'YYYY-MM-DD\nYYYY-MM-DD',
      }),
    })
  }
  out.push({
    label: 'calendar.cmd.override',
    command: postJson('/admin/calendar/override', {
      date: 'YYYY-MM-DD',
      closed: true,
      reason: '<reason>',
    }),
  })
  for (const o of s.overrides ?? []) {
    out.push({
      label: 'calendar.cmd.revoke',
      vars: { date: o.date },
      command: post('/admin/calendar/override/revoke', [`id=${o.id}`]),
    })
  }
  return out
}
