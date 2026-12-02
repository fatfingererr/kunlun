/**
 * The sign-in form's rules and texts.
 *
 * The form sends the username and the password only. The shell takes the address, the backup
 * ports and the CA certificate from the App's connection file, refuses a sign-in it cannot
 * send (connection settings that cannot be used, a CA certificate that is missing, unusable or
 * expired) and checks the CA again at every sign-in, so a CA put in place while the App runs is
 * used at the next attempt. After a TLS error it holds sign-in back for a while and names the end
 * of that wait (`cooldown_until_ms`).
 *
 * The user cannot repair any of this in the App, so every text says to contact the
 * administrator, with the log file where it helps.
 */
import type { MessageKey, Vars } from '@/i18n/translate'
import { formatMs } from './time'
import type {
  AppConfig,
  AppError,
  CaProblem,
  ConnectionError,
  Lang,
  LoginArgs,
} from './types'

type Translate = (key: MessageKey, vars?: Vars) => string

/** What the form sends. */
export function loginArgs(username: string, password: string): LoginArgs {
  return { username: username.trim(), password }
}

/** The end of the wait a sign-in error asks for (after a TLS error), in ms since 1970. */
export function cooldownUntil(e: AppError | null): number | null {
  return typeof e?.cooldown_until_ms === 'number' ? e.cooldown_until_ms : null
}

/** Whole seconds left of a wait that ends at `until` (ms); 0 once it is over. */
export function cooldownSeconds(until: number | null, now: number): number {
  if (until === null) return 0
  return Math.max(0, Math.ceil((until - now) / 1000))
}

/**
 * Whether the form can be sent: a username and a password, usable connection settings, and no
 * wait after a TLS error. A CA problem does not stop it: the shell checks the CA again and
 * answers with the problem.
 */
export function canSubmit(s: {
  shell: boolean
  busy: boolean
  username: string
  password: string
  connectionError?: ConnectionError | null
  cooldownLeft: number
}): boolean {
  return (
    s.shell &&
    !s.busy &&
    s.username.trim() !== '' &&
    s.password !== '' &&
    !s.connectionError &&
    s.cooldownLeft <= 0
  )
}

/** A problem as the sign-in page shows it. */
export type ProblemText = {
  /** What happened and what to do, in the user's language. */
  text: string
  /** The shell's own message (English), shown small. */
  detail?: string
  /** Whether the log file is named under it. */
  log: boolean
}

/** A time in RFC 3339 as `YYYY-MM-DD HH:MM:SS` in the display time zone. */
function dateText(rfc3339: string, lang: Lang): string {
  const ms = Date.parse(rfc3339)
  return Number.isFinite(ms) ? formatMs(ms, lang) : rfc3339
}

/** Where a connection setting is wrong: `file: key`, the environment variable, or the file. */
function whereText(e: ConnectionError, lang: Lang, t: Translate): string {
  if (e.file && e.key)
    return `${e.file}${lang === 'zh-CN' ? '：' : ': '}${e.key}`
  if (e.key) return t('auth.connectionWhereEnv', { key: e.key })
  return e.file ?? e.message
}

/** The connection settings cannot be used: no sign-in is possible. */
export function connectionErrorText(
  e: ConnectionError,
  lang: Lang,
  t: Translate
): ProblemText {
  return {
    text: t('auth.connectionInvalid', { where: whereText(e, lang, t) }),
    detail: e.message,
    log: true,
  }
}

/** A CA problem, found at start or at a sign-in. */
export function caProblemText(
  p: CaProblem,
  lang: Lang,
  t: Translate,
  detail?: string
): ProblemText {
  switch (p.kind) {
    case 'ca_missing':
      // Names the file to put back into the App's folder; neither the log file nor the shell's text
      return { text: t('auth.caMissing'), log: false }
    case 'ca_unusable':
      return {
        text: t('auth.caUnusable', { path: p.path, reason: p.reason }),
        detail,
        log: true,
      }
    case 'ca_expired':
      return {
        text: t('auth.caExpired', { date: dateText(p.not_after, lang) }),
        detail: detail ?? p.path,
        log: true,
      }
  }
}

/** The hint of a CA certificate that ends soon. */
export function caExpiringText(
  notAfter: string,
  lang: Lang,
  t: Translate
): string {
  return t('auth.caExpiring', { date: dateText(notAfter, lang) })
}

/** The CA problem a sign-in error carries, if it is one. */
export function caProblemOf(e: AppError): CaProblem | null {
  switch (e.kind) {
    case 'ca_missing':
      return { kind: 'ca_missing', tried: e.tried ?? [] }
    case 'ca_unusable':
      return { kind: 'ca_unusable', path: e.path ?? '', reason: e.reason ?? '' }
    case 'ca_expired':
      return {
        kind: 'ca_expired',
        path: e.path ?? '',
        not_after: e.not_after ?? '',
      }
    default:
      return null
  }
}

/**
 * The text of a sign-in error the page explains itself (connection settings, CA certificate,
 * an unverifiable server certificate, an unreachable server); `null` for the others, which the
 * error-code dictionary describes.
 */
export function signInErrorText(
  e: AppError,
  config: AppConfig | null,
  lang: Lang,
  t: Translate
): ProblemText | null {
  if (e.kind === 'connection_invalid') {
    return connectionErrorText(
      { file: e.file, key: e.key, message: e.message },
      lang,
      t
    )
  }
  const ca = caProblemOf(e)
  if (ca) return caProblemText(ca, lang, t, e.message)
  if (e.kind === 'tls') {
    return { text: t('auth.tlsFailed'), detail: e.message, log: true }
  }
  if ((e.kind === 'io' || e.kind === 'timeout') && config) {
    const ports = config.direct_addr ? [] : config.gateway_backup_ports
    const addr = config.direct_addr ?? config.gateway_addr
    return {
      text:
        ports.length > 0
          ? t('auth.unreachable', { addr, ports: ports.join(', ') })
          : t('auth.unreachableNoBackup', { addr }),
      detail: e.message,
      log: false,
    }
  }
  return null
}
