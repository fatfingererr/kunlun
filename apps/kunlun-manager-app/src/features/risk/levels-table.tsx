import { useState } from 'react'
import { Plus, RotateCcw, TriangleAlert, Undo2, X } from 'lucide-react'
import { toast } from 'sonner'
import { useT } from '@/i18n/provider'
import {
  checkLevels,
  compareLevels,
  computeBound,
  defaultBound,
  formatLevelQty,
  fxBaseCcy,
  hasLevelError,
  isLevelSymbol,
  levelKey,
  levelRowToSend,
  MAX_RISK_ROWS,
  normalizeSymbol,
  roomOf,
  type BoundCalc,
  type Room,
  type BoundDriver,
  type FieldDraft,
  type LevelCheck,
  type LevelError,
  type Side,
} from '@/lib/risk'
import type {
  LevelRow,
  Market,
  RiskLevelView,
  RiskMarketView,
  RiskView,
} from '@/lib/types'
import { useInstruments } from '@/hooks/use-instruments'
import { Alert, AlertDescription, AlertTitle } from '@/components/ui/alert'
import { Button } from '@/components/ui/button'
import {
  Card,
  CardContent,
  CardDescription,
  CardHeader,
  CardTitle,
} from '@/components/ui/card'
import { Input } from '@/components/ui/input'
import { Tabs, TabsContent, TabsList, TabsTrigger } from '@/components/ui/tabs'
import { ToneBadge, type Tone } from '@/components/badges'
import { ConfirmDialog } from '@/components/confirm-dialog'
import { Field } from '@/components/fields'
import { SimpleTable, type Column } from '@/components/simple-table'
import { SubmitButton } from '@/components/submit-button'
import { InstrumentHint } from '@/features/instruments/parts'
import { MarketModeBadge, StaleAlert, WriteError } from './parts'
import { useRiskWrite } from './use-risk-write'
import type { VersionLock } from './use-version-lock'

type RowDraft = {
  lower?: FieldDraft<BoundDriver>
  upper?: FieldDraft<BoundDriver>
}

type Status = 'default' | 'modified' | 'added' | 'pending'

type Line = {
  symbol: string
  view: RiskLevelView | null
  base: bigint | null
  now: bigint | null
  lower: BoundCalc
  upper: BoundCalc
  check: LevelCheck
  row: LevelRow | null
  dirty: boolean
  status: Status
}

type SetLevelsVars = {
  full_account: string
  version: number
  market: Market
  rows: LevelRow[]
  reason: string
}

type ResetVars = {
  full_account: string
  version: number
  market: Market
  symbols?: string[]
  reason: string
}

const STATUS_TONE: Record<Status, Tone> = {
  default: 'muted',
  modified: 'info',
  added: 'ok',
  pending: 'warn',
}

const ERROR_TEXT = {
  invalid: 'risk.err.invalid',
  pctZeroBase: 'risk.err.pctZeroBase',
  negative: 'risk.err.short',
  lowerAboveUpper: 'risk.err.lowerAboveUpper',
} as const satisfies Record<LevelError, string>

/**
 * The inventory levels of an account: one tab per market the account may trade, each with its
 * table of symbols. A market whose risk control is not enabled can be set in advance.
 */
export function LevelsPanel({
  account,
  view,
  values,
  lock,
}: {
  account: string
  view: RiskView
  /** Market values by `levelKey`, for the order of the rows. */
  values: Map<string, bigint>
  lock: VersionLock
}) {
  const { t } = useT()
  const markets = view.markets
  return (
    <Card className='gap-4'>
      <CardHeader>
        <CardTitle>{t('risk.levelsTitle')}</CardTitle>
        <CardDescription>{t('risk.levelsHint')}</CardDescription>
      </CardHeader>
      <CardContent>
        {markets.length === 0 ? (
          <p className='text-sm text-muted-foreground'>{t('risk.noMarkets')}</p>
        ) : (
          <Tabs defaultValue={markets[0].market}>
            <TabsList>
              {markets.map((m) => (
                <TabsTrigger key={m.market} value={m.market}>
                  {t(`market.${m.market}`)}
                  <MarketModeBadge
                    off={m.market_off}
                    mode={m.mode}
                    className='ms-1 px-1 py-0 text-[10px]'
                  />
                </TabsTrigger>
              ))}
            </TabsList>
            {markets.map((m) => (
              <TabsContent
                key={m.market}
                value={m.market}
                forceMount
                className='data-[state=inactive]:hidden'
              >
                <MarketLevels
                  account={account}
                  view={view}
                  mv={m}
                  values={values}
                  lock={lock}
                />
              </TabsContent>
            ))}
          </Tabs>
        )}
      </CardContent>
    </Card>
  )
}

function MarketLevels({
  account,
  view,
  mv,
  values,
  lock,
}: {
  account: string
  view: RiskView
  mv: RiskMarketView
  values: Map<string, bigint>
  lock: VersionLock
}) {
  const { t } = useT()
  const { label } = useInstruments()
  const market = mv.market
  const key = `levels:${market}`
  const synced = view.synced_us !== null && view.synced_us !== undefined
  const [drafts, setDrafts] = useState<Record<string, RowDraft>>({})
  const [added, setAdded] = useState<string[]>([])
  const [frozen, setFrozen] = useState<string[] | null>(null)
  const [symbolText, setSymbolText] = useState('')
  const [reason, setReason] = useState('')
  const [confirm, setConfirm] = useState<
    { kind: 'all' } | { kind: 'row'; symbol: string } | null
  >(null)
  const version = lock.versionOf(key)
  const staleFrom = lock.staleFrom(key)

  const bySymbol = new Map(mv.levels.map((r) => [r.symbol, r]))
  const qtyOf = (r: RiskLevelView): bigint | null =>
    r.qty_now !== null && r.qty_now !== undefined
      ? BigInt(r.qty_now)
      : r.base_qty !== null && r.base_qty !== undefined
        ? BigInt(r.base_qty)
        : null
  const sorted = [...mv.levels]
    .sort((a, b) =>
      compareLevels(
        {
          symbol: a.symbol,
          qty: qtyOf(a),
          value: values.get(levelKey(market, a.symbol)),
        },
        {
          symbol: b.symbol,
          qty: qtyOf(b),
          value: values.get(levelKey(market, b.symbol)),
        }
      )
    )
    .map((r) => r.symbol)
  // While edits are open the rows keep the order they had when editing began.
  const order = frozen
    ? [
        ...frozen.filter((s) => bySymbol.has(s)),
        ...sorted.filter((s) => !frozen.includes(s)),
      ]
    : sorted
  // Symbols added here, and drafted ones a refresh no longer lists, follow in the order added.
  const extra = [...new Set([...added, ...Object.keys(drafts)])].filter(
    (s) => !bySymbol.has(s)
  )
  const symbols = [...order, ...extra]

  const lines: Line[] = symbols.map((symbol) => {
    const lv = bySymbol.get(symbol) ?? null
    const d = drafts[symbol]
    const base = lv
      ? lv.base_qty !== null && lv.base_qty !== undefined
        ? BigInt(lv.base_qty)
        : null
      : synced
        ? 0n
        : null
    const now = lv ? (qtyOf(lv) ?? base) : base
    const lower = computeBound({
      side: 'lower',
      draft: d?.lower ?? null,
      current: lv?.lower_input ?? defaultBound('lower'),
      serverQty: lv?.lower,
      base,
      market,
    })
    const upper = computeBound({
      side: 'upper',
      draft: d?.upper ?? null,
      current: lv?.upper_input ?? defaultBound('upper'),
      serverQty: lv?.upper,
      base,
      market,
    })
    const check = checkLevels(lower, upper, market)
    const dirty = lower.changed || upper.changed
    const row = hasLevelError(check)
      ? null
      : levelRowToSend(symbol, lower, upper)
    const status: Status = dirty
      ? 'pending'
      : !lv
        ? 'added'
        : lv.source === 'manager'
          ? 'modified'
          : 'default'
    return {
      symbol,
      view: lv,
      base,
      now,
      lower,
      upper,
      check,
      row,
      dirty,
      status,
    }
  })

  const dirtyLines = lines.filter((l) => l.dirty)
  const errorLines = lines.filter((l) => hasLevelError(l.check))
  const rows = lines.flatMap((l) => (l.row ? [l.row] : []))
  const tooMany = rows.length > MAX_RISK_ROWS
  const canSave =
    rows.length > 0 &&
    errorLines.length === 0 &&
    !tooMany &&
    version !== undefined
  const editing = Object.keys(drafts).length > 0 || added.length > 0

  const startEdit = () => {
    lock.begin(key)
    if (!frozen) setFrozen(order)
  }
  const edit = (
    symbol: string,
    side: Side,
    driver: BoundDriver,
    text: string
  ) => {
    startEdit()
    setDrafts((ds) => ({
      ...ds,
      [symbol]: { ...ds[symbol], [side]: { driver, text } },
    }))
  }
  const discardAll = () => {
    setDrafts({})
    setAdded([])
    setFrozen(null)
    setReason('')
    lock.end(key)
  }
  const dropRow = (symbol: string) => {
    const nextDrafts = { ...drafts }
    delete nextDrafts[symbol]
    const nextAdded = added.filter((s) => s !== symbol)
    setDrafts(nextDrafts)
    setAdded(nextAdded)
    if (Object.keys(nextDrafts).length === 0 && nextAdded.length === 0) {
      setFrozen(null)
      lock.end(key)
    }
  }

  const symbol = normalizeSymbol(market, symbolText)
  const symbolOk = isLevelSymbol(market, symbol)
  const listed = bySymbol.has(symbol) || extra.includes(symbol)
  // A symbol still being typed is not flagged; a full-length one is checked at once.
  const addError =
    symbol.length < 6
      ? null
      : !symbolOk
        ? t('risk.symbolInvalid')
        : listed
          ? t('risk.symbolExists')
          : null
  const addSymbol = () => {
    if (!symbolOk || listed) return
    startEdit()
    setAdded((a) => [...a, symbol])
    setSymbolText('')
  }

  const save = useRiskWrite<SetLevelsVars>(
    'risk.set_levels',
    account,
    lock,
    (_, vars) => {
      toast.success(t('risk.levelsSaved', { account, n: vars.rows.length }))
      discardAll()
    }
  )
  const reset = useRiskWrite<ResetVars>(
    'risk.reset',
    account,
    lock,
    (_, vars) => {
      toast.success(t('risk.levelsReset', { account }))
      setConfirm(null)
      if (vars.symbols?.length === 1) dropRow(vars.symbols[0])
      else discardAll()
    }
  )

  const submit = () => {
    if (!canSave || version === undefined) return
    save.mutate({
      full_account: account,
      version,
      market,
      rows,
      reason: reason.trim(),
    })
  }
  const confirmReset = () => {
    if (!confirm || version === undefined) return
    reset.mutate({
      full_account: account,
      version,
      market,
      symbols: confirm.kind === 'row' ? [confirm.symbol] : undefined,
      reason: reason.trim(),
    })
  }

  const qtyInput = (l: Line, side: Side) => {
    const c = side === 'lower' ? l.lower : l.upper
    const err = side === 'lower' ? l.check.lower : l.check.upper
    return (
      <Input
        value={c.qtyText}
        placeholder={c.open ? t('risk.noLimit') : undefined}
        onChange={(e) => edit(l.symbol, side, 'qty', e.target.value)}
        aria-invalid={!!err || !!l.check.row}
        inputMode='decimal'
        className='h-8 w-28 text-end font-mono'
      />
    )
  }
  const pctInput = (l: Line, side: Side) => {
    const c = side === 'lower' ? l.lower : l.upper
    const err = side === 'lower' ? l.check.lower : l.check.upper
    return (
      <Input
        value={c.pctDisabled ? '' : c.pctText}
        placeholder={
          c.pctDisabled ? '—' : c.open ? t('risk.noLimit') : undefined
        }
        disabled={c.pctDisabled}
        title={c.pctDisabled ? t('risk.err.pctZeroBase') : undefined}
        onChange={(e) => edit(l.symbol, side, 'pct', e.target.value)}
        aria-invalid={!!err && c.error !== null}
        inputMode='decimal'
        className='h-8 w-24 text-end font-mono'
      />
    )
  }
  const qtyText = (v: bigint | null) => (
    <span className='font-mono tabular-nums'>{formatLevelQty(v, market)}</span>
  )
  const roomText = (v: Room) =>
    v === 'none' ? (
      <span className='text-muted-foreground'>{t('risk.noLimit')}</span>
    ) : (
      qtyText(v)
    )

  const columns: Column<Line>[] = [
    {
      id: 'instrument',
      header: t('common.instrument'),
      cell: (l) =>
        market === 'fx' ? (
          <span className='font-mono font-medium'>
            {l.symbol}
            <span className='ms-1 text-xs text-muted-foreground'>
              {fxBaseCcy(l.symbol)}
            </span>
          </span>
        ) : (
          <span className='font-medium'>{label(l.symbol, market)}</span>
        ),
    },
    {
      id: 'now',
      header: t('risk.qtyNow'),
      cell: (l) => qtyText(l.now),
      className: 'text-end',
    },
    {
      id: 'base',
      header: t('risk.baseQty'),
      cell: (l) =>
        l.base === null ? (
          <span className='text-xs text-muted-foreground'>
            {t('risk.pendingSync')}
          </span>
        ) : (
          qtyText(l.base)
        ),
      className: 'text-end',
    },
    {
      id: 'lowerPct',
      header: t('risk.lowerPct'),
      cell: (l) => pctInput(l, 'lower'),
    },
    {
      id: 'lowerQty',
      header: t('risk.lowerQty'),
      cell: (l) => qtyInput(l, 'lower'),
    },
    {
      id: 'upperPct',
      header: t('risk.upperPct'),
      cell: (l) => pctInput(l, 'upper'),
    },
    {
      id: 'upperQty',
      header: t('risk.upperQty'),
      cell: (l) => qtyInput(l, 'upper'),
    },
    {
      id: 'buy',
      header: t('risk.canBuy'),
      cell: (l) => roomText(roomOf(l.now, l.lower, l.upper, market).buy),
      className: 'text-end',
    },
    {
      id: 'sell',
      header: t('risk.canSell'),
      cell: (l) => roomText(roomOf(l.now, l.lower, l.upper, market).sell),
      className: 'text-end',
    },
    {
      id: 'status',
      header: t('common.status'),
      cell: (l) => (
        <ToneBadge tone={STATUS_TONE[l.status]}>
          {t(`risk.status.${l.status}`)}
        </ToneBadge>
      ),
    },
    {
      id: 'actions',
      header: '',
      cell: (l) =>
        !l.view || drafts[l.symbol] ? (
          <Button
            variant='ghost'
            size='icon'
            className='size-8'
            title={l.view ? t('risk.undo') : t('risk.remove')}
            onClick={() => dropRow(l.symbol)}
          >
            {l.view ? <Undo2 className='size-4' /> : <X className='size-4' />}
          </Button>
        ) : l.view?.source === 'manager' ? (
          <Button
            variant='ghost'
            size='icon'
            className='size-8'
            title={t('risk.resetDefault')}
            onClick={() => setConfirm({ kind: 'row', symbol: l.symbol })}
          >
            <RotateCcw className='size-4' />
          </Button>
        ) : null,
    },
  ]

  return (
    <div className='space-y-3 pt-2'>
      {mv.market_off ? (
        <Alert>
          <TriangleAlert />
          <AlertTitle>{t('risk.marketOff')}</AlertTitle>
          <AlertDescription>{t('risk.marketOffHint')}</AlertDescription>
        </Alert>
      ) : null}
      <div className='flex flex-wrap items-start gap-2'>
        <div className='grid gap-1'>
          <div className='flex gap-2'>
            <Input
              value={symbolText}
              onChange={(e) => setSymbolText(e.target.value)}
              onKeyDown={(e) => {
                if (e.key === 'Enter') addSymbol()
              }}
              placeholder={t(`risk.addSymbolHint.${market}`)}
              maxLength={6}
              aria-invalid={!!addError}
              className='h-9 w-56 font-mono'
            />
            <Button
              variant='outline'
              onClick={addSymbol}
              disabled={!symbolOk || listed}
            >
              <Plus /> {t('risk.addSymbol')}
            </Button>
          </div>
          {addError ? (
            <p className='text-sm text-destructive'>{addError}</p>
          ) : symbolOk ? (
            <p className='leading-tight'>
              <InstrumentHint symbol={symbol} market={market} />
            </p>
          ) : null}
        </div>
        <span className='self-center text-xs text-muted-foreground'>
          {market === 'cna' ? t('risk.unitLots') : t('risk.unitBase')}
        </span>
        <div className='ms-auto'>
          <Button
            variant='outline'
            onClick={() => setConfirm({ kind: 'all' })}
            disabled={!mv.levels.some((r) => r.source === 'manager')}
          >
            {t('risk.resetAll')}
          </Button>
        </div>
      </div>

      <SimpleTable
        columns={columns}
        rows={lines}
        rowKey={(l) => l.symbol}
        empty={t('risk.levelsEmpty')}
        className='[&_td]:py-1.5'
      />

      {errorLines.length > 0 ? (
        <ul className='space-y-0.5 text-sm text-destructive'>
          {errorLines.map((l) => (
            <li key={l.symbol}>
              <span>{label(l.symbol, market)}</span>:{' '}
              {[l.check.lower, l.check.upper, l.check.row]
                .filter((e): e is LevelError => !!e)
                .filter((e, i, all) => all.indexOf(e) === i)
                .map((e) => t(ERROR_TEXT[e]))
                .join(' · ')}
            </li>
          ))}
        </ul>
      ) : null}
      {tooMany ? (
        <p className='text-sm text-destructive'>
          {t('risk.tooMany', { n: MAX_RISK_ROWS })}
        </p>
      ) : null}

      <Field label={t('common.reasonOptional')}>
        <Input value={reason} onChange={(e) => setReason(e.target.value)} />
      </Field>
      {staleFrom !== null ? (
        <StaleAlert
          from={staleFrom}
          to={lock.current ?? staleFrom}
          onReload={() => void lock.reload(key)}
        />
      ) : null}
      <WriteError error={save.error} onReload={() => void lock.reload(key)} />
      <div className='flex flex-wrap items-center justify-end gap-2'>
        {dirtyLines.length > 0 ? (
          <span className='me-auto text-sm text-muted-foreground'>
            {t('risk.changes', { n: dirtyLines.length })}
          </span>
        ) : null}
        {editing ? (
          <Button
            variant='ghost'
            onClick={discardAll}
            disabled={save.isPending}
          >
            {t('risk.discard')}
          </Button>
        ) : null}
        <SubmitButton
          pending={save.isPending}
          entry={save.entry}
          disabled={!canSave}
          onClick={submit}
        >
          {t('risk.saveLevels')}
        </SubmitButton>
      </div>

      <ConfirmDialog
        open={!!confirm}
        onOpenChange={(o) => !o && !reset.isPending && setConfirm(null)}
        title={
          confirm?.kind === 'row' ? t('risk.resetDefault') : t('risk.resetAll')
        }
        desc={
          confirm?.kind === 'row'
            ? t('risk.resetRowDesc', { symbol: label(confirm.symbol, market) })
            : t('risk.resetAllDesc', { account, market: t(`market.${market}`) })
        }
        destructive
        isLoading={reset.isPending}
        handleConfirm={confirmReset}
      >
        <WriteError
          error={reset.error}
          onReload={() => void lock.reload(key)}
        />
      </ConfirmDialog>
    </div>
  )
}
