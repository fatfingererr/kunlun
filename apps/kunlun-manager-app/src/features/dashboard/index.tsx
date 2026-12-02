import { useState } from 'react'
import { Pencil } from 'lucide-react'
import { useT } from '@/i18n/provider'
import { useSession } from '@/stores/session'
import { dashboardFundPref, getPref, setPref } from '@/lib/prefs'
import type { PnlAnswer } from '@/lib/types'
import { useFundHeading, useFundLabel } from '@/hooks/use-fund-label'
import { useFunds } from '@/hooks/use-funds'
import { useManagerQuery } from '@/hooks/use-manager'
import { useViewer } from '@/hooks/use-viewer'
import { Button } from '@/components/ui/button'
import { FundSelect } from '@/components/fields'
import { PageShell } from '@/components/layout/page-shell'
import { FundRenameDialog } from '@/features/funds/fund-rename-dialog'
import { FundBoard } from './fund-board'
import { FundPnlCard } from './fund-pnl-card'
import { RecentTransfers } from './recent-transfers'
import { SoleFundPnl } from './sole-fund-pnl'
import { SystemCards } from './system-cards'

/** How often the fund PnL cards are read again. */
const PNL_REFRESH_MS = 30_000

/**
 * The start page, composed per viewer from shared blocks:
 *
 * | Viewer | Blocks |
 * |---|---|
 * | admin | system cards, fund PnL (chart and table of every fund), recent transfers |
 * | manager of one fund | that fund's daily PnL ({@link FundBoard}; renaming the fund), recent transfers |
 * | manager of several funds | a picker of its funds, the picked fund's daily PnL, recent transfers |
 *
 * A manager of several funds starts with the fund it picked last on this computer (per login),
 * the first time with the one of the smallest code. When the system service does not provide the
 * fund's daily PnL, a manager sees the fund PnL cards instead (the tiles and the intraday curve of
 * its one fund, the fund table of several). Funds are shown as `name (code)`; the fund of a
 * manager of one fund is named as a heading names it (`新手村基金(A001)`).
 */
export function Dashboard() {
  const { t } = useT()
  const viewer = useViewer()
  const fundName = useFundLabel()
  const fundHeading = useFundHeading()
  const { funds } = useFunds()
  const [renaming, setRenaming] = useState(false)
  const sole = viewer.soleFund
    ? funds.find((f) => f.code === viewer.soleFund)
    : undefined

  const desc = viewer.isAdmin
    ? t('dashboard.descAdmin')
    : viewer.soleFund
      ? t('dashboard.descSoleFund', { fund: fundHeading(viewer.soleFund) })
      : t('dashboard.descManager', {
          funds: viewer.funds.map(fundName).join(', ') || '—',
        })

  return (
    <PageShell
      title={t('dashboard.title')}
      desc={desc}
      actions={
        sole ? (
          <Button variant='outline' size='sm' onClick={() => setRenaming(true)}>
            <Pencil className='size-4' />
            {t('funds.rename')}
          </Button>
        ) : null
      }
    >
      <div className='space-y-4'>
        {viewer.isAdmin ? (
          <>
            <SystemCards />
            <AllFundsPnl />
          </>
        ) : (
          <ManagerPnl />
        )}
        <RecentTransfers />
      </div>
      {renaming && sole ? (
        <FundRenameDialog fund={sole} onOpenChange={setRenaming} />
      ) : null}
    </PageShell>
  )
}

/** The fund PnL of every fund the session sees: a bar per fund and the fund table. */
function AllFundsPnl() {
  const pnl = useManagerQuery<PnlAnswer>(
    'pnl.fund',
    {},
    { refetchInterval: PNL_REFRESH_MS }
  )
  return <FundPnlCard pnl={pnl} />
}

/** The tiles and the intraday curve of a manager's one fund. */
function SoleFundCards({ fund }: { fund: string }) {
  const fundHeading = useFundHeading()
  const pnl = useManagerQuery<PnlAnswer>(
    'pnl.fund',
    {},
    { refetchInterval: PNL_REFRESH_MS }
  )
  return <SoleFundPnl fund={fund} label={fundHeading(fund)} pnl={pnl} />
}

/**
 * A manager's dashboard PnL: the daily PnL of its one fund, or of the fund picked among its
 * several (kept per login); the fund PnL cards when the system service does not provide it.
 */
function ManagerPnl() {
  const { t } = useT()
  const viewer = useViewer()
  const queueKey = useSession((s) => s.login?.queue_key ?? '')
  const own = [...viewer.funds].sort()
  const prefName = dashboardFundPref(queueKey)
  const [picked, setPicked] = useState<string | null>(() => {
    const kept = getPref(prefName)
    return kept && own.includes(kept) ? kept : null
  })
  const fund =
    viewer.soleFund ?? (picked && own.includes(picked) ? picked : own[0])
  if (!fund) {
    return (
      <p className='text-sm text-muted-foreground'>{t('dashboard.noPnl')}</p>
    )
  }
  const pick = (code: string) => {
    if (!own.includes(code)) return
    setPicked(code)
    setPref(prefName, code)
  }
  return (
    <FundBoard
      key={fund}
      fund={fund}
      header={
        viewer.soleFund ? null : (
          <div className='flex items-center gap-2'>
            <span className='text-sm text-muted-foreground'>
              {t('common.fund')}
            </span>
            <FundSelect value={fund} onChange={pick} className='w-64' />
          </div>
        )
      }
      fallback={
        viewer.soleFund ? <SoleFundCards fund={fund} /> : <AllFundsPnl />
      }
    />
  )
}
