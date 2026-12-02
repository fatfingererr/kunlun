/**
 * Retries of reads.
 *
 * The SDK retries writes itself (its queue); reads are sent once, so the window's query layer
 * retries them: a read refused with a retriable code (E6100 while the data service is down,
 * E6102 while the position service does not answer, E6103 while the quote service does not
 * answer, E6003 from the gateway) or lost with the connection is asked again, waiting at least
 * the `retry_after_ms` the server suggested and otherwise 1 s doubling to 15 s.
 */
import type { AppError } from './types'

/** Most retries of one read. */
export const READ_RETRY_LIMIT = 8
/** Longest wait between two retries of a read. */
export const READ_RETRY_CAP_MS = 15_000

const TRANSPORT_KINDS = new Set(['disconnected', 'timeout', 'io'])

function asAppError(e: unknown): AppError | null {
  return e && typeof e === 'object' && 'kind' in e ? (e as AppError) : null
}

/** Whether a failed read is worth asking again (`failureCount` counts from 0). */
export function shouldRetryRead(failureCount: number, error: unknown): boolean {
  if (failureCount >= READ_RETRY_LIMIT) return false
  const e = asAppError(error)
  if (!e) return false
  if (e.error) return e.error.retriable
  if (TRANSPORT_KINDS.has(e.kind)) return true
  return e.kind === 'server' && e.retriable
}

/** Wait before retry `attemptIndex` (from 0) of a read. */
export function readRetryDelay(attemptIndex: number, error: unknown): number {
  const backoff = Math.min(
    1_000 * 2 ** Math.max(0, attemptIndex),
    READ_RETRY_CAP_MS
  )
  const suggested = asAppError(error)?.error?.retry_after_ms ?? 0
  return Math.max(backoff, suggested)
}

/** Whether an error means the session is gone and the user must sign in. */
export function isSignedOut(error: unknown): boolean {
  const e = asAppError(error)
  return (
    !!e &&
    (e.kind === 'not_logged_in' ||
      e.kind === 'closed' ||
      e.error?.code === 2205)
  )
}
