import { describe, expect, it } from 'vitest'
import {
  hasSecret,
  loadQueue,
  queueStorageKey,
  sanitizeSnapshot,
  saveQueue,
  type KeyValueStore,
} from './queue-persist'
import type { QueueEntry, QueueSnapshot } from './types'

class MapStore implements KeyValueStore {
  map = new Map<string, string>()
  getItem(k: string) {
    return this.map.get(k) ?? null
  }
  setItem(k: string, v: string) {
    this.map.set(k, v)
  }
  removeItem(k: string) {
    this.map.delete(k)
  }
}

function entry(id: string, over: Partial<QueueEntry> = {}): QueueEntry {
  return {
    request_id: id,
    op: 'account.update',
    target: 'B0010000001',
    state: 'retrying',
    attempt: 2,
    next_at_ms: 1,
    reason: 'data_unavailable',
    created_at_ms: 1_762_300_000_000,
    deadline_ms: 1_762_300_600_000,
    stoppable: true,
    resumable: true,
    call: {
      op: 'account.update',
      params: { full_account: 'B0010000001', version: 2, name: 'N' },
      request_id: id,
    },
    ...over,
  }
}

function snapshot(entries: QueueEntry[]): QueueSnapshot {
  return { version: 1, saved_at_ms: 5, entries }
}

const KEY = '127.0.0.1:8888|admin'

describe('keeping the retry queue', () => {
  it('keeps the shell snapshot under the user key and returns it', () => {
    const s = new MapStore()
    const snap = snapshot([entry('r-1'), entry('r-2', { state: 'in_doubt' })])
    saveQueue(s, KEY, JSON.stringify(snap))
    expect([...s.map.keys()]).toEqual([queueStorageKey(KEY)])
    const back = JSON.parse(loadQueue(s, KEY)!) as QueueSnapshot
    expect(back.entries.map((e) => e.request_id)).toEqual(['r-1', 'r-2'])
    expect(loadQueue(s, '127.0.0.1:8888|mgr01')).toBeNull()
  })

  it('never writes a password or a token', () => {
    const s = new MapStore()
    const withPw = entry('r-pw', {
      op: 'account.reset_password',
      call: {
        op: 'account.reset_password',
        params: { full_account: 'B0010000001', password: 'a-secret-pw-1' },
        request_id: 'r-pw',
      },
    })
    const withToken = entry('r-tok', {
      call: { params: { resume_token: 'abc' } },
    })
    saveQueue(
      s,
      KEY,
      JSON.stringify(snapshot([withPw, withToken, entry('r-ok')]))
    )
    const text = s.getItem(queueStorageKey(KEY))!
    expect(text).not.toContain('a-secret-pw-1')
    expect(text).not.toContain('abc')
    const kept = JSON.parse(text) as QueueSnapshot
    const pw = kept.entries.find((e) => e.request_id === 'r-pw')!
    expect(pw.call).toBeUndefined()
    expect(pw.resumable).toBe(false)
    expect(
      kept.entries.find((e) => e.request_id === 'r-ok')!.call
    ).toBeDefined()
  })

  it('drops settled entries and removes an empty queue', () => {
    const s = new MapStore()
    saveQueue(s, KEY, JSON.stringify(snapshot([entry('r-1')])))
    saveQueue(
      s,
      KEY,
      JSON.stringify(
        snapshot([
          entry('r-1', { state: 'done' }),
          entry('r-2', { state: 'failed' }),
        ])
      )
    )
    expect(s.map.size).toBe(0)
    const kept = sanitizeSnapshot(
      snapshot([
        entry('a', { state: 'timed_out' }),
        entry('b', { state: 'done' }),
      ])
    )
    expect(kept.entries.map((e) => e.request_id)).toEqual(['a'])
  })

  it('ignores text that is not a snapshot of this version', () => {
    const s = new MapStore()
    saveQueue(s, KEY, 'not json')
    saveQueue(
      s,
      KEY,
      JSON.stringify({ version: 2, saved_at_ms: 0, entries: [entry('x')] })
    )
    expect(s.map.size).toBe(0)
    s.setItem(queueStorageKey(KEY), '{broken')
    expect(loadQueue(s, KEY)).toBeNull()
    expect(s.map.size).toBe(0)
  })

  it('finds secrets the way the SDK does', () => {
    expect(hasSecret({ old_password: 'x' })).toBe(true)
    expect(hasSecret({ first_manager: { password: 'x' } })).toBe(true)
    expect(hasSecret({ password: null })).toBe(false)
    expect(hasSecret({ token: 't' })).toBe(true)
    expect(hasSecret({ list: [{ reset_token: 't' }] })).toBe(true)
    expect(hasSecret({ name: 'password manager' })).toBe(false)
  })
})
