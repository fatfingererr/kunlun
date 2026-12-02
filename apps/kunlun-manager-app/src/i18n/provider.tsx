import {
  createContext,
  useCallback,
  useContext,
  useEffect,
  useMemo,
  useState,
} from 'react'
import { inShell, ipc } from '@/lib/ipc'
import type { Lang } from '@/lib/types'
import {
  LANG_STORAGE_KEY,
  setCurrentLang,
  translate,
  type MessageKey,
  type Vars,
} from './translate'

type I18nContextType = {
  lang: Lang
  setLang: (lang: Lang) => void
  t: (key: MessageKey, vars?: Vars) => string
}

const I18nContext = createContext<I18nContextType | null>(null)

export function I18nProvider({
  initial,
  children,
}: {
  initial: Lang
  children: React.ReactNode
}) {
  const [lang, setLangState] = useState<Lang>(initial)
  setCurrentLang(lang)

  useEffect(() => {
    document.documentElement.setAttribute('lang', lang)
    const title = translate(lang, 'app.name')
    document.title = title
    if (inShell()) void ipc.setWindowTitle(title)
  }, [lang])

  const setLang = useCallback((l: Lang) => {
    try {
      localStorage.setItem(LANG_STORAGE_KEY, l)
    } catch {
      // A window without storage keeps the choice for this run only.
    }
    setCurrentLang(l)
    setLangState(l)
  }, [])

  const value = useMemo<I18nContextType>(
    () => ({ lang, setLang, t: (key, vars) => translate(lang, key, vars) }),
    [lang, setLang]
  )

  return <I18nContext value={value}>{children}</I18nContext>
}

// eslint-disable-next-line react-refresh/only-export-components
export function useT(): I18nContextType {
  const ctx = useContext(I18nContext)
  if (!ctx) throw new Error('useT must be used within an I18nProvider')
  return ctx
}
