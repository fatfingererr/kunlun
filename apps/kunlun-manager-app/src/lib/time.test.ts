import { describe, expect, it } from 'vitest'
import { optionalPasswordOk, passwordProblem } from './password'
import {
  dayToUs,
  formatDay,
  formatDaySlashed,
  formatMonthDay,
  formatMonthDayTimeUs,
  formatMs,
  formatUs,
  secondsUntil,
  weekdayName,
  weekdayOf,
} from './time'

describe('times', () => {
  it('show server microseconds in the display zone', () => {
    // 2026-11-05 00:30:00 UTC is 08:30 in Shanghai.
    const us = Date.UTC(2026, 10, 5, 0, 30, 0) * 1000
    expect(formatUs(us, 'en', 'Asia/Shanghai')).toBe('2026-11-05 08:30:00')
    expect(formatUs(us, 'zh-CN', 'UTC')).toBe('2026-11-05 00:30:00')
    expect(formatMs(null)).toBe('—')
    expect(formatDay(20261105)).toBe('2026-11-05')
    expect(formatDay(null)).toBe('—')
  })

  it('show a recent time as month, day, hour and minute', () => {
    // 2026-11-05 06:55:30 UTC is 14:55 in Shanghai.
    const us = Date.UTC(2026, 10, 5, 6, 55, 30) * 1000
    expect(formatMonthDayTimeUs(us, 'Asia/Shanghai')).toBe('11/5 14:55')
    // Midnight is 00, not 24; 2026-12-31 16:05 UTC is 00:05 on New Year's Day in Shanghai.
    const midnight = Date.UTC(2026, 11, 31, 16, 5) * 1000
    expect(formatMonthDayTimeUs(midnight, 'Asia/Shanghai')).toBe('1/1 00:05')
    expect(formatMonthDayTimeUs(undefined)).toBe('—')
    expect(formatMonthDayTimeUs(0)).toBe('—')
  })

  it('turn calendar days of the display zone into a microsecond range', () => {
    expect(dayToUs('2026-11-05', false, 'Asia/Shanghai')).toBe(
      Date.UTC(2026, 10, 4, 16) * 1000
    )
    expect(dayToUs('2026-11-05', true, 'Asia/Shanghai')).toBe(
      Date.UTC(2026, 10, 5, 16) * 1000 - 1
    )
    expect(dayToUs('2026-11-05', false, 'UTC')).toBe(
      Date.UTC(2026, 10, 5) * 1000
    )
    expect(dayToUs('', false)).toBeUndefined()
    expect(dayToUs('5.11.2026', false)).toBeUndefined()
  })

  it('show a trading day with slashes, as month and day, and its weekday', () => {
    expect(formatDaySlashed(20261127)).toBe('2026/11/27')
    expect(formatMonthDay(20261105)).toBe('11/05')
    expect([formatDaySlashed(null), formatMonthDay(undefined)]).toEqual([
      '—',
      '—',
    ])
    expect([
      weekdayName(20261127, 'zh-CN'),
      weekdayName(20261129, 'zh-CN'),
      weekdayName(20261130, 'en'),
    ]).toEqual(['五', '日', 'Mon'])
    expect([weekdayOf(20260230), weekdayName(20261332, 'en')]).toEqual([
      null,
      null,
    ])
  })

  it('count down whole seconds', () => {
    expect(secondsUntil(10_500, 10_000)).toBe(1)
    expect(secondsUntil(10_000, 12_000)).toBe(0)
    expect(secondsUntil(null, 0)).toBe(0)
  })
})

describe('password rules', () => {
  it('follow the password policy', () => {
    expect(passwordProblem('old-password-1', 'short', 'short')).toBe(
      'auth.pwTooShort'
    )
    expect(
      passwordProblem('old-password-1', 'new-password-1', 'new-password-2')
    ).toBe('auth.pwMismatch')
    expect(
      passwordProblem('same-password-1', 'same-password-1', 'same-password-1')
    ).toBe('auth.pwSame')
    expect(
      passwordProblem(
        'old-password-1',
        '密码密码密码密码密码',
        '密码密码密码密码密码'
      )
    ).toBeNull()
    expect(optionalPasswordOk('')).toBe(true)
    expect(optionalPasswordOk('too-short')).toBe(false)
    expect(optionalPasswordOk('long-enough-1')).toBe(true)
  })
})
