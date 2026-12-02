import { useCallback, useState } from 'react'

/**
 * The settings version the open edits of a risk page are based on.
 *
 * Every write of an account's risk settings names the version it is based on (E4103 otherwise).
 * An edit takes the version shown when it starts (`begin`) and keeps it while the page refreshes,
 * so a change made elsewhere meanwhile shows as stale instead of being overwritten unseen. A
 * write of this page moves the other edits based on the version it replaced to the version it
 * produced (`written`); `reload` takes the latest version for an edit after the user has seen it.
 */
export type VersionLock = {
  /** The version shown. */
  current: number | undefined
  /** The version a write of the edit `key` names. */
  versionOf: (key: string) => number | undefined
  /** The version the edit `key` is based on, when an older one than the version shown. */
  staleFrom: (key: string) => number | null
  begin: (key: string) => void
  end: (key: string) => void
  written: (from: number, to: number) => void
  reload: (key: string) => Promise<void>
}

export function useVersionLock(
  current: number | undefined,
  refetch: () => Promise<number | undefined>
): VersionLock {
  const [bases, setBases] = useState<Record<string, number>>({})

  const begin = useCallback(
    (key: string) => {
      if (current === undefined) return
      setBases((b) => (key in b ? b : { ...b, [key]: current }))
    },
    [current]
  )

  const end = useCallback((key: string) => {
    setBases((b) => {
      if (!(key in b)) return b
      const next = { ...b }
      delete next[key]
      return next
    })
  }, [])

  const written = useCallback((from: number, to: number) => {
    if (to !== from + 1) return
    setBases((b) =>
      Object.fromEntries(
        Object.entries(b).map(([k, v]) => [k, v === from ? to : v])
      )
    )
  }, [])

  const reload = useCallback(
    async (key: string) => {
      const v = await refetch()
      if (v === undefined) return
      setBases((b) => (key in b ? { ...b, [key]: v } : b))
    },
    [refetch]
  )

  return {
    current,
    versionOf: (key) => bases[key] ?? current,
    staleFrom: (key) =>
      key in bases && current !== undefined && bases[key] !== current
        ? bases[key]
        : null,
    begin,
    end,
    written,
    reload,
  }
}
