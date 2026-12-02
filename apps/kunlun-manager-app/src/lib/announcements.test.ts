import { describe, expect, it } from 'vitest'
import {
  BANNER_MAX,
  FLASH_KEEP_MS,
  LIST_STATES,
  announcementKey,
  announcementText,
  applyAnnouncement,
  bannerItems,
  codeText,
  formatUntil,
  isBannerSeverity,
  itemOfEvent,
  itemOfView,
  listParams,
  mergeCurrent,
  pruneHeld,
  severityTone,
  stateTone,
  toastStyle,
  type AnnouncementItem,
  type HeldAnnouncements,
} from './announcements'
import { dayToUs } from './time'
import type { AnnouncementView } from './types'

/** 2026-11-18 16:00:00 in Shanghai. */
const NOW = Date.UTC(2026, 10, 18, 8, 0, 0)
const MIN = 60_000

function item(over: Partial<AnnouncementItem> = {}): AnnouncementItem {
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
    start_ms: NOW - MIN,
    end_ms: NOW + 5 * MIN,
    texts: {
      'zh-CN': '系统维护升级中，预计 5 分钟后恢复。',
      en: 'System maintenance and upgrade in progress; expected back in about 5 minutes.',
    },
    ...over,
  }
}

function view(over: Partial<AnnouncementView> = {}): AnnouncementView {
  return {
    id: 17,
    rev: 1,
    state: 'active',
    flash: false,
    code: 1001,
    slug: 'maintenance_upgrade',
    category: 'maintenance',
    severity: 'warning',
    audience: 'all',
    params: { minutes: '5' },
    texts: { 'zh-CN': '系统维护升级中', en: 'Maintenance' },
    schedule: {
      kind: 'once',
      start_us: (NOW - MIN) * 1000,
      end_us: (NOW + 5 * MIN) * 1000,
    },
    window: {
      start_us: (NOW - MIN) * 1000,
      end_us: (NOW + 5 * MIN) * 1000,
      occ: null,
    },
    until_restart: true,
    created_us: (NOW - MIN) * 1000,
    created_by: 'host:ops',
    ...over,
  }
}

/** Applies items in order, numbering them from 1. */
function heldOf(...items: AnnouncementItem[]): HeldAnnouncements {
  let held: HeldAnnouncements = {}
  items.forEach((a, i) => {
    held = applyAnnouncement(held, a, i + 1, NOW).held
  })
  return held
}

describe('announcement texts', () => {
  it('key by id and occurrence and show the code as A and four digits', () => {
    expect(announcementKey({ id: 17 })).toBe('17|')
    expect(announcementKey({ id: 17, occ: '2026-11-18' })).toBe('17|2026-11-18')
    expect(codeText(1001)).toBe('A1001')
    expect(codeText(9000)).toBe('A9000')
    expect(codeText(42)).toBe('A0042')
  })

  it('pick the language of the window, then the other one, then the slug', () => {
    const a = item()
    expect(announcementText(a, 'zh-CN')).toBe(a.texts['zh-CN'])
    expect(announcementText(a, 'en')).toBe(a.texts.en)
    expect(
      announcementText({ slug: 'x', texts: { en: 'only' } }, 'zh-CN')
    ).toBe('only')
    expect(
      announcementText({ slug: 'x', texts: { 'zh-CN': '只有中文' } }, 'en')
    ).toBe('只有中文')
    expect(
      announcementText({ slug: 'custom', texts: { en: '  ' } }, 'en')
    ).toBe('custom')
    expect(announcementText({ slug: 'custom', texts: null }, 'en')).toBe(
      'custom'
    )
  })

  it('show warning and above as a banner and style the toast by severity', () => {
    expect(isBannerSeverity('info')).toBe(false)
    expect(isBannerSeverity('warning')).toBe(true)
    expect(isBannerSeverity('critical')).toBe(true)
    expect(isBannerSeverity('other')).toBe(true)
    expect(toastStyle('info')).toEqual({ kind: 'info', duration: undefined })
    expect(toastStyle('warning')).toEqual({ kind: 'warning', duration: 15_000 })
    expect(toastStyle('other')).toEqual({ kind: 'warning', duration: 15_000 })
    expect(toastStyle('critical')).toEqual({
      kind: 'error',
      duration: Infinity,
    })
    expect(severityTone('info')).toBe('info')
    expect(severityTone('warning')).toBe('warn')
    expect(severityTone('critical')).toBe('bad')
    expect(stateTone('active')).toBe('ok')
    expect(stateTone('scheduled')).toBe('info')
    expect(stateTone('ended')).toBe('muted')
    expect(stateTone('expired')).toBe('muted')
  })

  it('give the end of a window as a time on the same day, else with the date', () => {
    const tz = 'Asia/Shanghai'
    expect(formatUntil(NOW + 25 * MIN, NOW, tz)).toBe('16:25')
    expect(formatUntil(NOW + 20 * 60 * MIN, NOW, tz)).toBe('11-19 12:00')
  })
})

describe('announcements held by the window', () => {
  it('take a new one, ignore the same revision and replace with a higher one', () => {
    let r = applyAnnouncement({}, item(), 1, NOW)
    expect(r.change).toBe('new')
    expect(Object.keys(r.held)).toEqual(['17|'])
    const again = applyAnnouncement(r.held, item(), 2, NOW)
    expect(again.change).toBe('duplicate')
    expect(again.held).toBe(r.held)
    r = applyAnnouncement(r.held, item({ rev: 2, texts: { en: 'v2' } }), 3, NOW)
    expect(r.change).toBe('updated')
    expect(r.held['17|'].texts.en).toBe('v2')
    // Each daily occurrence is its own announcement.
    r = applyAnnouncement(r.held, item({ occ: '2026-11-18' }), 4, NOW)
    expect(r.change).toBe('new')
    expect(Object.keys(r.held).sort()).toEqual(['17|', '17|2026-11-18'])
  })

  it('take one down when it ends and keep the end so an older answer cannot bring it back', () => {
    const held = heldOf(item())
    const ended = applyAnnouncement(
      held,
      item({ rev: 2, state: 'ended' }),
      2,
      NOW
    )
    expect(ended.change).toBe('ended')
    expect(bannerItems(ended.held, NOW, {})).toEqual([])
    expect(
      applyAnnouncement(ended.held, item(), 3, NOW).change,
      'the active revision again'
    ).toBe('duplicate')
  })

  it('ignore the end of one never shown, and one already over', () => {
    const r = applyAnnouncement({}, item({ rev: 2, state: 'ended' }), 1, NOW)
    expect(r.change).toBe('ignored')
    expect(r.held['17|'].state).toBe('ended')
    expect(bannerItems(r.held, NOW, {})).toEqual([])
    const over = applyAnnouncement({}, item({ end_ms: NOW - 1 }), 1, NOW)
    expect(over.change).toBe('ignored')
    expect(over.held).toEqual({})
  })

  it('forget those over and instant ones after a day', () => {
    const held = heldOf(
      item({ id: 1 }),
      item({ id: 2, end_ms: NOW + MIN }),
      item({ id: 3, flash: true, end_ms: null, start_ms: NOW })
    )
    expect(Object.keys(pruneHeld(held, NOW + 2 * MIN)).sort()).toEqual([
      '1|',
      '3|',
    ])
    expect(pruneHeld(held, NOW + FLASH_KEEP_MS + 1)).toEqual({})
  })
})

describe('the announcements in force read at sign-in', () => {
  it('are the active ones for the manager-app, with their window in milliseconds', () => {
    const a = itemOfView(
      view({
        window: { start_us: 1_000_999, end_us: 2_000_000, occ: '2026-11-18' },
      })
    )
    expect(a).toMatchObject({
      id: 17,
      occ: '2026-11-18',
      state: 'active',
      cat: 'maintenance',
      sev: 'warning',
      start_ms: 1_000,
      end_ms: 2_000,
    })
    expect(itemOfView(view({ audience: 'clients' }))).toBeNull()
    expect(itemOfView(view({ state: 'scheduled' }))).toBeNull()
    expect(itemOfView(view({ state: 'ended', rev: 2 }))).toBeNull()
    expect(itemOfView(view({ window: null }))).toBeNull()
    expect(itemOfView(view({ audience: 'managers' }))?.audience).toBe(
      'managers'
    )
  })

  it('replace what was held before the read and keep what came after it', () => {
    // Held before the read: 1 (ended meanwhile), 2 (still in force), an instant one and a tombstone.
    const before = heldOf(
      item({ id: 1 }),
      item({ id: 2 }),
      item({ id: 3, flash: true, end_ms: null, start_ms: NOW }),
      item({ id: 4, rev: 2, state: 'ended' })
    )
    const loadSeq = 10
    // Arrived while the read was under way.
    const during = applyAnnouncement(before, item({ id: 5 }), 11, NOW).held
    const merged = mergeCurrent(
      during,
      [item({ id: 2 }), item({ id: 4 }), item({ id: 6 })].map((a) => ({
        ...a,
      })),
      loadSeq,
      NOW
    )
    expect(Object.keys(merged).sort()).toEqual(['2|', '3|', '4|', '5|', '6|'])
    expect(merged['4|'].state, 'the end wins over an older answer').toBe(
      'ended'
    )
    expect(
      bannerItems(merged, NOW, {})
        .map((a) => a.id)
        .sort()
    ).toEqual([2, 3, 5, 6])
  })
})

describe('the banners', () => {
  it('show active warnings and above for the manager-app until their end, critical first', () => {
    const held = heldOf(
      item({ id: 1, sev: 'info' }),
      item({ id: 2, sev: 'warning', start_ms: NOW - 2 * MIN }),
      item({ id: 3, sev: 'warning', start_ms: NOW - MIN }),
      item({ id: 4, sev: 'critical', start_ms: NOW - 3 * MIN }),
      item({ id: 5, sev: 'warning', audience: 'clients' }),
      item({
        id: 6,
        sev: 'warning',
        start_ms: NOW - MIN / 2,
        end_ms: NOW + MIN,
      }),
      item({ id: 7, sev: 'critical', flash: true, end_ms: null })
    )
    expect(bannerItems(held, NOW, {}).map((a) => a.id)).toEqual([7, 4, 6, 3, 2])
    // The end passed for 6; closed banners stay hidden; an instant one stays until closed.
    expect(
      bannerItems(held, NOW + 2 * MIN, { '7|': true, '3|': true }).map(
        (a) => a.id
      )
    ).toEqual([4, 2])
    expect(BANNER_MAX).toBe(2)
  })
})

describe('the history filters', () => {
  it('ask for one state or every one, and for the creation dates', () => {
    expect(LIST_STATES).toEqual([
      'current',
      'scheduled',
      'active',
      'ended',
      'expired',
    ])
    expect(listParams({ state: '', from: '', to: '' })).toEqual({
      state: undefined,
      from_us: undefined,
      to_us: undefined,
    })
    const p = listParams({
      state: 'ended',
      from: '2026-11-01',
      to: '2026-11-18',
    })
    expect(p.state).toBe('ended')
    expect(p.from_us).toBe(dayToUs('2026-11-01'))
    expect(p.to_us).toBe(dayToUs('2026-11-19'))
  })
})

describe('events', () => {
  it('become held items as they are', () => {
    expect(
      itemOfEvent({
        id: 18,
        rev: 2,
        occ: '2026-11-18',
        state: 'ended',
        flash: false,
        code: 9000,
        slug: 'custom',
        cat: 'general',
        sev: 'info',
        audience: 'managers',
        start_ms: 1,
        end_ms: 2,
        texts: { en: 'x' },
      })
    ).toEqual({
      id: 18,
      rev: 2,
      occ: '2026-11-18',
      state: 'ended',
      flash: false,
      code: 9000,
      slug: 'custom',
      cat: 'general',
      sev: 'info',
      audience: 'managers',
      start_ms: 1,
      end_ms: 2,
      texts: { en: 'x' },
    })
    const bare = itemOfEvent({
      id: 1,
      rev: 1,
      state: 'active',
      flash: true,
      code: 9000,
      slug: 'custom',
      cat: 'general',
      sev: 'warning',
      audience: 'all',
    })
    expect([bare.occ, bare.start_ms, bare.end_ms, bare.texts]).toEqual([
      null,
      null,
      null,
      {},
    ])
  })
})
