import { Loader2 } from 'lucide-react'
import { useT } from '@/i18n/provider'
import { cn } from '@/lib/utils'
import { Button } from '@/components/ui/button'
import {
  Table,
  TableBody,
  TableCell,
  TableHead,
  TableHeader,
  TableRow,
} from '@/components/ui/table'
import { ErrorAlert } from './error-alert'

export type Column<T> = {
  id: string
  header: React.ReactNode
  cell: (row: T) => React.ReactNode
  className?: string
}

type SimpleTableProps<T> = {
  columns: Column<T>[]
  rows: T[]
  rowKey: (row: T) => string
  loading?: boolean
  error?: unknown
  onRowClick?: (row: T) => void
  /** Another page can be loaded (cursor lists). */
  hasMore?: boolean
  loadingMore?: boolean
  onLoadMore?: () => void
  empty?: React.ReactNode
  className?: string
}

/**
 * A table of rows already loaded; lists of kunlun-system are paged by cursor on the server, so
 * further rows come with "Load more".
 */
export function SimpleTable<T>({
  columns,
  rows,
  rowKey,
  loading,
  error,
  onRowClick,
  hasMore,
  loadingMore,
  onLoadMore,
  empty,
  className,
}: SimpleTableProps<T>) {
  const { t } = useT()
  return (
    <div className={cn('space-y-3', className)}>
      {error ? <ErrorAlert error={error} /> : null}
      <div className='overflow-x-auto rounded-md border'>
        <Table>
          <TableHeader>
            <TableRow>
              {columns.map((c) => (
                <TableHead
                  key={c.id}
                  className={cn('whitespace-nowrap', c.className)}
                >
                  {c.header}
                </TableHead>
              ))}
            </TableRow>
          </TableHeader>
          <TableBody>
            {rows.length === 0 ? (
              <TableRow>
                <TableCell
                  colSpan={columns.length}
                  className='h-20 text-center text-muted-foreground'
                >
                  {loading ? (
                    <Loader2 className='mx-auto animate-spin' />
                  ) : (
                    (empty ?? t('common.noData'))
                  )}
                </TableCell>
              </TableRow>
            ) : (
              rows.map((r) => (
                <TableRow
                  key={rowKey(r)}
                  onClick={onRowClick ? () => onRowClick(r) : undefined}
                  className={onRowClick ? 'cursor-pointer' : undefined}
                >
                  {columns.map((c) => (
                    <TableCell
                      key={c.id}
                      className={cn('whitespace-nowrap', c.className)}
                    >
                      {c.cell(r)}
                    </TableCell>
                  ))}
                </TableRow>
              ))
            )}
          </TableBody>
        </Table>
      </div>
      {hasMore && onLoadMore ? (
        <div className='flex justify-center'>
          <Button
            variant='outline'
            size='sm'
            onClick={onLoadMore}
            disabled={loadingMore}
          >
            {loadingMore ? <Loader2 className='animate-spin' /> : null}
            {t('common.loadMore')}
          </Button>
        </div>
      ) : null}
    </div>
  )
}
