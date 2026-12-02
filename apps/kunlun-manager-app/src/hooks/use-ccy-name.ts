import { useCallback } from 'react'
import { useT } from '@/i18n/provider'
import { isMessageKey } from '@/i18n/translate'

/**
 * Names a currency shown on its own (a currency column, a picker, a cash asset): `人民币` for
 * `CNY` in Chinese, `Chinese yuan` in English; the code for a currency without a name. A
 * currency after an amount, as its unit, stays a code.
 */
export function useCcyName(): (ccy: string) => string {
  const { t } = useT()
  return useCallback(
    (ccy) => {
      const key = `ccy.${ccy}`
      return isMessageKey(key) ? t(key) : ccy
    },
    [t]
  )
}
