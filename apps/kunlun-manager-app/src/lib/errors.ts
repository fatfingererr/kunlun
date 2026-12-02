/**
 * Error texts for the window, from the error-code dictionary (`i18n/error-codes.json`).
 *
 * The dictionary covers every code a manager operation or a manager sign-in can answer with
 * (the Manager-audience codes of kunlun-common's error catalog and the login, protocol and
 * gateway codes the manager path uses), the `reason` values those errors carry, and the error
 * kinds of the SDK. The shell's tests check it against the Rust catalog.
 */
import dictionary from '@/i18n/error-codes.json'
import type { AppError, Lang, ManagerError } from './types'

type Texts = { en: string; 'zh-CN': string }
type CodeEntry = Texts & { slug: string; retriable: boolean; hint?: Texts }
type Dictionary = {
  codes: Record<string, CodeEntry>
  reasons: Record<string, Texts>
  kinds: Record<string, Texts>
}

export const errorDictionary = dictionary as Dictionary

/** The dictionary entry of a code, if there is one. */
export function codeEntry(
  code: number | null | undefined
): CodeEntry | undefined {
  if (code === null || code === undefined) return undefined
  return errorDictionary.codes[String(code)]
}

/** The text of a `reason` value, or the value itself when unknown. */
export function reasonText(
  reason: string | null | undefined,
  lang: Lang
): string | undefined {
  if (!reason) return undefined
  return errorDictionary.reasons[reason]?.[lang] ?? reason
}

/** An error as the window shows it. */
export type ErrorDescription = {
  /** What happened, in the user's language. */
  title: string
  /** The reason, when the error names one. */
  reason?: string
  /** What happens next, for errors that are retried. */
  hint?: string
  /** `E1234` when the error has a catalog code. */
  code?: string
  /** The server's own message (English), for the details. */
  detail?: string
  /** Whether trying again can succeed. */
  retriable: boolean
}

function describeManager(e: ManagerError, lang: Lang): ErrorDescription {
  const entry = codeEntry(e.code)
  return {
    title: entry?.[lang] ?? e.message ?? e.slug,
    reason: reasonText(e.reason, lang),
    hint: entry?.hint?.[lang],
    code: `E${String(e.code).padStart(4, '0')}`,
    detail: e.message ?? undefined,
    retriable: e.retriable,
  }
}

/** Describes an error of a command. */
export function describeError(e: AppError, lang: Lang): ErrorDescription {
  const kind = errorDictionary.kinds[e.kind]?.[lang]
  if (
    e.kind === 'retry_timed_out' ||
    e.kind === 'login_rejected' ||
    e.kind === 'server'
  ) {
    if (e.error) {
      const d = describeManager(e.error, lang)
      if (e.kind === 'retry_timed_out') {
        return {
          ...d,
          title: kind ?? e.message,
          reason: d.title,
          hint: undefined,
          retriable: false,
        }
      }
      return d
    }
  }
  if (e.error) return describeManager(e.error, lang)
  return {
    title: kind ?? e.message,
    detail: e.message,
    retriable: e.retriable,
  }
}

/** One line for a toast: the title, the reason and the code. */
export function errorLine(e: AppError, lang: Lang): string {
  const d = describeError(e, lang)
  const parts = [d.title]
  if (d.reason && d.reason !== d.title) parts.push(`(${d.reason})`)
  if (d.code) parts.push(`[${d.code}]`)
  return parts.join(' ')
}

/** The server's error code of a command error, if any. */
export function errorCode(e: unknown): number | undefined {
  if (e && typeof e === 'object') {
    const a = e as AppError
    return a.error?.code ?? a.code ?? undefined
  }
  return undefined
}
