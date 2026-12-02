import { useMemo, useState } from 'react'
import {
  Bar,
  BarChart,
  CartesianGrid,
  ResponsiveContainer,
  Tooltip,
  XAxis,
  YAxis,
} from 'recharts'
import { useT } from '@/i18n/provider'
import { formatAmount } from '@/lib/money'
import { useCcyName } from '@/hooks/use-ccy-name'
import { useFundLabel } from '@/hooks/use-fund-label'
import {
  Card,
  CardContent,
  CardDescription,
  CardHeader,
  CardTitle,
} from '@/components/ui/card'
import { OptionSelect } from '@/components/fields'
import { AsOf, PnlTable } from '@/features/pnl/pnl-table'
import type { PnlQuery } from './types'

/** PnL of several funds: a bar per fund and market in one currency, and the fund table. */
export function FundPnlCard({ pnl }: { pnl: PnlQuery }) {
  const { t } = useT()
  const fundName = useFundLabel()
  const ccyName = useCcyName()
  const rows = useMemo(() => pnl.data?.rows ?? [], [pnl.data])
  const currencies = useMemo(
    () => [...new Set(rows.map((r) => r.ccy))].sort(),
    [rows]
  )
  const [ccyChoice, setCcy] = useState('')
  const ccy = currencies.includes(ccyChoice) ? ccyChoice : (currencies[0] ?? '')
  // One bar per fund and market in the chosen currency; currencies are never mixed.
  const chart = rows
    .filter((r) => r.ccy === ccy)
    .map((r) => ({
      name: `${fundName(r.fund ?? r.node_key)} ${r.market}`,
      value: Number(r.day_net),
    }))

  return (
    <Card>
      <CardHeader>
        <CardTitle>{t('dashboard.fundPnl')}</CardTitle>
        <CardDescription>{t('dashboard.perCurrency')}</CardDescription>
      </CardHeader>
      <CardContent className='space-y-3'>
        {currencies.length > 0 ? (
          <div className='space-y-2'>
            <div className='flex items-center justify-between gap-2'>
              <p className='text-sm font-medium'>{t('dashboard.chart')}</p>
              <OptionSelect
                value={ccy}
                onChange={setCcy}
                options={currencies.map((c) => ({
                  value: c,
                  label: ccyName(c),
                }))}
                className='w-40 min-w-0'
              />
            </div>
            <div className='h-56'>
              <ResponsiveContainer width='100%' height='100%'>
                <BarChart data={chart}>
                  <CartesianGrid strokeDasharray='3 3' vertical={false} />
                  <XAxis
                    dataKey='name'
                    fontSize={12}
                    tickLine={false}
                    axisLine={false}
                  />
                  <YAxis
                    fontSize={12}
                    tickLine={false}
                    axisLine={false}
                    width={80}
                  />
                  <Tooltip
                    formatter={(v) => `${formatAmount(String(v), ccy)} ${ccy}`}
                  />
                  <Bar
                    dataKey='value'
                    fill='var(--chart-1)'
                    radius={[4, 4, 0, 0]}
                  />
                </BarChart>
              </ResponsiveContainer>
            </div>
          </div>
        ) : null}
        <PnlTable
          rows={rows}
          level='fund'
          loading={pnl.isLoading}
          error={pnl.error}
        />
        <AsOf asOfUs={pnl.data?.as_of_us} />
      </CardContent>
    </Card>
  )
}
