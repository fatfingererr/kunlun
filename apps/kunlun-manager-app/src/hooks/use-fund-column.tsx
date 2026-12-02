import { useT } from '@/i18n/provider'
import type { Column } from '@/components/simple-table'
import { useViewer } from './use-viewer'

/**
 * The fund column of a table, as the fund code. A manager of one fund (`soleFund`) gets no fund
 * column: every row is of that fund. Spread the result into the columns.
 */
export function useFundColumn<T>(
  code: (row: T) => string | null | undefined
): Column<T>[] {
  const { t } = useT()
  const viewer = useViewer()
  if (viewer.soleFund) return []
  return [
    {
      id: 'fund',
      header: t('common.fund'),
      cell: (row) => <span className='font-mono'>{code(row) || '—'}</span>,
    },
  ]
}
