/**
 * Texts of the window in English and Simplified Chinese, and their lookup.
 *
 * `en.ts` defines the keys; `zh-CN.ts` must define exactly the same ones. `{name}` in a text is
 * replaced by `vars.name`. The language chosen in the window is kept in local storage; until one
 * is chosen, `KUNLUN_GUI_LANG` from `.env` decides.
 */
import type { Lang } from '@/lib/types'
import { en, type MessageKey } from './en'
import { zhCN } from './zh-CN'

export type { MessageKey }
export type Vars = Record<string, string | number>

export const LANGS: Lang[] = ['en', 'zh-CN']
export const messages: Record<Lang, Record<MessageKey, string>> = {
  en,
  'zh-CN': zhCN,
}

/** The text of `key` in `lang` with `{name}` placeholders filled from `vars`. */
export function translate(lang: Lang, key: MessageKey, vars?: Vars): string {
  const text = messages[lang]?.[key] ?? en[key] ?? key
  if (!vars) return text
  return text.replace(/\{(\w+)\}/g, (whole, name: string) =>
    name in vars ? String(vars[name]) : whole
  )
}

export const LANG_STORAGE_KEY = 'kunlun.manager.lang'

/** The language chosen in the window earlier, if any. */
export function storedLang(): Lang | null {
  try {
    const v = localStorage.getItem(LANG_STORAGE_KEY)
    return v === 'en' || v === 'zh-CN' ? v : null
  } catch {
    return null
  }
}

let currentLang: Lang = 'en'

/** Sets the language used outside React. */
export function setCurrentLang(lang: Lang): void {
  currentLang = lang
}

/** The current language outside React. */
export function getLang(): Lang {
  return currentLang
}

/** Translation outside React (event handlers, toasts) in the current language. */
export function tr(key: MessageKey, vars?: Vars): string {
  return translate(currentLang, key, vars)
}

/** Whether `key` names a text (for keys built at run time, such as `op.<name>`). */
export function isMessageKey(key: string): key is MessageKey {
  return Object.prototype.hasOwnProperty.call(en, key)
}
