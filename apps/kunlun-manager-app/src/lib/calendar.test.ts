import { describe, expect, it } from 'vitest'
import {
  adminCommands,
  alertKey,
  alertNote,
  alertText,
  crossCheckTone,
  highestAlertLevel,
  levelTone,
  literalKey,
  literalText,
  outcomeTone,
  shortHash,
  stateTone,
  watchedYear,
  watchedYearLine,
  weekdayOf,
  yearOf,
  yearRows,
  yearStateText,
  type LiteralGroup,
} from './calendar'
import type { CalendarAlert, CalendarStatus } from './types'

/** UTC unix microseconds of a Shanghai wall-clock time. */
const shanghai = (y: number, m: number, d: number, h = 12) =>
  Date.UTC(y, m - 1, d, h - 8) * 1000

/** The status of 16 December 2026: 2026 applied, 2027 not published yet. */
function status(over: Partial<CalendarStatus> = {}): CalendarStatus {
  return {
    market: 'cna',
    as_of_us: shanghai(2026, 12, 16),
    enabled: true,
    calendar_version: 3,
    sha256: 'sha256:0123456789abcdef0123',
    version_applied_us: shanghai(2026, 12, 3, 20),
    years: [
      {
        year: 2026,
        state: 'applied',
        revision: 2,
        source: 'sse',
        decided_by: 'auto',
        applied_us: shanghai(2026, 12, 3, 20),
        holiday_count: 19,
        cross_check: 'szse_match',
        replaced_source: 'file',
      },
      { year: 2027, state: 'missing', provisional: ['2027-01-01'] },
    ],
    pending: [],
    last_run: {
      trigger: 'december_daily',
      started_us: shanghai(2026, 12, 15, 20),
      finished_us: shanghai(2026, 12, 15, 20),
      outcome: 'unchanged',
      requests: 3,
      detail: '',
    },
    next_run_us: shanghai(2026, 12, 16, 20),
    retry: null,
    alerts: [
      {
        event: 'calendar.next_year.missing',
        level: 'warn',
        since_us: shanghai(2026, 12, 15, 0),
        detail: '2027 has no applied version yet',
      },
    ],
    overrides: [],
    upcoming_holidays: ['2027-01-01'],
    ...over,
  }
}

const alert = (event: string, level: string): CalendarAlert => ({
  event,
  level,
  since_us: 1,
  detail: '',
})

describe('years of the calendar', () => {
  it('are counted in the market zone', () => {
    // 2026-12-31 16:30 UTC is already 2027 in Shanghai.
    const us = Date.UTC(2026, 11, 31, 16, 30) * 1000
    expect(yearOf(us)).toBe(2027)
    expect(yearOf(us, 'UTC')).toBe(2026)
  })

  it('list last year, this year, next year and every year of the status', () => {
    const rows = yearRows(
      status({
        years: [{ year: 2028, state: 'pending_admin' }, ...status().years],
      })
    )
    expect(rows.map((r) => [r.year, r.state])).toEqual([
      [2025, 'missing'],
      [2026, 'applied'],
      [2027, 'missing'],
      [2028, 'pending_admin'],
    ])
    expect(rows[2].provisional).toEqual(['2027-01-01'])
  })

  it('watch next year, or this year while it has no applied version', () => {
    expect(watchedYear(status()).year).toBe(2027)
    const january = status({
      as_of_us: shanghai(2027, 1, 2),
      years: [
        { year: 2026, state: 'applied' },
        { year: 2027, state: 'waiting_szse' },
        { year: 2028, state: 'missing' },
      ],
    })
    expect(watchedYear(january)).toMatchObject({
      year: 2027,
      state: 'waiting_szse',
    })
    const applied = status({
      as_of_us: shanghai(2027, 1, 2),
      years: [
        { year: 2027, state: 'applied' },
        { year: 2028, state: 'missing' },
      ],
    })
    expect(watchedYear(applied).year).toBe(2028)
  })

  it('show the watched year on the dashboard with its provisional closures', () => {
    expect(watchedYearLine('zh-CN', status())).toBe(
      '2027 年：尚未公布（暂定休市：2027-01-01）'
    )
    expect(watchedYearLine('en', status())).toBe(
      '2027: Not published (Provisionally closed: 2027-01-01)'
    )
    expect(
      yearStateText('zh-CN', { year: 2027, state: 'applied', revision: 1 })
    ).toBe('已生效')
    expect(yearStateText('en', { year: 2027, state: 'something_new' })).toBe(
      'something_new'
    )
  })
})

describe('literals of the status', () => {
  it('have texts in both languages for every value kunlun-quote sends', () => {
    const values: [LiteralGroup, string[]][] = [
      ['state', ['applied', 'waiting_szse', 'pending_admin', 'missing']],
      ['source', ['sse', 'import', 'file']],
      [
        'crossCheck',
        [
          'szse_match',
          'szse_mismatch',
          'szse_unpublished',
          'szse_unavailable',
          'skipped',
        ],
      ],
      ['trigger', ['monthly', 'december_daily', 'startup', 'manual', 'retry']],
      [
        'outcome',
        ['ok', 'unchanged', 'failed', 'layout_changed', 'parse_failed'],
      ],
      [
        'reason',
        [
          'szse_unavailable',
          'szse_mismatch',
          'not_cross_checked',
          'removes_dates',
          'adds_dates',
          'auto_apply_off',
        ],
      ],
      ['level', ['info', 'warn', 'error']],
      ['decidedBy', ['auto']],
    ]
    for (const [group, list] of values) {
      for (const v of list) {
        expect(literalKey(group, v), `${group}.${v}`).toBeDefined()
        expect(literalText('zh-CN', group, v)).not.toBe(v)
      }
    }
    for (const event of [
      'calendar.next_year.missing',
      'calendar.pending',
      'calendar.mismatch',
      'calendar.fetch.failed',
      'calendar.layout.changed',
      'calendar.applied',
    ]) {
      expect(alertKey(event), event).toBeDefined()
    }
  })

  it('show unknown values as they are', () => {
    expect(literalText('en', 'state', 'missing')).toBe('Not published')
    expect(literalText('zh-CN', 'source', 'sse')).toBe('上交所通知')
    expect(literalText('en', 'decidedBy', 'operator1')).toBe('operator1')
    expect(literalText('en', 'outcome', 'new_outcome')).toBe('new_outcome')
    expect(literalText('en', 'source', undefined)).toBe('—')
    expect(alertKey('calendar.next_year.missing')).toBe(
      'calendar.alert.next_year_missing'
    )
    expect(alertText('zh-CN', 'calendar.fetch.failed')).toBe('抓取失败')
    expect(alertText('en', 'calendar.something.new')).toBe(
      'calendar.something.new'
    )
  })

  it('note the provisional closures with the missing-year alert', () => {
    const s = status()
    expect(alertNote('zh-CN', s, s.alerts[0])).toBe('暂定休市：2027-01-01')
    expect(
      alertNote('en', s, alert('calendar.pending', 'warn'))
    ).toBeUndefined()
    const noProvisional = status({
      years: [
        { year: 2026, state: 'applied' },
        { year: 2027, state: 'missing' },
      ],
    })
    expect(alertNote('en', noProvisional, s.alerts[0])).toBeUndefined()
  })

  it('show dates with their weekday and hashes shortened', () => {
    expect(weekdayOf('2027-01-01', 'en')).toBe('Fri')
    expect(weekdayOf('2027-01-01', 'zh-CN')).toBe('周五')
    expect(weekdayOf('2027-13-01', 'en')).toBe('')
    expect(weekdayOf('20270101', 'en')).toBe('')
    expect(shortHash('sha256:0123456789abcdef0123')).toBe(
      'sha256:0123456789ab…'
    )
    expect(shortHash('sha256:abc')).toBe('sha256:abc')
    expect(shortHash('')).toBe('—')
  })
})

describe('alert levels and tones', () => {
  it('rank the alerts in force', () => {
    expect(highestAlertLevel([])).toBeNull()
    expect(highestAlertLevel([alert('a', 'info'), alert('b', 'warn')])).toBe(
      'warn'
    )
    expect(
      highestAlertLevel([
        alert('a', 'warn'),
        alert('b', 'error'),
        alert('c', 'info'),
      ])
    ).toBe('error')
    expect(highestAlertLevel([alert('a', 'critical')])).toBe('critical')
    expect(
      highestAlertLevel([alert('a', 'critical'), alert('b', 'error')])
    ).toBe('error')
  })

  it('give each state a tone', () => {
    expect(levelTone(null)).toBe('ok')
    expect(levelTone('error')).toBe('bad')
    expect(levelTone('warn')).toBe('warn')
    expect(levelTone('info')).toBe('info')
    expect(levelTone('critical')).toBe('warn')
    expect(stateTone('applied')).toBe('ok')
    expect(stateTone('waiting_szse')).toBe('info')
    expect(stateTone('pending_admin')).toBe('warn')
    expect(stateTone('missing')).toBe('muted')
    expect(crossCheckTone('szse_match')).toBe('ok')
    expect(crossCheckTone('szse_mismatch')).toBe('bad')
    expect(crossCheckTone(undefined)).toBe('muted')
    expect(outcomeTone('unchanged')).toBe('ok')
    expect(outcomeTone('parse_failed')).toBe('bad')
  })
})

describe('the admin commands', () => {
  const pending = status({
    pending: [
      {
        year: 2027,
        revision: 2,
        created_us: shanghai(2026, 12, 22, 20),
        reason: 'szse_mismatch',
        cross_check: 'szse_mismatch',
        added: ['2027-01-01', '2027-02-08'],
        removed: [],
        source_url: 'https://example.invalid/x.shtml',
        notice_title: '关于上海证券交易所2027年部分节假日休市安排的通知',
      },
    ],
    overrides: [
      {
        id: 1796311800000000,
        date: '2027-07-21',
        closed: true,
        reason: 'typhoon',
        actor: 'operator1',
        created_us: 1796311800000000,
      },
    ],
  })

  it('fill in the year and the version of each pending version', () => {
    const cmds = adminCommands(pending)
    expect(cmds.map((c) => c.label)).toEqual([
      'calendar.cmd.status',
      'calendar.cmd.check',
      'calendar.cmd.apply',
      'calendar.cmd.reject',
      'calendar.cmd.import',
      'calendar.cmd.override',
      'calendar.cmd.revoke',
    ])
    const command = (label: string) =>
      cmds.find((c) => c.label === label)?.command
    expect(command('calendar.cmd.status')).toBe(
      'curl -s http://127.0.0.1:9131/admin/calendar'
    )
    expect(command('calendar.cmd.check')).toBe(
      'curl -X POST http://127.0.0.1:9131/admin/calendar/check'
    )
    expect(command('calendar.cmd.apply')).toBe(
      "curl -X POST 'http://127.0.0.1:9131/admin/calendar/apply?year=2027&revision=2'"
    )
    expect(command('calendar.cmd.reject')).toBe(
      "curl -X POST 'http://127.0.0.1:9131/admin/calendar/reject?year=2027&revision=2'"
    )
    expect(command('calendar.cmd.revoke')).toBe(
      "curl -X POST 'http://127.0.0.1:9131/admin/calendar/override/revoke?id=1796311800000000'"
    )
    expect(cmds[2].vars).toEqual({ year: 2027, revision: 2 })
    expect(cmds[6].vars).toEqual({ date: '2027-07-21' })
  })

  it('name the signed-in admin as the actor', () => {
    const cmds = adminCommands(pending, 'operator1')
    expect(cmds[2].command).toBe(
      "curl -X POST 'http://127.0.0.1:9131/admin/calendar/apply?year=2027&revision=2&actor=operator1'"
    )
    expect(cmds[1].command).toBe(
      'curl -X POST http://127.0.0.1:9131/admin/calendar/check'
    )
    const body = (c: string) =>
      JSON.parse(/-d '(.*)'$/.exec(c)?.[1] ?? 'null') as Record<string, unknown>
    expect(body(cmds[4].command)).toEqual({
      year: 2027,
      text: 'YYYY-MM-DD\nYYYY-MM-DD',
      actor: 'operator1',
    })
    expect(cmds[4].command).toContain(
      "-H 'Content-Type: application/json' -d '"
    )
    expect(body(cmds[5].command)).toEqual({
      date: 'YYYY-MM-DD',
      closed: true,
      reason: '<reason>',
      actor: 'operator1',
    })
    // A name that is not a valid username is left out; kunlun-quote records `admin`.
    expect(adminCommands(pending, "a b'c")[2].command).not.toContain('actor')
  })

  it('follow the state of the calendar', () => {
    const quiet = adminCommands(
      status({
        next_run_us: null,
        years: [
          { year: 2025, state: 'missing' },
          { year: 2026, state: 'applied' },
          { year: 2027, state: 'applied' },
        ],
      })
    )
    // No crawling, nothing pending, no missing year from this year on, no emergency change.
    expect(quiet.map((c) => c.label)).toEqual([
      'calendar.cmd.status',
      'calendar.cmd.override',
    ])
  })
})
