import { describe, expect, it } from 'vitest'
import {
  READ_RETRY_CAP_MS,
  READ_RETRY_LIMIT,
  isSignedOut,
  readRetryDelay,
  shouldRetryRead,
} from './query'
import type { AppError } from './types'

const e6100: AppError = {
  kind: 'server',
  message: 'x',
  retriable: true,
  code: 6100,
  error: {
    code: 6100,
    slug: 'store_unavailable',
    retriable: true,
    retry_after_ms: 1000,
    reason: 'data_unavailable',
  },
}
const e6102: AppError = {
  kind: 'server',
  message: 'x',
  retriable: true,
  code: 6102,
  error: {
    code: 6102,
    slug: 'position_unavailable',
    retriable: true,
    retry_after_ms: 20_000,
  },
}
const e2300: AppError = {
  kind: 'server',
  message: 'x',
  retriable: false,
  code: 2300,
  error: { code: 2300, slug: 'manager_permission_denied', retriable: false },
}

describe('read retries', () => {
  it('retry retriable answers and lost connections only', () => {
    expect(shouldRetryRead(0, e6100)).toBe(true)
    expect(shouldRetryRead(0, e6102)).toBe(true)
    expect(shouldRetryRead(0, e2300)).toBe(false)
    expect(
      shouldRetryRead(0, { kind: 'disconnected', message: '', retriable: true })
    ).toBe(true)
    expect(
      shouldRetryRead(0, { kind: 'timeout', message: '', retriable: true })
    ).toBe(true)
    expect(
      shouldRetryRead(0, {
        kind: 'not_logged_in',
        message: '',
        retriable: false,
      })
    ).toBe(false)
    expect(shouldRetryRead(0, new Error('x'))).toBe(false)
    expect(shouldRetryRead(READ_RETRY_LIMIT, e6100)).toBe(false)
  })

  it('wait at least retry_after_ms, otherwise 1 s doubling to the cap', () => {
    expect(
      readRetryDelay(0, { kind: 'io', message: '', retriable: true })
    ).toBe(1000)
    expect(readRetryDelay(1, e6100)).toBe(2000)
    expect(readRetryDelay(3, e6100)).toBe(8000)
    expect(readRetryDelay(10, e6100)).toBe(READ_RETRY_CAP_MS)
    expect(readRetryDelay(0, e6102)).toBe(20_000)
  })

  it('know when the session is gone', () => {
    expect(
      isSignedOut({ kind: 'not_logged_in', message: '', retriable: false })
    ).toBe(true)
    expect(isSignedOut({ kind: 'closed', message: '', retriable: false })).toBe(
      true
    )
    expect(isSignedOut(e6100)).toBe(false)
  })
})
