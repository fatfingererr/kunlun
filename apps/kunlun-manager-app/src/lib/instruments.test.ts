import { describe, expect, it } from 'vitest'
import {
  BOARD_NAMES,
  boardCountsText,
  boardName,
  dayTone,
  FLAG_NAMES,
  flagNames,
  flagTexts,
  followName,
  formatInstrumentPrice,
  headFreshMs,
  INSTRUMENT_RETRY_MS,
  instrumentIndex,
  instrumentKey,
  instrumentLabel,
  instrumentText,
  isComplete,
  lastReadAt,
  LIMIT_SOURCE_NAMES,
  limitSourceName,
  newestReadyDay,
  nextReadAt,
  readInstrumentDay,
  readyDays,
  retriesLater,
  retryIntervalMs,
  searchInstruments,
  searchKey,
  shanghaiDayNumber,
  STATUS_NAMES,
  statusName,
  taskInstrumentLabel,
  todayStatus,
  todayTone,
  type InstrumentListParams,
  type InstrumentTextGroup,
  type TodayStatus,
} from './instruments'
import type { InstrumentDay, InstrumentListView, InstrumentView } from './types'

/** Unix milliseconds of a Shanghai wall-clock time (UTC+8, no daylight saving time). */
const shanghai = (y: number, m: number, d: number, h: number, min = 0, s = 0) =>
  Date.UTC(y, m - 1, d, h - 8, min, s)

const row = (
  symbol: string,
  name: string,
  over: Partial<InstrumentView> = {}
): InstrumentView => ({
  symbol,
  exchange: symbol.startsWith('6') ? 1 : 2,
  board: symbol.startsWith('688')
    ? 2
    : symbol.startsWith('6')
      ? 1
      : symbol.startsWith('3')
        ? 4
        : 3,
  name,
  status: 1,
  flags: 0,
  prev_close: '10.00',
  limit_up: '11.00',
  limit_down: '9.00',
  limit_source: 2,
  limit_pct: 10,
  min_qty: 100,
  qty_step: 100,
  list_date: 20100101,
  total_shares: 1000000,
  float_shares: 900000,
  industry: '银行Ⅱ',
  ...over,
})

/** A realistic slice of a day: full-width and double-spaced names, ST, *ST, C/-U, no limit. */
const ROWS: InstrumentView[] = [
  row('000002', '万  科Ａ'),
  row('000010', '*ST美丽', { flags: 0b11 }),
  row('000488', 'ST晨鸣', { flags: 0b1 }),
  row('300750', '宁德时代', { limit_pct: 20 }),
  row('301660', '粤芯半导-U', { flags: 0b1000000 }),
  row('600519', '贵州茅台', {
    prev_close: '1700.00',
    limit_up: '1870.00',
    limit_down: '1530.00',
  }),
  row('600520', 'C文一', {
    flags: 0b100001000,
    limit_up: null,
    limit_down: null,
    limit_pct: null,
  }),
  row('688981', '中芯国际', { min_qty: 200, qty_step: 1, limit_pct: 20 }),
]

const day = (over: Partial<InstrumentDay> = {}): InstrumentDay => ({
  trading_day: 20261112,
  status: 'ready',
  rev: 2,
  phase: 'confirmed',
  rows: 5310,
  board_counts: {},
  updated_us: 1,
  ...over,
})

describe('instrument labels', () => {
  it('show the name and the code, or the code alone', () => {
    expect(instrumentLabel('600519', '贵州茅台')).toBe('贵州茅台 (600519)')
    expect(instrumentLabel('600519')).toBe('600519')
    expect(instrumentLabel('600519', null)).toBe('600519')
    expect(instrumentLabel('600519', '  ')).toBe('600519')
    expect(instrumentLabel('EURUSD', undefined)).toBe('EURUSD')
  })

  it('keep the name exactly as the exchange gives it', () => {
    expect(instrumentLabel('000002', '万  科Ａ')).toBe('万  科Ａ (000002)')
    expect(instrumentLabel('000010', '*ST美丽')).toBe('*ST美丽 (000010)')
    expect(instrumentLabel('301660', '粤芯半导-U')).toBe('粤芯半导-U (301660)')
  })

  it("prefer a task's own name and fall back to the master's", () => {
    expect(taskInstrumentLabel('600519', '茅台', '贵州茅台')).toBe(
      '茅台 (600519)'
    )
    expect(taskInstrumentLabel('600519', '', '贵州茅台')).toBe(
      '贵州茅台 (600519)'
    )
    expect(taskInstrumentLabel('600519', null, '贵州茅台')).toBe(
      '贵州茅台 (600519)'
    )
    expect(taskInstrumentLabel('600519', ' ', undefined)).toBe('600519')
  })
})

describe('the task name follows the typed symbol', () => {
  it('fills a blank name with the master name', () => {
    expect(followName('', null, '贵州茅台')).toEqual({
      name: '贵州茅台',
      autoFilled: '贵州茅台',
    })
    expect(followName('   ', null, '贵州茅台')?.name).toBe('贵州茅台')
  })

  it('keeps a name the manager typed', () => {
    expect(followName('茅台', null, '贵州茅台')).toBeNull()
    expect(followName('茅台', '贵州茅台', '平安银行')).toBeNull()
  })

  it('replaces or clears a name it filled in itself', () => {
    expect(followName('贵州茅台', '贵州茅台', '平安银行')).toEqual({
      name: '平安银行',
      autoFilled: '平安银行',
    })
    expect(followName('贵州茅台', '贵州茅台', undefined)).toEqual({
      name: '',
      autoFilled: null,
    })
  })

  it('leaves the field alone when nothing changes', () => {
    expect(followName('', null, undefined)).toBeNull()
    expect(followName('贵州茅台', '贵州茅台', '贵州茅台')).toBeNull()
  })
})

describe("today's master", () => {
  const today = 20261112
  it('follows the newest stored day and its state', () => {
    expect(todayStatus(20261111, 'ready', today)).toBe('not_started')
    expect(todayStatus(0, null, today)).toBe('not_started')
    expect(todayStatus(20261112, 'ready', today)).toBe('ready')
    expect(todayStatus(20261112, 'pending', today)).toBe('pending')
    expect(todayStatus(20261112, 'failed', today)).toBe('failed')
    expect(todayStatus(20261112, 'non_trading', today)).toBe('non_trading')
    expect(todayStatus(20261112, null, today)).toBe('unknown')
    expect(todayStatus(20261113, 'pending', today)).toBe('unknown')
  })

  it('is asked again only while not started or pending', () => {
    const all: TodayStatus[] = [
      'ready',
      'not_started',
      'pending',
      'failed',
      'non_trading',
      'unknown',
    ]
    expect(all.filter(retriesLater)).toEqual(['not_started', 'pending'])
    expect(all.map(todayTone)).toEqual([
      'ok',
      'warn',
      'warn',
      'bad',
      'muted',
      'muted',
    ])
    expect(dayTone('ready')).toBe('ok')
    expect(dayTone('pending')).toBe('info')
    expect(dayTone('failed')).toBe('bad')
    expect(dayTone('non_trading')).toBe('muted')
  })

  it('counts days in Asia/Shanghai', () => {
    expect(shanghaiDayNumber(shanghai(2026, 11, 12, 0, 0))).toBe(20261112)
    expect(shanghaiDayNumber(shanghai(2026, 11, 12, 23, 59))).toBe(20261112)
    // 16:30 UTC is already the next day in Shanghai.
    expect(shanghaiDayNumber(Date.UTC(2026, 10, 12, 16, 30))).toBe(20261113)
  })

  it('reads from the newest ready day', () => {
    const days = [
      day({ trading_day: 20261113, status: 'pending', rev: 0, phase: null }),
      day({ trading_day: 20261112, rev: 2 }),
      day({ trading_day: 20261110, status: 'failed', rev: 0 }),
      day({ trading_day: 20261111, rev: 1 }),
    ]
    expect(newestReadyDay(days)?.trading_day).toBe(20261112)
    expect(readyDays(days).map((d) => d.trading_day)).toEqual([
      20261112, 20261111,
    ])
    expect(newestReadyDay([])).toBeNull()
    expect(newestReadyDay(undefined)).toBeNull()
  })
})

describe('the reading schedule', () => {
  it('reads again at the next 08:10 in Shanghai', () => {
    const at = shanghai(2026, 11, 12, 8, 10)
    expect(nextReadAt(shanghai(2026, 11, 12, 7, 0, 30))).toBe(at)
    expect(nextReadAt(shanghai(2026, 11, 12, 8, 9, 59))).toBe(at)
    expect(nextReadAt(at)).toBe(shanghai(2026, 11, 13, 8, 10))
    expect(nextReadAt(shanghai(2026, 11, 12, 15, 0))).toBe(
      shanghai(2026, 11, 13, 8, 10)
    )
    // Shanghai midnight is 16:00 UTC the day before.
    expect(nextReadAt(Date.UTC(2026, 10, 11, 23, 0))).toBe(at)
    expect(lastReadAt(shanghai(2026, 11, 12, 9, 0))).toBe(at)
    expect(lastReadAt(shanghai(2026, 11, 12, 8, 0))).toBe(
      shanghai(2026, 11, 11, 8, 10)
    )
  })

  it('keeps the days fresh until the next 08:10', () => {
    expect(headFreshMs(shanghai(2026, 11, 12, 8, 0))).toBe(10 * 60_000)
    expect(headFreshMs(shanghai(2026, 11, 12, 8, 10))).toBe(24 * 3_600_000)
    expect(headFreshMs(0)).toBe(0)
  })

  it('asks every 2 minutes from 08:10 to 15:00 while today is not ready', () => {
    const at = (h: number, m: number) => shanghai(2026, 11, 12, h, m)
    expect(retryIntervalMs('pending', at(7, 0))).toBe(false)
    expect(retryIntervalMs('pending', at(8, 9))).toBe(false)
    expect(retryIntervalMs('pending', at(8, 10))).toBe(INSTRUMENT_RETRY_MS)
    expect(retryIntervalMs('not_started', at(14, 59))).toBe(120_000)
    expect(retryIntervalMs('pending', at(15, 0))).toBe(false)
    for (const s of ['ready', 'failed', 'non_trading', 'unknown'] as const) {
      expect(retryIntervalMs(s, at(10, 0)), s).toBe(false)
    }
    expect(retryIntervalMs(null, at(10, 0))).toBe(false)
  })
})

/** A fake `instrument.list` over `rows`, publishing `bumps` revisions after the pages given. */
function fakeList(
  rows: InstrumentView[],
  opts: { bumpAfter?: number[]; total?: number; notFound?: boolean } = {}
) {
  let rev = 2
  let served = 0
  const calls: InstrumentListParams[] = []
  const call = async (p: InstrumentListParams): Promise<InstrumentListView> => {
    calls.push(p)
    served += 1
    const head = {
      trading_day: 20261112,
      rev,
      phase: 'confirmed' as const,
      total: opts.total ?? rows.length,
      px_scale: 2,
      published_us: 1,
      latest_day: 20261112,
      latest_status: 'ready' as const,
    }
    const result = (() => {
      if (opts.notFound)
        return {
          ...head,
          result: 'not_found' as const,
          trading_day: 0,
          rev: 0,
          items: [],
          has_more: false,
        }
      if (p.rev !== undefined && p.rev !== rev)
        return {
          ...head,
          result: 'changed' as const,
          items: [],
          has_more: false,
        }
      const after = rows.filter((r) => !p.cursor || r.symbol > p.cursor)
      const items = after.slice(0, p.limit)
      const more = after.length > p.limit
      return {
        ...head,
        result: 'ok' as const,
        items,
        has_more: more,
        next_cursor: more ? items[items.length - 1].symbol : null,
      }
    })()
    if (opts.bumpAfter?.includes(served)) rev += 1
    return result
  }
  return { call, calls }
}

describe('reading a whole day', () => {
  it("gathers every page held to the first page's day and revision", async () => {
    const f = fakeList(ROWS)
    const set = await readInstrumentDay(f.call, undefined, { limit: 3 })
    expect(isComplete(set)).toBe(true)
    expect(set.items.map((r) => r.symbol)).toEqual(ROWS.map((r) => r.symbol))
    expect([set.trading_day, set.rev, set.total, set.pages]).toEqual([
      20261112, 2, 8, 3,
    ])
    expect(f.calls).toEqual([
      { limit: 3 },
      { trading_day: 20261112, rev: 2, cursor: '000488', limit: 3 },
      { trading_day: 20261112, rev: 2, cursor: '600519', limit: 3 },
    ])
  })

  it('asks for a given day from the first page on', async () => {
    const f = fakeList(ROWS)
    await readInstrumentDay(f.call, 20261112)
    expect(f.calls).toEqual([{ trading_day: 20261112, limit: 2000 }])
  })

  it('starts over once when the revision changes, and stops the second time', async () => {
    const once = fakeList(ROWS, { bumpAfter: [1] })
    const set = await readInstrumentDay(once.call, undefined, { limit: 3 })
    expect([set.end, set.rev, set.restarts, set.items.length]).toEqual([
      'complete',
      3,
      1,
      8,
    ])
    expect(once.calls[2]).toEqual({ limit: 3 })

    const twice = fakeList(ROWS, { bumpAfter: [1, 3] })
    const broken = await readInstrumentDay(twice.call, undefined, { limit: 3 })
    expect([broken.end, broken.restarts, isComplete(broken)]).toEqual([
      'changed',
      1,
      false,
    ])
  })

  it('starts over once when the rows do not add up to the total', async () => {
    const f = fakeList(ROWS, { total: 9 })
    const set = await readInstrumentDay(f.call)
    expect([set.end, set.restarts, set.pages]).toEqual(['count_mismatch', 1, 2])
  })

  it('reports a day that is not ready and stops at the page limit', async () => {
    const none = await readInstrumentDay(
      fakeList(ROWS, { notFound: true }).call
    )
    expect([none.end, none.items.length, isComplete(none)]).toEqual([
      'not_found',
      0,
      false,
    ])
    const capped = await readInstrumentDay(fakeList(ROWS).call, undefined, {
      limit: 2,
      maxPages: 2,
    })
    expect([capped.end, capped.items.length]).toEqual(['too_many_pages', 4])
    expect(isComplete(null)).toBe(false)
  })
})

describe('searching the master', () => {
  it('matches a code prefix when the text is digits', () => {
    expect(searchInstruments(ROWS, '6005').map((r) => r.symbol)).toEqual([
      '600519',
      '600520',
    ])
    expect(searchInstruments(ROWS, ' 600519 ').map((r) => r.symbol)).toEqual([
      '600519',
    ])
    expect(searchInstruments(ROWS, '519')).toEqual([])
  })

  it('matches a name substring otherwise, folding full-width letters and spaces', () => {
    expect(searchInstruments(ROWS, '茅台').map((r) => r.symbol)).toEqual([
      '600519',
    ])
    expect(searchInstruments(ROWS, '万科A').map((r) => r.symbol)).toEqual([
      '000002',
    ])
    expect(searchInstruments(ROWS, 'st').map((r) => r.symbol)).toEqual([
      '000010',
      '000488',
    ])
    expect(searchInstruments(ROWS, '-u').map((r) => r.symbol)).toEqual([
      '301660',
    ])
    expect(searchKey('万  科Ａ')).toBe('万科A')
  })

  it('has no pinyin search and keeps every row for an empty text', () => {
    expect(searchInstruments(ROWS, 'gzmt')).toEqual([])
    expect(searchInstruments(ROWS, '')).toHaveLength(ROWS.length)
    expect(searchInstruments(ROWS, '   ')).toHaveLength(ROWS.length)
  })

  it('looks codes up through one index per reading', () => {
    const index = instrumentIndex(ROWS)
    expect(index.get('600519')?.name).toBe('贵州茅台')
    expect(index.get('999999')).toBeUndefined()
    expect(instrumentIndex(ROWS)).toBe(index)
  })
})

describe('codes and texts', () => {
  it('names boards, states and limit sources by code', () => {
    expect([1, 2, 3, 4, 5].map(boardName)).toEqual([...BOARD_NAMES])
    expect(boardName(0)).toBeNull()
    expect(boardName(9)).toBeNull()
    expect(statusName(2)).toBe('suspended')
    expect(statusName(null)).toBeNull()
    expect(limitSourceName(1)).toBe('computed')
    expect(limitSourceName(3)).toBeNull()
  })

  it('lists flags in bit order, *ST without ST, unknown bits ignored', () => {
    expect(flagNames(0)).toEqual([])
    expect(flagNames(0b1)).toEqual(['risk_warning'])
    expect(flagNames(0b11)).toEqual(['delisting_risk'])
    expect(flagNames(0b100001000)).toEqual(['new_listing', 'no_limit'])
    expect(flagNames(0b1000000000000)).toEqual([])
    expect(flagTexts('zh-CN', 0b11)).toEqual(['*ST'])
    expect(flagTexts('zh-CN', 0b110000)).toEqual(['除息', '除权'])
    expect(flagTexts('en', 0b100000000)).toEqual(['No price limit'])
  })

  it('have a text in both languages for every value', () => {
    const groups: [InstrumentTextGroup, readonly string[]][] = [
      ['board', BOARD_NAMES],
      ['status', STATUS_NAMES],
      ['limitSource', LIMIT_SOURCE_NAMES],
      ['dayStatus', ['pending', 'ready', 'failed', 'non_trading']],
      ['phase', ['preopen', 'confirmed', 'manual']],
      [
        'today',
        ['ready', 'not_started', 'pending', 'failed', 'non_trading', 'unknown'],
      ],
      ['flag', FLAG_NAMES],
      ['source', ['eastmoney', 'sina', 'file']],
    ]
    for (const [group, values] of groups) {
      for (const v of values) {
        expect(instrumentKey(group, v), `${group}.${v}`).toBeDefined()
      }
    }
    expect(instrumentText('zh-CN', 'board', 'sse_main')).toBe('上证主板')
    expect(instrumentText('zh-CN', 'today', 'pending')).toBe('当日未更新')
    expect(instrumentText('zh-CN', 'phase', 'confirmed')).toBe('确认版')
    expect(instrumentText('zh-CN', 'status', 'suspended')).toBe('停牌')
    expect(instrumentText('zh-CN', 'source', 'tencent')).toBe('tencent')
    expect(instrumentText('zh-CN', 'phase', null)).toBe('—')
  })

  it('writes board counts in board order and prices with their places', () => {
    expect(
      boardCountsText('zh-CN', {
        szse_main: 1630,
        chinext: 1390,
        sse_main: 1700,
        star: 590,
      })
    ).toBe('上证主板 1,700 · 科创板 590 · 深证主板 1,630 · 创业板 1,390')
    expect(boardCountsText('en', {})).toBe('—')
    expect(boardCountsText('en', { other: 1, star: 2 })).toBe(
      'STAR Market 2 · other 1'
    )
    expect(formatInstrumentPrice('1700.00', 2)).toBe('1,700.00')
    expect(formatInstrumentPrice(null, 2)).toBe('—')
  })
})
