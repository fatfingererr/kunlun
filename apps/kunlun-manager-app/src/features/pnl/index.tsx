import { useState } from 'react'
import { Link } from '@tanstack/react-router'
import { useT } from '@/i18n/provider'
import { formatQty } from '@/lib/money'
import { formatDay } from '@/lib/time'
import type {
  CashRow,
  LotRow,
  PnlAccountDetailAnswer,
  PnlAnswer,
} from '@/lib/types'
import { useCcyName } from '@/hooks/use-ccy-name'
import { useInstruments } from '@/hooks/use-instruments'
import { useManagerQuery } from '@/hooks/use-manager'
import { Button } from '@/components/ui/button'
import { Card, CardContent, CardHeader, CardTitle } from '@/components/ui/card'
import { FundSelect, OptionSelect } from '@/components/fields'
import { PageShell } from '@/components/layout/page-shell'
import { Amount } from '@/components/money'
import { SimpleTable, type Column } from '@/components/simple-table'
import { ACCOUNT_BOARD_REFRESH_MS, AccountBoard } from './account-board'
import { AsOf, MarkPrice, PnlTable } from './pnl-table'

const CURRENCIES = ['CNY', 'USD', 'HKD', 'EUR', 'JPY']

function Filters({
  market,
  setMarket,
  ccy,
  setCcy,
}: {
  market: string
  setMarket: (v: string) => void
  ccy: string
  setCcy: (v: string) => void
}) {
  const { t } = useT()
  const ccyName = useCcyName()
  return (
    <>
      <OptionSelect
        value={market}
        onChange={setMarket}
        allLabel={t('common.all')}
        options={[
          { value: 'cna', label: t('market.cna') },
          { value: 'fx', label: t('market.fx') },
        ]}
      />
      <OptionSelect
        value={ccy}
        onChange={setCcy}
        allLabel={t('common.all')}
        options={CURRENCIES.map((c) => ({ value: c, label: ccyName(c) }))}
      />
    </>
  )
}

/** Account PnL rows of a fund (or of every fund the session sees). */
export function AccountPnl({ fund }: { fund?: string }) {
  const { t } = useT()
  const [picked, setPicked] = useState('')
  const [market, setMarket] = useState('')
  const [ccy, setCcy] = useState('')
  const q = useManagerQuery<PnlAnswer>(
    'pnl.accounts',
    { fund: fund ?? picked, market, ccy },
    { refetchInterval: 30_000 }
  )
  return (
    <div className='space-y-3'>
      <div className='flex flex-wrap gap-2'>
        {!fund ? (
          <FundSelect value={picked} onChange={setPicked} allowAll />
        ) : null}
        <Filters
          market={market}
          setMarket={setMarket}
          ccy={ccy}
          setCcy={setCcy}
        />
      </div>
      <p className='text-xs text-muted-foreground'>{t('pnl.noCurrencySum')}</p>
      <PnlTable
        rows={q.data?.rows ?? []}
        level='account'
        loading={q.isLoading}
        error={q.error}
        drawdown
      />
      <AsOf asOfUs={q.data?.as_of_us} />
    </div>
  )
}

export function Pnl() {
  const { t } = useT()
  return (
    <PageShell title={t('pnl.title')} desc={t('pnl.desc')}>
      <AccountPnl />
    </PageShell>
  )
}

/**
 * One account: its PnL board at the top ({@link AccountBoard}), then its rows per market and
 * currency, positions, open lots and cash.
 */
export function PnlAccountDetail({ account }: { account: string }) {
  const { t } = useT()
  const ccyName = useCcyName()
  const { label } = useInstruments()
  const [market, setMarket] = useState('')
  const [ccy, setCcy] = useState('')
  const q = useManagerQuery<PnlAccountDetailAnswer>(
    'pnl.account_detail',
    { full_account: account, market, ccy },
    { refetchInterval: ACCOUNT_BOARD_REFRESH_MS }
  )
  const d = q.data

  const lotCols: Column<LotRow>[] = [
    {
      id: 'instrument',
      header: t('common.instrument'),
      cell: (l) => `${l.market} ${label(l.symbol, l.market)}`,
    },
    { id: 'day', header: t('pnl.openDay'), cell: (l) => formatDay(l.open_day) },
    {
      id: 'qty',
      header: t('common.qty'),
      cell: (l) => formatQty(l.qty),
      className: 'text-end font-mono',
    },
    {
      id: 'px',
      header: t('pnl.openPx'),
      cell: (l) => <Amount value={l.open_px} ccy={l.ccy} signed={false} />,
      className: 'text-end',
    },
    {
      id: 'fee',
      header: t('pnl.openFee'),
      cell: (l) => <Amount value={l.open_fee} ccy={l.ccy} signed={false} />,
      className: 'text-end',
    },
    {
      id: 'tax',
      header: t('pnl.openTax'),
      cell: (l) => <Amount value={l.open_tax} ccy={l.ccy} signed={false} />,
      className: 'text-end',
    },
    {
      id: 'cost',
      header: t('pnl.cost'),
      cell: (l) => <Amount value={l.cost} ccy={l.ccy} signed={false} />,
      className: 'text-end',
    },
    {
      id: 'mark',
      header: t('pnl.mark'),
      cell: (l) => <MarkPrice value={l.mark} ccy={l.ccy} tsUs={l.mark_ts_us} />,
      className: 'text-end',
    },
    { id: 'ccy', header: t('common.currency'), cell: (l) => ccyName(l.ccy) },
    {
      id: 'exec',
      header: 'ExecID',
      cell: (l) => <span className='font-mono text-xs'>{l.open_exec_id}</span>,
    },
  ]
  const cashCols: Column<CashRow>[] = [
    { id: 'ccy', header: t('common.currency'), cell: (c) => ccyName(c.ccy) },
    {
      id: 'cash',
      header: t('pnl.cash'),
      cell: (c) => <Amount value={c.cash} ccy={c.ccy} />,
      className: 'text-end',
    },
    {
      id: 'transfers',
      header: t('pnl.transfers'),
      cell: (c) => <Amount value={c.transfers} ccy={c.ccy} />,
      className: 'text-end',
    },
    {
      id: 'flows',
      header: t('pnl.flows'),
      cell: (c) => <Amount value={c.flows} ccy={c.ccy} />,
      className: 'text-end',
    },
    {
      id: 'orders',
      header: t('pnl.orders'),
      cell: (c) => <Amount value={c.orders} ccy={c.ccy} signed={false} />,
      className: 'text-end',
    },
    {
      id: 'margin',
      header: t('pnl.margin'),
      cell: (c) => <Amount value={c.margin} ccy={c.ccy} signed={false} />,
      className: 'text-end',
    },
    {
      id: 'recallable',
      header: t('pnl.recallable'),
      cell: (c) => (
        <Amount
          value={c.recallable}
          ccy={c.ccy}
          signed={false}
          className='font-semibold'
        />
      ),
      className: 'text-end',
    },
  ]

  return (
    <PageShell
      title={`${t('pnl.detail')} · ${account}`}
      desc={t('pnl.noCurrencySum')}
      actions={
        <>
          <Button asChild variant='outline' size='sm'>
            <Link to='/transfers' search={{ account }}>
              {t('nav.transfers')}
            </Link>
          </Button>
          <Button asChild variant='outline' size='sm'>
            <Link to='/risk/$account' params={{ account }}>
              {t('nav.risk')}
            </Link>
          </Button>
          <Button asChild variant='outline' size='sm'>
            <Link to='/pnl'>{t('common.back')}</Link>
          </Button>
        </>
      }
    >
      <div className='mb-6'>
        <AccountBoard account={account} page={q} filter={{ market, ccy }} />
      </div>
      <div className='mb-3 flex flex-wrap gap-2'>
        <Filters
          market={market}
          setMarket={setMarket}
          ccy={ccy}
          setCcy={setCcy}
        />
      </div>
      <div className='space-y-4'>
        <PnlTable
          rows={d?.account ?? []}
          level='account'
          loading={q.isLoading}
          error={q.error}
          drawdown
        />
        <AsOf asOfUs={d?.as_of_us} />
        <Card>
          <CardHeader>
            <CardTitle>{t('pnl.cash')}</CardTitle>
          </CardHeader>
          <CardContent>
            <SimpleTable
              columns={cashCols}
              rows={d?.cash ?? []}
              rowKey={(c) => c.ccy}
              loading={q.isLoading}
            />
          </CardContent>
        </Card>
        <Card>
          <CardHeader>
            <CardTitle>{t('pnl.symbols')}</CardTitle>
          </CardHeader>
          <CardContent>
            <PnlTable
              rows={d?.symbols ?? []}
              level='symbol'
              loading={q.isLoading}
              drawdown
            />
          </CardContent>
        </Card>
        <Card>
          <CardHeader>
            <CardTitle>{t('pnl.lots')}</CardTitle>
          </CardHeader>
          <CardContent>
            <SimpleTable
              columns={lotCols}
              rows={d?.lots ?? []}
              rowKey={(l) => `${l.open_exec_id}|${l.symbol}`}
              loading={q.isLoading}
            />
          </CardContent>
        </Card>
      </div>
    </PageShell>
  )
}
