import { renderToStaticMarkup } from 'react-dom/server'
import { describe, expect, it } from 'vitest'
import { I18nProvider } from '@/i18n/provider'
import { translate } from '@/i18n/translate'
import { COPYRIGHT, DISCLAIMER_POINTS } from '@/lib/about'
import { outsideGb2312 } from '@/lib/tasks'
import type { Lang } from '@/lib/types'
import licenseText from '../../../../LICENSE?raw'
import { AboutContent, DisclaimerNote } from './about-dialog'

/** Text as the markup holds it. */
const html = (s: string) =>
  s
    .replace(/&/g, '&amp;')
    .replace(/</g, '&lt;')
    .replace(/>/g, '&gt;')
    .replace(/"/g, '&quot;')
    .replace(/'/g, '&#x27;')

function about(lang: Lang, version: string | null = '0.0.6') {
  return renderToStaticMarkup(
    <I18nProvider initial={lang}>
      <AboutContent version={version} />
    </I18nProvider>
  )
}

function note(lang: Lang) {
  return renderToStaticMarkup(
    <I18nProvider initial={lang}>
      <DisclaimerNote onOpen={() => undefined} />
    </I18nProvider>
  )
}

describe('the About dialog', () => {
  it('shows the name, the version, the copyright notice and the licenses', () => {
    for (const lang of ['en', 'zh-CN'] as const) {
      const m = about(lang)
      expect(m).toContain(html(translate(lang, 'app.name')))
      expect(m).toContain(
        html(translate(lang, 'about.version', { version: '0.0.6' }))
      )
      expect(m).toContain(html(COPYRIGHT))
      expect(m).toContain(html(translate(lang, 'about.license')))
      expect(m).toContain(html(translate(lang, 'about.thirdParty')))
    }
    expect(about('en', null)).not.toContain('Version')
  })

  it('carries the copyright notice of the LICENSE file', () => {
    const lines = licenseText.split(/\r?\n/).map((l) => l.trimEnd())
    expect(lines).toContain(COPYRIGHT)
  })

  it('lists the five points of the disclaimer in order in both languages', () => {
    expect(DISCLAIMER_POINTS).toHaveLength(5)
    const words: Record<Lang, string[][]> = {
      en: [
        ['learning, research and simulation', 'simulators', 'no real broker'],
        ['Not investment advice', 'delayed, wrong or incomplete'],
        ['"as is"', 'MIT License', 'not liable'],
        ["other people's money", 'regulated business'],
        ['Not affiliated', 'financial institution', 'Bank of Kunlun'],
      ],
      'zh-CN': [
        ['学习、研究与模拟', '模拟器', '不连接任何真实的券商或交易所'],
        ['不构成投资建议', '延迟、错误或不完整'],
        ['“现状”', 'MIT 许可证', '不对任何损失负责'],
        ['他人资金', '受监管业务'],
        ['无关联', '金融机构', '昆仑银行'],
      ],
    }
    for (const lang of ['en', 'zh-CN'] as const) {
      const m = about(lang)
      expect(m).toContain(html(translate(lang, 'about.disclaimer')))
      const items = [...m.matchAll(/<li>([\s\S]*?)<\/li>/g)].map((x) => x[1])
      expect(items).toEqual(
        DISCLAIMER_POINTS.map((k) => html(translate(lang, k)))
      )
      DISCLAIMER_POINTS.forEach((k, i) => {
        for (const w of words[lang][i]) {
          expect(translate(lang, k), k).toContain(w)
        }
      })
    }
  })

  it('is written in GB2312 characters in Simplified Chinese', () => {
    for (const k of [
      'about.title',
      'about.license',
      'about.thirdParty',
      'about.disclaimer',
      ...DISCLAIMER_POINTS,
      'auth.disclaimer',
      'auth.disclaimerLink',
    ] as const) {
      expect(outsideGb2312(translate('zh-CN', k)), k).toEqual([])
    }
  })
})

describe('the sign-in screen', () => {
  it('says what the App is for and links to the disclaimer', () => {
    for (const lang of ['en', 'zh-CN'] as const) {
      const m = note(lang)
      expect(m).toContain(html(translate(lang, 'auth.disclaimer')))
      expect(m).toMatch(
        new RegExp(
          `<button type="button"[^>]*>${html(translate(lang, 'auth.disclaimerLink'))}</button>`
        )
      )
    }
    expect(translate('zh-CN', 'auth.disclaimer')).toBe(
      '仅供学习、研究与模拟使用，不构成投资建议。'
    )
  })
})
