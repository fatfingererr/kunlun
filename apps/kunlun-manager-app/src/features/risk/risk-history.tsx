import { useState } from 'react'
import { useT } from '@/i18n/provider'
import { isMessageKey } from '@/i18n/translate'
import {
  defaultBound,
  DEFAULT_LIMIT,
  formatBound,
  formatLimitInput,
  formatScaled,
  isLevelState,
  isLimitState,
  limitMode,
  parseScaled,
  RISK_OP_BASELINE,
  RISK_OP_FUNDING_ADJ,
  withBaselineRow,
  type HistoryItem,
} from '@/lib/risk'
import { formatUs } from '@/lib/time'
import type {
  LevelBound,
  Market,
  RiskEventRow,
  RiskLevelState,
  RiskLimitState,
  RiskView,
} from '@/lib/types'
import { useCcyName } from '@/hooks/use-ccy-name'
import { useManagerList } from '@/hooks/use-manager'
import { Card, CardContent, CardHeader, CardTitle } from '@/components/ui/card'
import {
  Sheet,
  SheetContent,
  SheetDescription,
  SheetHeader,
  SheetTitle,
} from '@/components/ui/sheet'
import { ToneBadge } from '@/components/badges'
import { JsonBlock, KeyValues, OptionSelect } from '@/components/fields'
import { SimpleTable, type Column } from '@/components/simple-table'

/**
 * The adjustment log of an account (`risk.history`, newest first), filtered by currency or
 * market, with the day's rollover sync among the rows. A row opens a drawer with the state
 * before and after the change.
 */
export function RiskHistory({
  account,
  view,
}: {
  account: string
  view?: RiskView
}) {
  const { t, lang } = useT()
  const ccyName = useCcyName()
  const [ccy, setCcy] = useState('')
  const [market, setMarket] = useState('')
  const [open, setOpen] = useState<HistoryItem | null>(null)
  const list = useManagerList<RiskEventRow>('risk.history', {
    full_account: account,
    ccy,
    market,
  })
  const items = withBaselineRow(
    list.rows,
    view ? { day: view.day, synced_us: view.synced_us } : null,
    !list.isLoading && !list.hasNextPage
  )
  const zh = lang === 'zh-CN'
  const sep = zh ? '；' : '; '
  const paren = (s: string) => (zh ? `（${s}）` : ` (${s})`)

  const opName = (op: string) => {
    if (op === RISK_OP_BASELINE) return t('risk.op.baseline')
    if (op === RISK_OP_FUNDING_ADJ) return t('risk.op.funding')
    const key = `op.${op}`
    return isMessageKey(key) ? t(key) : op
  }

  const limitText = (s: RiskLimitState | null, c: string) => {
    const state = s ?? DEFAULT_LIMIT
    const text = formatLimitInput(state, c)
    const amount = s ? parseScaled(s.limit, 10) : null
    return limitMode(state) === 'pct' && amount !== null
      ? text + paren(formatScaled(amount, c))
      : text
  }

  const levelText = (
    before: RiskLevelState | null,
    after: RiskLevelState,
    m: Market
  ) => {
    const parts: string[] = []
    const lowerFrom = before?.lower_input ?? defaultBound('lower')
    const upperFrom = before?.upper_input ?? defaultBound('upper')
    const text = (b: LevelBound) => formatBound(b, m, t('risk.noLimit'))
    const lowerTo = text(after.lower_input)
    const upperTo = text(after.upper_input)
    if (text(lowerFrom) !== lowerTo)
      parts.push(t('risk.lowerChange', { from: text(lowerFrom), to: lowerTo }))
    if (text(upperFrom) !== upperTo)
      parts.push(t('risk.upperChange', { from: text(upperFrom), to: upperTo }))
    return parts.length > 0 ? parts.join(sep) : `${lowerTo} / ${upperTo}`
  }

  const baselineText = () => {
    if (!view) return t('risk.op.baseline')
    const pools = view.pools
      .filter((p) => p.base_cash !== null && p.base_cash !== undefined)
      .map(
        (p) => `${p.ccy} ${formatScaled(parseScaled(p.base_cash, 10), p.ccy)}`
      )
    const held = view.markets.reduce(
      (n, m) => n + m.levels.filter((l) => !!l.base_qty).length,
      0
    )
    return [...pools, t('risk.baselineSymbols', { n: held })].join(sep)
  }

  const changeText = (item: HistoryItem): string => {
    if (item.kind === 'baseline') return baselineText()
    const r = item.row
    if (r.target_kind === 'limit') {
      const c = r.ccy ?? ''
      const after = isLimitState(r.after) ? r.after : null
      const before = isLimitState(r.before) ? r.before : null
      const change = `${limitText(before, c)} → ${after ? limitText(after, c) : '—'}`
      if (r.op === RISK_OP_FUNDING_ADJ) {
        const adj =
          r.base && 'adjustments' in r.base
            ? parseScaled(r.base.adjustments?.funding_adj, 10)
            : null
        return adj === null
          ? change
          : `${t('risk.adjFunding')} ${formatScaled(adj, c)}${sep}${change}`
      }
      return change
    }
    if (isLevelState(r.after) && r.market)
      return levelText(
        isLevelState(r.before) ? r.before : null,
        r.after,
        r.market
      )
    return '—'
  }

  const targetText = (item: HistoryItem) => {
    if (item.kind === 'baseline') return t('risk.allTargets')
    const r = item.row
    if (r.target_kind === 'limit')
      return t('risk.targetLimit', { ccy: r.ccy ? ccyName(r.ccy) : '—' })
    return `${r.market ? t(`market.${r.market}`) : ''} ${r.symbol ?? ''}`.trim()
  }

  const actor = (item: HistoryItem) => {
    const role = item.kind === 'event' ? item.row.actor_role : null
    if (item.kind === 'baseline' || !role)
      return <ToneBadge tone='muted'>{t('risk.system')}</ToneBadge>
    const r = item.row
    const who =
      r.actor_username ??
      (r.actor_user_id != null ? `#${r.actor_user_id}` : '—')
    return `${who} ${t(`role.${role}`)}`
  }

  const timeOf = (item: HistoryItem) =>
    item.kind === 'baseline' ? item.synced_us : item.row.created_us

  const columns: Column<HistoryItem>[] = [
    {
      id: 'time',
      header: t('common.time'),
      cell: (i) => formatUs(timeOf(i), lang),
    },
    {
      id: 'op',
      header: t('common.operation'),
      cell: (i) =>
        i.kind === 'baseline' ? t('risk.op.baseline') : opName(i.row.op),
    },
    { id: 'actor', header: t('common.actor'), cell: actor },
    { id: 'target', header: t('common.target'), cell: targetText },
    {
      id: 'change',
      header: t('risk.change'),
      cell: (i) => (
        <span className='font-mono text-xs whitespace-normal'>
          {changeText(i)}
        </span>
      ),
    },
    {
      id: 'reason',
      header: t('common.reason'),
      cell: (i) =>
        i.kind === 'event' && i.row.reason ? (
          <span className='whitespace-normal'>{i.row.reason}</span>
        ) : (
          '—'
        ),
    },
    {
      id: 'replay',
      header: '',
      cell: (i) =>
        i.kind === 'event' && i.row.pending_replay ? (
          <ToneBadge tone='muted'>{t('transfers.pendingReplay')}</ToneBadge>
        ) : null,
    },
  ]

  const ccyOptions = (view?.pools ?? []).map((p) => ({
    value: p.ccy,
    label: ccyName(p.ccy),
  }))
  const marketOptions = (view?.markets ?? []).map((m) => ({
    value: m.market,
    label: t(`market.${m.market}`),
  }))

  return (
    <Card className='gap-4'>
      <CardHeader className='flex flex-wrap items-center justify-between gap-2'>
        <CardTitle>{t('risk.history')}</CardTitle>
        <div className='flex flex-wrap gap-2'>
          <OptionSelect
            value={ccy}
            onChange={setCcy}
            allLabel={`${t('common.currency')}: ${t('common.all')}`}
            options={ccyOptions}
          />
          <OptionSelect
            value={market}
            onChange={setMarket}
            allLabel={`${t('common.market')}: ${t('common.all')}`}
            options={marketOptions}
          />
        </div>
      </CardHeader>
      <CardContent>
        <SimpleTable
          columns={columns}
          rows={items}
          rowKey={(i) =>
            i.kind === 'baseline' ? `baseline|${i.day}` : String(i.row.event_id)
          }
          loading={list.isLoading}
          error={list.error}
          onRowClick={setOpen}
          hasMore={list.hasNextPage}
          loadingMore={list.isFetchingNextPage}
          onLoadMore={() => void list.fetchNextPage()}
        />
      </CardContent>
      <Sheet open={!!open} onOpenChange={(o) => !o && setOpen(null)}>
        <SheetContent className='w-full overflow-y-auto sm:max-w-2xl'>
          <SheetHeader>
            <SheetTitle>
              {open
                ? open.kind === 'baseline'
                  ? t('risk.op.baseline')
                  : opName(open.row.op)
                : ''}
            </SheetTitle>
            <SheetDescription className='font-mono text-xs'>
              {open?.kind === 'event' ? open.row.target_key : open?.day}
            </SheetDescription>
          </SheetHeader>
          {open ? (
            <div className='space-y-4 px-4 pb-8'>
              <KeyValues
                items={[
                  [t('common.time'), formatUs(timeOf(open), lang)],
                  [
                    t('pnl.tradingDay'),
                    open.kind === 'event' ? open.row.day : open.day,
                  ],
                  [t('common.target'), targetText(open)],
                  [t('risk.change'), changeText(open)],
                  [t('common.actor'), actor(open)],
                  ...(open.kind === 'event'
                    ? ([
                        [
                          t('common.operation'),
                          <span key='o' className='font-mono'>
                            {open.row.op}
                          </span>,
                        ],
                        [t('common.version'), open.row.version],
                        [t('audit.peerIp'), open.row.peer_ip ?? '—'],
                        [
                          t('common.requestId'),
                          <span key='r' className='font-mono text-xs'>
                            {open.row.request_id}
                          </span>,
                        ],
                        [t('common.reason'), open.row.reason || '—'],
                      ] as [React.ReactNode, React.ReactNode][])
                    : []),
                ]}
              />
              {open.kind === 'event' ? (
                <>
                  <section>
                    <h4 className='mb-1 font-medium'>{t('audit.before')}</h4>
                    <JsonBlock value={open.row.before} />
                  </section>
                  <section>
                    <h4 className='mb-1 font-medium'>{t('audit.after')}</h4>
                    <JsonBlock value={open.row.after} />
                  </section>
                  <section>
                    <h4 className='mb-1 font-medium'>
                      {t('risk.baseAtChange')}
                    </h4>
                    <JsonBlock value={open.row.base} />
                  </section>
                </>
              ) : null}
            </div>
          ) : null}
        </SheetContent>
      </Sheet>
    </Card>
  )
}
