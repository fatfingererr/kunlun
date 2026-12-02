import { createContext, useContext, useState } from 'react'
import { getPref, setPref } from '@/lib/prefs'

export type Collapsible = 'offcanvas' | 'icon' | 'none'
type Variant = 'inset' | 'sidebar' | 'floating'

const COLLAPSIBLE_PREF = 'layout_collapsible'
const VARIANT_PREF = 'layout_variant'
const DEFAULT_VARIANT: Variant = 'inset'
const DEFAULT_COLLAPSIBLE: Collapsible = 'icon'

type LayoutContextType = {
  collapsible: Collapsible
  setCollapsible: (collapsible: Collapsible) => void
  variant: Variant
  setVariant: (variant: Variant) => void
}

const LayoutContext = createContext<LayoutContextType | null>(null)

export function LayoutProvider({ children }: { children: React.ReactNode }) {
  const [collapsible, setCollapsibleState] = useState<Collapsible>(
    () => (getPref(COLLAPSIBLE_PREF) as Collapsible) || DEFAULT_COLLAPSIBLE
  )
  const [variant, setVariantState] = useState<Variant>(
    () => (getPref(VARIANT_PREF) as Variant) || DEFAULT_VARIANT
  )

  const value: LayoutContextType = {
    collapsible,
    setCollapsible: (c) => {
      setCollapsibleState(c)
      setPref(COLLAPSIBLE_PREF, c)
    },
    variant,
    setVariant: (v) => {
      setVariantState(v)
      setPref(VARIANT_PREF, v)
    },
  }

  return <LayoutContext value={value}>{children}</LayoutContext>
}

// eslint-disable-next-line react-refresh/only-export-components
export function useLayout() {
  const context = useContext(LayoutContext)
  if (!context)
    throw new Error('useLayout must be used within a LayoutProvider')
  return context
}
