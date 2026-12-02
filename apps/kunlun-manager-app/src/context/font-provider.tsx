import { createContext, useContext, useEffect, useState } from 'react'
import { fonts } from '@/config/fonts'
import { getPref, removePref, setPref } from '@/lib/prefs'

type Font = (typeof fonts)[number]

const FONT_PREF = 'font'

type FontContextType = {
  font: Font
  setFont: (font: Font) => void
  resetFont: () => void
}

const FontContext = createContext<FontContextType | null>(null)

export function FontProvider({ children }: { children: React.ReactNode }) {
  const [font, setFontState] = useState<Font>(() => {
    const saved = getPref(FONT_PREF)
    return fonts.includes(saved as Font) ? (saved as Font) : fonts[0]
  })

  useEffect(() => {
    const root = document.documentElement
    root.classList.forEach((cls) => {
      if (cls.startsWith('font-')) root.classList.remove(cls)
    })
    root.classList.add(`font-${font}`)
  }, [font])

  const setFont = (f: Font) => {
    setPref(FONT_PREF, f)
    setFontState(f)
  }

  const resetFont = () => {
    removePref(FONT_PREF)
    setFontState(fonts[0])
  }

  return (
    <FontContext value={{ font, setFont, resetFont }}>{children}</FontContext>
  )
}

// eslint-disable-next-line react-refresh/only-export-components
export const useFont = () => {
  const context = useContext(FontContext)
  if (!context) throw new Error('useFont must be used within a FontProvider')
  return context
}
