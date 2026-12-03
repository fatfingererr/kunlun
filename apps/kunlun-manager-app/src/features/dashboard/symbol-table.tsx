import { useState } from 'react'
import { Link } from '@tanstack/react-router'
import {
  createExpandedRowModel,
  createSortedRowModel,
  flexRender,
  rowExpandingFeature,
  rowSortingFeature,
  tableFeatures,
  useTable,
  type ColumnDef,
  type ExpandedState,
  type SortFn,
  type SortingState,
} from '@tanstack/react-table'
import {
  ArrowDown,
  ArrowUp,
  ArrowUpDown,
  ChevronDown,
  ChevronRight,
} from 'lucide-react'
import { useT } from '@/i18n/provider'
import type { MessageKey } from '@/i18n/translate'
import { NO_FIGURE } from '@/lib/drawdown'
import {
  grouped,
  liqHover,
  signOf,
  weightText,
  type LineFigures,
  type PctCell,
  type SymbolTable as Table,
  type TableLine,
} from '@/lib/fund-board'
import { formatMonthDayTimeUs } from '@/lib/time'
import { cn } from '@/lib/utils'
import { useInstruments } from '@/hooks/use-instruments'
import { Checkbox } from '@/components/ui/checkbox'
import {
  Table as UiTable,
  TableBody,
  TableCell,
  TableFooter,
  TableHead,
  TableHeader,
  TableRow,
} from '@/components/ui/table'
import { ErrorAlert } from '@/components/error-alert'
import { Figure } from '@/components/money'
import { HeaderTip } from '@/features/pnl/pnl-table'
import { HoverLines } from './hover-lines'

/** The nine PnL columns of a line, in the order of the trading App's positions table. */
const PNL_COLUMNS: {
  id: keyof LineFigures
  label: MessageKey
  tip: MessageKey
  /** The figure is today unrealized or realized (empty, not `—`, while not known). */
  split?: boolean
  partial?: 'baselinePartial' | 'splitPartial'
}[] = [
  {
    id: 'toYesterday',
    label: 'board.unrealizedPrior',
    tip: 'board.unrealizedPriorTip',
  },
  {
    id: 'priorRealized',
    label: 'board.realizedPrior',
    tip: 'board.realizedPriorTip',
  },
  {
    id: 'baseline',
    label: 'board.baseline',
    tip: 'board.baselineTip',
    partial: 'baselinePartial',
  },
  {
    id: 'unrealizedDay',
    label: 'board.unrealizedDay',
    tip: 'board.unrealizedDayTip',
    split: true,
    partial: 'splitPartial',
  },
  {
    id: 'realizedDay',
    label: 'board.realizedDay',
    tip: 'board.realizedDayTip',
    split: true,
    partial: 'splitPartial',
  },
  { id: 'charges', label: 'board.charges', tip: 'board.chargesTip' },
  { id: 'trading', label: 'board.trading', tip: 'board.tradingTip' },
  {
    id: 'dayPnl',
    label: 'board.dayPnl',
    tip: 'board.dayPnlTip',
    partial: 'baselinePartial',
  },
  { id: 'toDate', label: 'board.toDate', tip: 'board.toDateTip' },
]

/** The table's features: sorting (every sortable column names its sort function) and expandable rows. */
const features = tableFeatures({
  rowSortingFeature,
  rowExpandingFeature,
  sortedRowModel: createSortedRowModel(),
  expandedRowModel: createExpandedRowModel(),
})
type Features = typeof features

/** Orders two values of a numeric column (`bigint` or number); unknown values sort last. */
const byValue: SortFn<Features, TableLine> = (a, b, id) => {
  const x = a.getValue<bigint | number>(id)
  const y = b.getValue<bigint | number>(id)
  return x === y ? 0 : x < y ? -1 : 1
}

/** A sortable header: its label (formula on hover) and the direction it sorts by. */
function SortHeader({
  label,
  tip,
  dir,
  onClick,
}: {
  label: string
  tip?: string
  dir: false | 'asc' | 'desc'
  onClick?: (e: unknown) => void
}) {
  const Icon =
    dir === 'asc' ? ArrowUp : dir === 'desc' ? ArrowDown : ArrowUpDown
  return (
    <button
      type='button'
      className='inline-flex items-center gap-1'
      onClick={onClick}
    >
      {tip ? <HeaderTip tip={tip}>{label}</HeaderTip> : label}
      <Icon className={cn('size-3', !dir && 'opacity-40')} />
    </button>
  )
}

/** A PnL figure of a line: `—` (or empty) when not known, `*` when its sum leaves tracks out. */
function PnlFigure({
  v,
  partial,
  split,
  ccy,
}: {
  v: bigint | null
  partial: boolean
  split?: boolean
  ccy: string
}) {
  const { t } = useT()
  if (v === null) {
    return split ? (
      <HoverLines lines={[t('board.legsUnknown')]}>
        <span className='inline-block w-6'>&nbsp;</span>
      </HoverLines>
    ) : (
      <span className='font-mono'>{NO_FIGURE}</span>
    )
  }
  const text = grouped(v, ccy)
  return (
    <HoverLines lines={partial ? [t('board.partial')] : []}>
      <Figure text={partial ? `${text}*` : text} sign={signOf(v)} />
    </HoverLines>
  )
}

function PctFigure({ c }: { c: PctCell }) {
  return (
    <HoverLines lines={c.hover ? [c.hover] : []}>
      <Figure text={c.text} sign={c.sign} />
    </HoverLines>
  )
}

/**
 * The symbol table of a fund (`@/lib/fund-board`): one line per instrument of the listed tracks,
 * expandable to the accounts holding it (each linked to its PnL page), a total line, and numeric
 * columns sortable by a click on their header (by absolute market value until then). `显示已平仓`
 * lists every track, closed ones included (`onShowClosed` asks for them). With `perAccount` it is
 * one account's: one track per line, without the accounts column and without expanding.
 */
export function SymbolTable({
  table,
  showClosed,
  onShowClosed,
  loading,
  error,
  perAccount = false,
}: {
  table: Table | null
  showClosed: boolean
  onShowClosed: (v: boolean) => void
  loading?: boolean
  error?: unknown
  perAccount?: boolean
}) {
  const { t, lang } = useT()
  const { label } = useInstruments()
  const [sorting, setSorting] = useState<SortingState>([])
  const [expanded, setExpanded] = useState<ExpandedState>({})
  const lines = table?.lines ?? []
  const ccy = lines[0]?.ccy ?? 'CNY'

  const instrumentLabel = (l: TableLine) => {
    const name = label(l.track.symbol, l.track.market)
    const cls =
      l.track.tradeClass === 1
        ? ` ${t('board.classMargin')}`
        : l.track.tradeClass === 2
          ? ` ${t('board.classShort')}`
          : ''
    return `${name}${cls}`
  }

  const numeric = (
    id: string,
    head: string,
    tip: string | undefined,
    value: (l: TableLine) => bigint | number | undefined,
    cell: (l: TableLine) => React.ReactNode,
    footer?: () => React.ReactNode
  ): ColumnDef<Features, TableLine> => ({
    id,
    accessorFn: (l) => value(l),
    sortFn: byValue,
    sortUndefined: 'last',
    sortDescFirst: true,
    header: ({ column }) => (
      <SortHeader
        label={head}
        tip={tip}
        dir={column.getIsSorted()}
        onClick={column.getToggleSortingHandler()}
      />
    ),
    cell: ({ row }) => cell(row.original),
    footer: footer ? () => footer() : undefined,
  })

  const total = table?.total
  const columns: ColumnDef<Features, TableLine>[] = [
    {
      id: 'instrument',
      header: () => t('common.instrument'),
      enableSorting: false,
      cell: ({ row }) => {
        const l = row.original
        if (l.kind === 'account') {
          return (
            <span className='ps-6'>
              <Link
                to='/pnl/$account'
                params={{ account: l.account ?? '' }}
                className='font-mono underline-offset-4 hover:underline'
              >
                {l.account}
              </Link>
            </span>
          )
        }
        if (perAccount) return instrumentLabel(l)
        const open = row.getIsExpanded()
        return (
          <span className='inline-flex items-center gap-1'>
            {row.getCanExpand() ? (
              <button
                type='button'
                aria-label={open ? t('board.collapse') : t('board.expand')}
                title={open ? t('board.collapse') : t('board.expand')}
                onClick={row.getToggleExpandedHandler()}
                className='text-muted-foreground hover:text-foreground'
              >
                {open ? (
                  <ChevronDown className='size-4' />
                ) : (
                  <ChevronRight className='size-4' />
                )}
              </button>
            ) : (
              <span className='inline-block size-4' />
            )}
            {instrumentLabel(l)}
          </span>
        )
      },
      footer: () =>
        table ? (
          <HoverLines
            lines={[
              t('board.totalTip', { amount: grouped(table.unlisted, ccy) }),
            ]}
          >
            {t('board.total')}
          </HoverLines>
        ) : null,
    },
    ...(perAccount
      ? []
      : [
          numeric(
            'accounts',
            t('board.accounts'),
            undefined,
            (l) => (l.kind === 'symbol' ? l.accounts : undefined),
            (l) => (l.kind === 'symbol' ? l.accounts : '')
          ),
        ]),
    numeric(
      'qty',
      t('common.qty'),
      undefined,
      (l) => l.qty,
      (l) => <span className='font-mono'>{l.qtyText}</span>
    ),
    numeric(
      'weight',
      t('board.weight'),
      t('board.weightTip'),
      (l) => l.weight ?? undefined,
      (l) => <span className='font-mono'>{weightText(l.weight)}</span>
    ),
    numeric(
      'value',
      t('board.value'),
      t('board.valueTip'),
      (l) => l.marketValue,
      (l) => <Figure text={grouped(l.marketValue, l.ccy)} />,
      () => (total ? <Figure text={grouped(total.marketValue, ccy)} /> : null)
    ),
    numeric(
      'avgCost',
      t('pnl.avgCost'),
      t('pnl.avgCostTip'),
      (l) => l.avgCost.unit ?? undefined,
      (l) => <Figure text={l.avgCost.text} />
    ),
    numeric(
      'liqCost',
      t('pnl.liqCost'),
      t('pnl.liqCostTip'),
      (l) => l.liqCost.unit ?? undefined,
      (l) => (
        <HoverLines lines={liqHover(l.liqCost, lang)}>
          <Figure
            text={l.liqCost.text}
            className={l.liqCost.ended ? 'text-muted-foreground' : undefined}
          />
        </HoverLines>
      )
    ),
    numeric(
      'mark',
      t('pnl.mark'),
      undefined,
      (l) => l.mark.unit ?? undefined,
      (l) => (
        <HoverLines
          lines={
            l.mark.tsUs
              ? [
                  t('pnl.markTime', {
                    time: formatMonthDayTimeUs(l.mark.tsUs),
                  }),
                ]
              : []
          }
        >
          <Figure text={l.mark.text} />
        </HoverLines>
      )
    ),
    numeric(
      'spread',
      '%',
      t('board.spreadTip'),
      (l) => l.spread.bp ?? undefined,
      (l) => <PctFigure c={l.spread} />
    ),
    ...PNL_COLUMNS.map((c) =>
      numeric(
        c.id,
        t(c.label),
        t(c.tip),
        (l) => {
          const v = l.figures[c.id]
          return typeof v === 'bigint' ? v : undefined
        },
        (l) => (
          <PnlFigure
            v={l.figures[c.id] as bigint | null}
            partial={c.partial ? l.figures[c.partial] : false}
            split={c.split}
            ccy={l.ccy}
          />
        ),
        () =>
          total ? (
            <PnlFigure
              v={total.figures[c.id] as bigint | null}
              partial={c.partial ? total.figures[c.partial] : false}
              split={c.split}
              ccy={ccy}
            />
          ) : null
      )
    ),
    numeric(
      'pct',
      '%',
      t('board.pctTip'),
      (l) => l.pct.bp ?? undefined,
      (l) => <PctFigure c={l.pct} />,
      () => (total ? <PctFigure c={total.pct} /> : null)
    ),
    {
      id: 'mdd',
      header: () => (
        <HeaderTip tip={t('board.rowMddTip')}>{t('pnl.mdd')}</HeaderTip>
      ),
      enableSorting: false,
      cell: ({ row }) => {
        const d = row.original.drawdown
        return (
          <HoverLines lines={d.multi ? [t('board.multiNone')] : []}>
            <Figure text={d.mdd} />
          </HoverLines>
        )
      },
    },
    {
      id: 'recovery',
      header: () => (
        <HeaderTip tip={t('board.rowRecoveryTip')}>
          {t('pnl.recovery')}
        </HeaderTip>
      ),
      enableSorting: false,
      cell: ({ row }) => {
        const d = row.original.drawdown
        return (
          <HoverLines lines={d.multi ? [t('board.multiNone')] : []}>
            <Figure text={d.recovery} sign={d.recoverySign} />
          </HoverLines>
        )
      },
    },
  ]

  const rt = useTable({
    features,
    data: lines,
    columns,
    state: { sorting, expanded },
    onSortingChange: setSorting,
    onExpandedChange: setExpanded,
    getRowId: (l) => l.id,
    getSubRows: (l) =>
      !perAccount && l.members.length > 0 ? l.members : undefined,
  })
  // Every column but the instrument's holds a figure, right-aligned.
  const isNumeric = (id: string) => id !== 'instrument'

  return (
    <div className='space-y-3'>
      <div className='flex flex-wrap items-center gap-x-4 gap-y-2'>
        <h4 className='text-sm font-medium'>
          {perAccount ? t('board.accountSymbols') : t('board.symbols')}
        </h4>
        <label className='inline-flex items-center gap-2 text-sm'>
          <Checkbox
            checked={showClosed}
            onCheckedChange={(v) => onShowClosed(v === true)}
          />
          {t('board.showClosed')}
        </label>
        <span className='text-xs text-muted-foreground'>
          {t('board.symbolCount', { n: lines.length })}
        </span>
      </div>
      {error ? <ErrorAlert error={error} /> : null}
      <div className='overflow-x-auto rounded-md border'>
        <UiTable>
          <TableHeader>
            {rt.getHeaderGroups().map((g) => (
              <TableRow key={g.id}>
                {g.headers.map((h) => (
                  <TableHead
                    key={h.id}
                    className={cn(
                      'whitespace-nowrap',
                      isNumeric(h.column.id) && 'text-end'
                    )}
                  >
                    {h.isPlaceholder
                      ? null
                      : flexRender(h.column.columnDef.header, h.getContext())}
                  </TableHead>
                ))}
              </TableRow>
            ))}
          </TableHeader>
          <TableBody>
            {lines.length === 0 ? (
              <TableRow>
                <TableCell
                  colSpan={columns.length}
                  className='h-16 text-center text-muted-foreground'
                >
                  {loading ? t('common.loading') : t('common.noData')}
                </TableCell>
              </TableRow>
            ) : (
              rt.getRowModel().rows.map((r) => (
                <TableRow
                  key={r.id}
                  className={cn(r.depth > 0 && 'bg-muted/30 text-sm')}
                >
                  {r.getAllCells().map((c) => (
                    <TableCell
                      key={c.id}
                      className={cn(
                        'whitespace-nowrap',
                        isNumeric(c.column.id) && 'text-end'
                      )}
                    >
                      {flexRender(c.column.columnDef.cell, c.getContext())}
                    </TableCell>
                  ))}
                </TableRow>
              ))
            )}
          </TableBody>
          {lines.length > 0 ? (
            <TableFooter>
              {rt.getFooterGroups().map((g) => (
                <TableRow key={g.id}>
                  {g.headers.map((h) => (
                    <TableCell
                      key={h.id}
                      className={cn(
                        'whitespace-nowrap',
                        isNumeric(h.column.id) && 'text-end'
                      )}
                    >
                      {h.column.columnDef.footer
                        ? flexRender(h.column.columnDef.footer, h.getContext())
                        : null}
                    </TableCell>
                  ))}
                </TableRow>
              ))}
            </TableFooter>
          ) : null}
        </UiTable>
      </div>
    </div>
  )
}
