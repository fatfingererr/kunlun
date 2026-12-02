import { useCallback } from 'react'
import { useT } from '@/i18n/provider'
import { fundHeadingName, fundLabel } from '@/lib/fund-name'
import { useFunds } from './use-funds'

/**
 * Shows a fund code as `name (code)` with the names of the funds the session sees; the code
 * alone while the fund list is loading or for a fund outside it.
 */
export function useFundLabel(): (code: string | null | undefined) => string {
  const { funds } = useFunds()
  return useCallback(
    (code) => {
      if (!code) return '—'
      return fundLabel(code, funds.find((f) => f.code === code)?.name)
    },
    [funds]
  )
}

/**
 * Names a fund in a heading: `新手村基金(A001)` in Chinese, `fund 新手村 (A001)` in English;
 * `基金 A001` / `fund A001` while the fund has no name of its own or the list is loading.
 */
export function useFundHeading(): (code: string) => string {
  const { t } = useT()
  const { funds } = useFunds()
  return useCallback(
    (code) => {
      const name = fundHeadingName(
        code,
        funds.find((f) => f.code === code)?.name
      )
      return name === null
        ? t('funds.headingCode', { code })
        : t('funds.heading', { name, code })
    },
    [funds, t]
  )
}
