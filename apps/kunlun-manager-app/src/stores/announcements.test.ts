import { type QueryClient } from '@tanstack/react-query'
import { beforeEach, describe, expect, it, vi } from 'vitest'
import { setCurrentLang } from '@/i18n/translate'
import { bannerItems } from '@/lib/announcements'
import type {
  AnnouncementEvent,
  AnnouncementView,
  LoginView,
  Page,
  Push,
} from '@/lib/types'
import { clearAnnouncements, useAnnouncements } from './announcements'
import { handlePush, setQueryClient, useSession } from './session'

const ipcMock = vi.hoisted(() => ({
  call: vi.fn(),
  log: vi.fn(() => Promise.resolve()),
}))
const toastMock = vi.hoisted(() => ({
  info: vi.fn(),
  warning: vi.fn(),
  error: vi.fn(),
  success: vi.fn(),
}))

vi.mock('@/lib/ipc', () => ({
  ipc: ipcMock,
  toAppError: (e: unknown) => e,
  newRequestId: () => 'r',
}))
vi.mock('sonner', () => ({ toast: toastMock }))

const MIN = 60_000

function event(over: Partial<AnnouncementEvent> = {}): AnnouncementEvent {
  const now = Date.now()
  return {
    id: 17,
    rev: 1,
    occ: null,
    state: 'active',
    flash: false,
    code: 1001,
    slug: 'maintenance_upgrade',
    cat: 'maintenance',
    sev: 'warning',
    audience: 'all',
    start_ms: now - MIN,
    end_ms: now + 5 * MIN,
    texts: {
      'zh-CN': '系统维护升级中，预计 5 分钟后恢复。',
      en: 'System maintenance and upgrade in progress; expected back in about 5 minutes.',
    },
    ...over,
  }
}

function push(ev: AnnouncementEvent, seq = 1): Push {
  return {
    type: 'event',
    event: {
      kind: 'server',
      event: { seq, ts_us: Date.now() * 1000, event: 'announcement', ...ev },
    },
  }
}

function row(over: Partial<AnnouncementView> = {}): AnnouncementView {
  const now = Date.now()
  return {
    id: 20,
    rev: 1,
    state: 'active',
    flash: false,
    code: 3001,
    slug: 'market_data_delayed',
    category: 'market',
    severity: 'warning',
    audience: 'all',
    params: { market: 'cna' },
    texts: {
      'zh-CN': 'A股行情数据延迟，价格可能不是最新。',
      en: 'China A-shares market data is delayed; prices may not be current.',
    },
    schedule: {
      kind: 'once',
      start_us: (now - MIN) * 1000,
      end_us: (now + 60 * MIN) * 1000,
    },
    window: {
      start_us: (now - MIN) * 1000,
      end_us: (now + 60 * MIN) * 1000,
      occ: null,
    },
    created_us: (now - MIN) * 1000,
    created_by: 'host:ops',
    ...over,
  }
}

function page(items: AnnouncementView[]): { result: Page<AnnouncementView> } {
  return { result: { items, next_cursor: null, has_more: false } }
}

const login = {
  session: {
    session_id: 7,
    user: {
      id: 1,
      username: 'mgr01',
      display_name: 'Manager',
      role: 'manager',
      status: 'active',
      must_change_password: false,
      funds: ['A001'],
      created_us: 1,
      updated_us: 1,
      version: 1,
    },
    server_time_us: 1,
    store_mode: 'normal',
    protocol_version: 1,
  },
  store_mode: null,
  conn: { kind: 'online', session_id: 7 },
  endpoint: 'gw.example.com:8888',
  ca: null,
  queue_key: 'gw.example.com:8888|mgr01',
} satisfies LoginView

const banners = () =>
  bannerItems(
    useAnnouncements.getState().held,
    Date.now(),
    useAnnouncements.getState().dismissed
  )

/** Lets pending promises (a list read) settle. */
const settle = () => new Promise((r) => setTimeout(r, 0))

beforeEach(() => {
  useSession.getState().clear()
  clearAnnouncements()
  ipcMock.call.mockReset()
  ipcMock.log.mockClear()
  for (const f of Object.values(toastMock)) f.mockClear()
  setCurrentLang('zh-CN')
})

describe('announcement events', () => {
  it('toast a new announcement by its severity and show warnings as a banner', () => {
    handlePush(push(event()))
    expect(toastMock.warning).toHaveBeenCalledTimes(1)
    const [title, opts] = toastMock.warning.mock.calls[0] as unknown as [
      string,
      { description: string; duration: number },
    ]
    expect(title).toBe('系统公告 · 维护')
    expect(opts.description).toMatch(
      /^系统维护升级中，预计 5 分钟后恢复。 预计 (\d\d-\d\d )?\d\d:\d\d 结束$/
    )
    expect(opts.duration).toBe(15_000)
    expect(banners().map((a) => a.id)).toEqual([17])

    // The same revision again is not news.
    handlePush(push(event(), 2))
    expect(toastMock.warning).toHaveBeenCalledTimes(1)
  })

  it('toast an info announcement without a banner and a critical one until closed', () => {
    handlePush(
      push(
        event({
          id: 30,
          code: 1004,
          slug: 'maintenance_done',
          sev: 'info',
          texts: { 'zh-CN': '系统维护已完成，服务已恢复。' },
        })
      )
    )
    expect(toastMock.info).toHaveBeenCalledTimes(1)
    expect(banners()).toEqual([])
    handlePush(
      push(
        event({
          id: 31,
          code: 9000,
          slug: 'custom',
          cat: 'general',
          sev: 'critical',
          flash: true,
          end_ms: null,
          texts: { en: 'Stop sending orders now.' },
        })
      )
    )
    const [title, opts] = toastMock.error.mock.calls[0] as unknown as [
      string,
      { description: string; duration: number },
    ]
    expect(title).toBe('系统公告 · 一般')
    expect(opts.description, 'the other language when one is missing').toBe(
      'Stop sending orders now.'
    )
    expect(opts.duration).toBe(Infinity)
    expect(banners().map((a) => a.id)).toEqual([31])
  })

  it('take the banner down when the announcement ends, without a toast', () => {
    handlePush(push(event()))
    toastMock.warning.mockClear()
    handlePush(push(event({ rev: 2, state: 'ended' }), 2))
    expect(banners()).toEqual([])
    expect(
      Object.values(toastMock).every((f) => f.mock.calls.length === 0)
    ).toBe(true)
    // The end of one never shown changes nothing on the page.
    handlePush(push(event({ id: 40, rev: 2, state: 'ended' }), 3))
    expect(banners()).toEqual([])
    expect(
      Object.values(toastMock).every((f) => f.mock.calls.length === 0)
    ).toBe(true)
  })

  it('refresh the history list', () => {
    const invalidateQueries = vi.fn()
    setQueryClient({ invalidateQueries } as unknown as QueryClient)
    handlePush(push(event()))
    const { predicate } = invalidateQueries.mock.calls[0][0] as {
      predicate: (q: { queryKey: unknown[] }) => boolean
    }
    expect(
      predicate({ queryKey: ['announcement.list', {}, 'pages', 50] })
    ).toBe(true)
    expect(predicate({ queryKey: ['audit.list', {}] })).toBe(false)
  })

  it('leave an event the shell does not know alone', () => {
    handlePush({
      type: 'event',
      event: { kind: 'server', event: { seq: 9, ts_us: 1, event: 'Unknown' } },
    })
    expect(useAnnouncements.getState().held).toEqual({})
    expect(
      Object.values(toastMock).every((f) => f.mock.calls.length === 0)
    ).toBe(true)
  })

  it('speak the language of the window', () => {
    setCurrentLang('en')
    handlePush(push(event()))
    const [title, opts] = toastMock.warning.mock.calls[0] as unknown as [
      string,
      { description: string },
    ]
    expect(title).toBe('System announcement · Maintenance')
    expect(opts.description).toMatch(
      /^System maintenance and upgrade in progress; expected back in about 5 minutes\. Until about (\d\d-\d\d )?\d\d:\d\d$/
    )
  })
})

describe('the announcements in force', () => {
  it('are read with state current when a session comes online', async () => {
    ipcMock.call.mockResolvedValueOnce(
      page([
        row(),
        row({ id: 21, audience: 'clients' }),
        row({ id: 22, state: 'scheduled' }),
        row({ id: 23, severity: 'info' }),
      ])
    )
    useSession.getState().setLogin(login)
    expect(ipcMock.call).toHaveBeenCalledTimes(1)
    expect(ipcMock.call).toHaveBeenCalledWith('announcement.list', {
      state: 'current',
      limit: 100,
    })
    await settle()
    // Only the active ones for the manager-app are held; the info one has no banner.
    expect(Object.keys(useAnnouncements.getState().held).sort()).toEqual([
      '20|',
      '23|',
    ])
    expect(banners().map((a) => a.id)).toEqual([20])
    expect(
      toastMock.warning,
      'no toast for what was already in force'
    ).not.toHaveBeenCalled()

    // The logged_in event of the same session reads nothing again.
    handlePush({
      type: 'event',
      event: { kind: 'logged_in', session: login.session, resumed: false },
    })
    expect(ipcMock.call).toHaveBeenCalledTimes(1)
  })

  it('are read again after a reconnection, dropping those that ended meanwhile', async () => {
    ipcMock.call.mockResolvedValueOnce(page([row(), row({ id: 24 })]))
    useSession.getState().setLogin(login)
    await settle()
    expect(
      banners()
        .map((a) => a.id)
        .sort()
    ).toEqual([20, 24])

    handlePush({
      type: 'event',
      event: { kind: 'disconnected', reason: { kind: 'io' } },
    })
    ipcMock.call.mockResolvedValueOnce(page([row({ id: 24 })]))
    handlePush({
      type: 'event',
      event: { kind: 'logged_in', session: login.session, resumed: true },
    })
    expect(ipcMock.call).toHaveBeenCalledTimes(2)
    await settle()
    expect(banners().map((a) => a.id)).toEqual([24])
  })

  it('keep an end pushed while the read was under way', async () => {
    let answer: (v: unknown) => void = () => undefined
    ipcMock.call.mockReturnValueOnce(new Promise((r) => (answer = r)))
    useSession.getState().setLogin(login)
    handlePush(
      push(
        event({
          id: 20,
          rev: 2,
          state: 'ended',
          code: 3001,
          slug: 'market_data_delayed',
          cat: 'market',
        })
      )
    )
    answer(page([row()]))
    await settle()
    expect(banners()).toEqual([])
  })

  it('show nothing when the system service has no announcements (E4004)', async () => {
    ipcMock.call.mockRejectedValueOnce({
      kind: 'server',
      message: 'not available',
      retriable: false,
      code: 4004,
      error: {
        code: 4004,
        slug: 'unsupported_message',
        retriable: false,
        reason: 'not_available',
      },
    })
    useSession.getState().setLogin(login)
    await settle()
    expect(useAnnouncements.getState().held).toEqual({})
    expect(ipcMock.log).not.toHaveBeenCalled()

    // Another failure is logged; the pushes still work.
    useSession.getState().clear()
    ipcMock.call.mockRejectedValueOnce({
      kind: 'timeout',
      message: 'timed out',
      retriable: true,
    })
    useSession.getState().setLogin(login)
    await settle()
    expect(ipcMock.log).toHaveBeenCalledWith(
      'warn',
      expect.stringContaining('timed out')
    )
  })

  it('are forgotten at sign-out with the closed banners', async () => {
    ipcMock.call.mockResolvedValueOnce(page([row()]))
    useSession.getState().setLogin(login)
    await settle()
    useAnnouncements.setState({ dismissed: { '20|': true } })
    expect(banners()).toEqual([])
    useSession.getState().clear()
    expect(useAnnouncements.getState()).toEqual({ held: {}, dismissed: {} })
  })

  it('wait until a user who must change the password has changed it', async () => {
    const user = { ...login.session.user, must_change_password: true }
    useSession
      .getState()
      .setLogin({ ...login, session: { ...login.session, user } })
    expect(ipcMock.call).not.toHaveBeenCalled()
    ipcMock.call.mockResolvedValueOnce(page([row()]))
    useSession.getState().setSession({
      ...login.session,
      user: { ...user, must_change_password: false },
    })
    expect(ipcMock.call).toHaveBeenCalledWith('announcement.list', {
      state: 'current',
      limit: 100,
    })
    await settle()
    expect(banners().map((a) => a.id)).toEqual([20])
  })
})
