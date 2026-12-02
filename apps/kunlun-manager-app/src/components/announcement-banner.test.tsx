import { renderToStaticMarkup } from 'react-dom/server'
import { afterEach, describe, expect, it } from 'vitest'
import { I18nProvider } from '@/i18n/provider'
import { clearAnnouncements } from '@/stores/announcements'
import {
  type AnnouncementItem,
  type HeldAnnouncement,
} from '@/lib/announcements'
import { setDisplayTz } from '@/lib/time'
import type { Lang } from '@/lib/types'
import { AnnouncementBannerView } from './announcement-banner'

/** 2026-11-18 16:00:00 in Shanghai. */
const NOW = Date.UTC(2026, 10, 18, 8, 0, 0)
const MIN = 60_000

function held(over: Partial<AnnouncementItem> = {}, seq = 1): HeldAnnouncement {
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
    end_ms: NOW + 25 * MIN,
    texts: {
      'zh-CN': '系统维护升级中，预计 5 分钟后恢复。',
      en: 'System maintenance and upgrade in progress; expected back in about 5 minutes.',
    },
    seq,
    ...over,
  }
}

function render(items: HeldAnnouncement[], lang: Lang) {
  setDisplayTz('Asia/Shanghai')
  return renderToStaticMarkup(
    <I18nProvider initial={lang}>
      <AnnouncementBannerView
        items={items}
        nowMs={NOW}
        onDismiss={() => undefined}
      />
    </I18nProvider>
  )
}

afterEach(() => clearAnnouncements())

describe('the announcement banner', () => {
  it('shows the text, category, severity, code and end in the window language', () => {
    const zh = render([held()], 'zh-CN')
    expect(zh).toContain('系统维护升级中，预计 5 分钟后恢复。')
    expect(zh).toContain('维护 · 注意 · A1001 · 预计 16:25 结束')
    expect(zh).toContain('aria-label="关闭"')
    expect(zh).toContain('data-announcement="17|"')
    expect(zh).not.toContain('System maintenance')

    const en = render([held()], 'en')
    expect(en).toContain(
      'System maintenance and upgrade in progress; expected back in about 5 minutes.'
    )
    expect(en).toContain('Maintenance · Warning · A1001 · Until about 16:25')
    expect(en).toContain('aria-label="Close"')
    expect(en).not.toContain('系统维护')
  })

  it('shows two at most, critical in red, and counts the rest', () => {
    const items = [
      held({ id: 1, sev: 'critical', flash: true, end_ms: null }),
      held({ id: 2 }),
      held({ id: 3 }),
      held({ id: 4 }),
    ]
    const m = render(items, 'zh-CN')
    expect(m.match(/data-announcement=/g)).toHaveLength(2)
    expect(m).toContain('data-announcement="1|"')
    expect(m).toContain('data-announcement="2|"')
    expect(m).toContain('另有 2 则，见“系统公告”页')
    // The instant one has no end; the critical one is drawn as destructive.
    expect(m).toContain('维护 · 重要 · A1001</p>')
    const tag = (id: number) =>
      m.match(new RegExp(`<div[^>]*data-announcement="${id}[|]"[^>]*>`))?.[0] ??
      ''
    expect(tag(1)).toContain('text-destructive')
    expect(tag(2)).toContain('border-amber-500/50')
    expect(render(items.slice(0, 2), 'en')).not.toContain('more on the')
  })

  it('shows nothing without announcements', () => {
    expect(render([], 'zh-CN')).toBe('')
  })
})
