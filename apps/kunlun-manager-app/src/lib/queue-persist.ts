/**
 * Keeping the retry queue between runs of the App.
 *
 * Every change of the shell's retry queue arrives with the snapshot's JSON text
 * (`QueueSnapshot::to_json`); it is kept in local storage under the user's queue key
 * (`<address>|<username>`), so a queue is only ever restored for the user and the system that
 * created it. After the next sign-in of that user the text goes back to the shell
 * (`restore_queue`): entries younger than the retry time limit resume, older ones are only
 * shown.
 *
 * The SDK already leaves out the parameters of a call that holds a password or a token; the
 * same rule is applied again here before anything is written, and settled entries (done,
 * failed) are never kept.
 */
import type { QueueEntry, QueueSnapshot } from './types'

/** The snapshot format the shell writes and reads. */
export const QUEUE_SNAPSHOT_VERSION = 1

const PREFIX = 'kunlun.manager.queue:'

/** The part of `Storage` used here (local storage in the window, a map in tests). */
export interface KeyValueStore {
  getItem(key: string): string | null
  setItem(key: string, value: string): void
  removeItem(key: string): void
}

/** Storage key of a user's queue. */
export function queueStorageKey(queueKey: string): string {
  return PREFIX + queueKey
}

function isSecretKey(key: string): boolean {
  return key.includes('password') || key === 'token' || key.endsWith('_token')
}

/** Whether a JSON value holds a non-null password or token anywhere. */
export function hasSecret(value: unknown): boolean {
  if (Array.isArray(value)) return value.some(hasSecret)
  if (value && typeof value === 'object') {
    return Object.entries(value as Record<string, unknown>).some(
      ([k, v]) =>
        (isSecretKey(k) && v !== null && v !== undefined) || hasSecret(v)
    )
  }
  return false
}

function isSnapshot(v: unknown): v is QueueSnapshot {
  if (!v || typeof v !== 'object') return false
  const s = v as QueueSnapshot
  return (
    s.version === QUEUE_SNAPSHOT_VERSION &&
    Array.isArray(s.entries) &&
    s.entries.every(
      (e) => e && typeof e.request_id === 'string' && typeof e.op === 'string'
    )
  )
}

/** The snapshot without settled entries and without parameters that hold a secret. */
export function sanitizeSnapshot(s: QueueSnapshot): QueueSnapshot {
  const entries: QueueEntry[] = s.entries
    .filter((e) => e.state !== 'done' && e.state !== 'failed')
    .map((e) => {
      if (e.call !== undefined && hasSecret(e.call)) {
        const copy = { ...e, resumable: false }
        delete copy.call
        return copy
      }
      return e
    })
  return { ...s, entries }
}

/** Keeps a queue snapshot (its JSON text from the shell); an empty queue removes the key. */
export function saveQueue(
  store: KeyValueStore,
  queueKey: string,
  json: string
): void {
  let parsed: unknown
  try {
    parsed = JSON.parse(json)
  } catch {
    return
  }
  if (!isSnapshot(parsed)) return
  const clean = sanitizeSnapshot(parsed)
  const key = queueStorageKey(queueKey)
  if (clean.entries.length === 0) {
    store.removeItem(key)
  } else {
    store.setItem(key, JSON.stringify(clean))
  }
}

/** The kept queue of a user as JSON text for the shell, or `null` when there is none. */
export function loadQueue(
  store: KeyValueStore,
  queueKey: string
): string | null {
  const key = queueStorageKey(queueKey)
  const text = store.getItem(key)
  if (!text) return null
  try {
    const parsed: unknown = JSON.parse(text)
    if (isSnapshot(parsed)) {
      const clean = sanitizeSnapshot(parsed)
      return clean.entries.length > 0 ? JSON.stringify(clean) : null
    }
  } catch {
    // Unreadable text is dropped below.
  }
  store.removeItem(key)
  return null
}

/** Local storage, or `null` where the window has none. */
export function browserStore(): KeyValueStore | null {
  try {
    return typeof localStorage === 'undefined' ? null : localStorage
  } catch {
    return null
  }
}
