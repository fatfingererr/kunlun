import { InfiniteQueryObserver, QueryClient } from '@tanstack/react-query'
import { renderToStaticMarkup } from 'react-dom/server'
import { beforeEach, describe, expect, it, vi } from 'vitest'
import { I18nProvider } from '@/i18n/provider'
import { listParams } from '@/lib/announcements'
import { setDisplayTz } from '@/lib/time'
import type { AnnouncementView, Lang, Page } from '@/lib/types'
import { managerListOptions } from '@/hooks/use-manager'
import { AnnouncementDetail, AnnouncementTable } from '.'

const ipcMock = vi.hoisted(() => ({
  call: vi.fn(),
  log: vi.fn(() => Promise.resolve()),
}))

vi.mock('@/lib/ipc', () => ({
  ipc: ipcMock,
  toAppError: (e: unknown) => e,
  newRequestId: () => 'r',
}))

/** 2026-11-18 16:00:00 in Shanghai, in microseconds. */
const NOW_US = Date.UTC(2026, 10, 18, 8, 0, 0) * 1000
const MIN_US = 60_000_000

function view(over: Partial<AnnouncementView> = {}): AnnouncementView {
  return {
    id: 17,
    rev: 2,
    state: 'ended',
    flash: false,
    code: 1001,
    slug: 'maintenance_upgrade',
    category: 'maintenance',
    severity: 'warning',
    audience: 'all',
    params: { minutes: '5' },
    texts: {
      'zh-CN': '系统维护升级中，预计 5 分钟后恢复。',
      en: 'System maintenance and upgrade in progress; expected back in about 5 minutes.',
    },
    schedule: { kind: 'once', start_us: NOW_US, end_us: NOW_US + 5 * MIN_US },
    window: { start_us: NOW_US, end_us: NOW_US + 5 * MIN_US, occ: null },
    until_restart: true,
    created_us: NOW_US,
    created_by: 'host:ops',
    ended_us: NOW_US + 2 * MIN_US,
    end_reason: 'restart',
    ended_by: null,
    ...over,
  }
}

const NOT_SERVED = {
  kind: 'server',
  message: 'announcements are not served',
  retriable: false,
  code: 4004,
  error: {
    code: 4004,
    slug: 'unsupported_message',
    retriable: false,
    reason: 'not_available',
  },
}

function table(
  props: Partial<Parameters<typeof AnnouncementTable>[0]>,
  lang: Lang = 'zh-CN'
) {
  setDisplayTz('Asia/Shanghai')
  return renderToStaticMarkup(
    <I18nProvider initial={lang}>
      <AnnouncementTable rows={[]} {...props} />
    </I18nProvider>
  )
}

function detail(a: AnnouncementView, lang: Lang = 'zh-CN') {
  setDisplayTz('Asia/Shanghai')
  return renderToStaticMarkup(
    <I18nProvider initial={lang}>
      <AnnouncementDetail a={a} />
    </I18nProvider>
  )
}

beforeEach(() => {
  ipcMock.call.mockReset()
})

describe('the announcements page', () => {
  it('lists the announcements with their code, state and text', () => {
    const rows = [
      view(),
      view({
        id: 16,
        rev: 1,
        state: 'active',
        code: 3001,
        slug: 'market_data_delayed',
        category: 'market',
        severity: 'critical',
        audience: 'clients',
        texts: { en: 'China A-shares market data is delayed.' },
        ended_us: null,
        end_reason: null,
      }),
    ]
    const onLoadMore = () => undefined
    const zh = table({ rows, hasMore: true, onLoadMore })
    expect(zh).toContain('#17')
    expect(zh).toContain('A1001')
    expect(zh).toContain('maintenance_upgrade')
    expect(zh).toContain('2026-11-18 16:00:00 – 2026-11-18 16:05:00')
    expect(zh).toContain('>维护<')
    expect(zh).toContain('>注意<')
    expect(zh).toContain('>已结束<')
    expect(zh).toContain('>生效中<')
    expect(zh).toContain('>重要<')
    expect(zh).toContain('>交易端<')
    expect(zh).toContain('系统维护升级中，预计 5 分钟后恢复。')
    expect(zh, 'the other language when one is missing').toContain(
      'China A-shares market data is delayed.'
    )
    expect(zh).toContain('host:ops')
    expect(zh).toContain('加载更多')

    const en = table({ rows, hasMore: false, onLoadMore }, 'en')
    expect(en).toContain('>Maintenance<')
    expect(en).toContain('>Ended<')
    expect(en).toContain('>Trading clients<')
    expect(en).toContain(
      'System maintenance and upgrade in progress; expected back in about 5 minutes.'
    )
    expect(en).not.toContain('Load more')
  })

  it('says so when the system service has no announcements (E4004)', () => {
    const m = table({ error: NOT_SERVED })
    expect(m).toContain('系统服务未开启公告功能，没有公告可显示。')
    expect(m).toContain('data-not-served')
    expect(m).not.toContain('<table')
    expect(table({ error: NOT_SERVED }, 'en')).toContain(
      'The system service does not have announcements turned on'
    )
    // Any other failure is the error of the call above the table.
    const other = table({
      error: { kind: 'timeout', message: 'timed out', retriable: true },
    })
    expect(other).not.toContain('data-not-served')
    expect(other).toContain('<table')
    expect(other).toContain('timed out')
  })

  it('shows every detail of an announcement and both texts', () => {
    const zh = detail(view())
    expect(zh).toContain('A1001 maintenance_upgrade')
    expect(zh).toContain('一次 · 2026-11-18 16:00:00 – 2026-11-18 16:05:00')
    expect(zh).toContain('系统服务重启时结束')
    expect(zh).toContain('>是<')
    expect(zh).toContain('系统服务重启')
    expect(zh).toContain('2026-11-18 16:02:00')
    expect(zh).toContain('系统维护升级中，预计 5 分钟后恢复。')
    expect(zh).toContain(
      'System maintenance and upgrade in progress; expected back in about 5 minutes.'
    )
    expect(zh).toContain('&quot;minutes&quot;: &quot;5&quot;')

    const en = detail(
      view({
        id: 18,
        rev: 1,
        state: 'active',
        flash: false,
        code: 9000,
        slug: 'custom',
        category: 'general',
        severity: 'info',
        audience: 'managers',
        params: {},
        texts: { en: '10 minutes to the close.' },
        schedule: {
          kind: 'daily',
          at: '14:50',
          minutes: 10,
          from: '2026-11-18',
          to: '2027-11-18',
          days: 'weekdays',
        },
        window: {
          start_us: NOW_US,
          end_us: NOW_US + 10 * MIN_US,
          occ: '2026-11-18',
        },
        until_restart: false,
        ended_us: null,
        end_reason: null,
      }),
      'en'
    )
    expect(en).toContain(
      'Every day at 14:50 for 10 min, 2026-11-18 to 2027-11-18 (Monday to Friday)'
    )
    expect(en).toContain('>Day<')
    expect(en).toContain('Manager App')
    expect(en).toContain('>No<')
    expect(en).not.toContain('Ended at')
    expect(en).not.toContain('Parameters')
    // The language without a text shows a dash.
    expect(en).toMatch(/data-lang="zh-CN"[^>]*>—</)

    const instant = detail(
      view({
        state: 'expired',
        flash: true,
        schedule: { kind: 'once', start_us: NOW_US },
        window: { start_us: NOW_US, end_us: null, occ: null },
        ended_us: null,
        end_reason: null,
      })
    )
    expect(instant).toContain('即时 · 2026-11-18 16:00:00')
    expect(instant).toContain('>已过期<')
  })
})

describe('the announcement list', () => {
  it('asks page after page with the cursor of the page before and the state filter', async () => {
    const pages: Record<string, Page<AnnouncementView>> = {
      first: {
        items: [view({ id: 17 }), view({ id: 16 })],
        next_cursor: '16',
        has_more: true,
      },
      '16': { items: [view({ id: 15 })], next_cursor: null, has_more: false },
    }
    ipcMock.call.mockImplementation(
      async (_op: string, p: { cursor?: string }) => ({
        result: pages[p.cursor ?? 'first'],
        replayed: false,
        attempts: 1,
      })
    )
    const qc = new QueryClient({
      defaultOptions: { queries: { retry: false } },
    })
    const observer = new InfiniteQueryObserver(
      qc,
      managerListOptions<AnnouncementView>(
        'announcement.list',
        listParams({ state: 'ended', from: '', to: '' }),
        2
      )
    )
    const stop = observer.subscribe(() => undefined)
    await vi.waitFor(() =>
      expect(observer.getCurrentResult().isSuccess).toBe(true)
    )
    expect(observer.getCurrentResult().hasNextPage).toBe(true)
    const more = await observer.fetchNextPage()
    stop()

    expect(more.hasNextPage).toBe(false)
    expect(more.data?.pages.flatMap((pg) => pg.items.map((a) => a.id))).toEqual(
      [17, 16, 15]
    )
    expect(ipcMock.call.mock.calls).toEqual([
      ['announcement.list', { state: 'ended', limit: 2, cursor: undefined }],
      ['announcement.list', { state: 'ended', limit: 2, cursor: '16' }],
    ])
  })
})
