import { describe, expect, it } from 'vitest'
import {
  codeEntry,
  describeError,
  errorCode,
  errorDictionary,
  errorLine,
  reasonText,
} from './errors'
import type { AppError, ManagerError } from './types'

/** Every code of kunlun-common's error catalog with the Manager audience, and the login,
 * protocol, gateway and system codes the manager path answers with. The shell's Rust test
 * checks the same list against the catalog itself. */
const MANAGER_CODES = [
  2300, 2301, 2302, 4100, 4101, 4102, 4103, 4104, 5100, 5101, 5102, 6100, 6101,
  6102, 6103, 9200, 9203, 9204,
]
const PATH_CODES = [
  2200, 2201, 2205, 4004, 4005, 6002, 6003, 9000, 9002, 9201, 9202,
]

function server(e: Partial<ManagerError> & { code: number }): AppError {
  return {
    kind: 'server',
    message: e.message ?? '',
    retriable: e.retriable ?? false,
    code: e.code,
    error: {
      slug: codeEntry(e.code)?.slug ?? 'x',
      retriable: false,
      ...e,
    } as ManagerError,
  }
}

describe('the error-code dictionary', () => {
  it('covers every code a manager can see, in both languages', () => {
    for (const c of [...MANAGER_CODES, ...PATH_CODES]) {
      const e = codeEntry(c)
      expect(e, `E${c}`).toBeDefined()
      expect(e!.en.length, `E${c} en`).toBeGreaterThan(0)
      expect(e!['zh-CN'].length, `E${c} zh-CN`).toBeGreaterThan(0)
    }
  })

  it('gives every retriable code a hint', () => {
    for (const [code, e] of Object.entries(errorDictionary.codes)) {
      if (e.retriable) {
        expect(e.hint?.en, code).toBeTruthy()
        expect(e.hint?.['zh-CN'], code).toBeTruthy()
      }
    }
    expect(codeEntry(6100)?.retriable).toBe(true)
    expect(codeEntry(6102)?.retriable).toBe(true)
    expect(codeEntry(6103)?.retriable).toBe(true)
    expect(codeEntry(5100)?.retriable).toBe(false)
  })

  it('has both languages for every reason and kind', () => {
    for (const [k, v] of [
      ...Object.entries(errorDictionary.reasons),
      ...Object.entries(errorDictionary.kinds),
    ]) {
      expect(v.en, k).toBeTruthy()
      expect(v['zh-CN'], k).toBeTruthy()
    }
  })
})

describe('describing errors', () => {
  it('uses the code, the reason and the hint', () => {
    const d = describeError(
      server({
        code: 6100,
        retriable: true,
        reason: 'data_unavailable',
        retry_after_ms: 1000,
        message: 'Data service is unavailable',
      }),
      'zh-CN'
    )
    expect(d.title).toBe(codeEntry(6100)!['zh-CN'])
    expect(d.reason).toBe('数据服务不可用')
    expect(d.hint).toBe(codeEntry(6100)!.hint!['zh-CN'])
    expect(d.code).toBe('E6100')
    expect(d.retriable).toBe(true)
  })

  it('names the service by the code and keeps the reason neutral', () => {
    for (const reason of ['not_connected', 'no_answer', 'unsupported']) {
      const d = describeError(
        server({ code: 6103, retriable: true, reason, retry_after_ms: 2000 }),
        'en'
      )
      expect(d.title).toBe('The quote service did not answer in time.')
      expect(d.reason).toBe(errorDictionary.reasons[reason].en)
      expect(d.reason).not.toMatch(/position/)
      expect(d.hint).toBe(codeEntry(6103)!.hint!.en)
    }
  })

  it('describes queue and transport errors by their kind', () => {
    const full: AppError = {
      kind: 'queue_full',
      message: 'system paused, try later',
      retriable: true,
    }
    expect(describeError(full, 'en').title).toMatch(/System paused/)
    const timedOut: AppError = {
      kind: 'retry_timed_out',
      message: 'x',
      retriable: false,
      error: { code: 6100, slug: 'store_unavailable', retriable: true },
    }
    const d = describeError(timedOut, 'en')
    expect(d.title).toBe(errorDictionary.kinds.retry_timed_out.en)
    expect(d.reason).toBe(codeEntry(6100)!.en)
    expect(d.retriable).toBe(false)
    expect(
      describeError({ kind: 'weird', message: 'raw', retriable: false }, 'en')
        .title
    ).toBe('raw')
  })

  it('makes one line for a toast and finds the code', () => {
    const e = server({ code: 4005, reason: 'account_not_empty', message: 'x' })
    expect(errorLine(e, 'en')).toBe(
      `${codeEntry(4005)!.en} (${reasonText('account_not_empty', 'en')}) [E4005]`
    )
    expect(errorCode(e)).toBe(4005)
    expect(
      errorCode({ kind: 'io', message: '', retriable: true })
    ).toBeUndefined()
    expect(reasonText('something_new', 'en')).toBe('something_new')
  })
})
