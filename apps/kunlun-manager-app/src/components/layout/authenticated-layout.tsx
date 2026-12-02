import { useEffect } from 'react'
import { useQueryClient } from '@tanstack/react-query'
import { Outlet, useNavigate } from '@tanstack/react-router'
import { toast } from 'sonner'
import { useT } from '@/i18n/provider'
import { useSession } from '@/stores/session'
import { getPref } from '@/lib/prefs'
import { cn } from '@/lib/utils'
import { LayoutProvider } from '@/context/layout-provider'
import { SearchProvider } from '@/context/search-provider'
import { SidebarInset, SidebarProvider } from '@/components/ui/sidebar'
import { AppSidebar } from '@/components/layout/app-sidebar'
import { ReloginDialog } from '@/components/relogin-dialog'
import { SkipToMain } from '@/components/skip-to-main'
import { InstrumentScheduler } from '@/features/instruments/scheduler'

type AuthenticatedLayoutProps = {
  children?: React.ReactNode
}

export function AuthenticatedLayout({ children }: AuthenticatedLayoutProps) {
  const defaultOpen = getPref('sidebar_state') !== 'false'
  const conn = useSession((s) => s.conn)
  const closedReason = useSession((s) => s.closedReason)
  const navigate = useNavigate()
  const qc = useQueryClient()
  const { t } = useT()

  // A client that stopped for good (signed out elsewhere, a TLS failure) needs the user to sign in again.
  useEffect(() => {
    if (conn?.kind === 'closed') {
      toast.error(t('banner.closed'), {
        description: closedReason ?? undefined,
      })
      useSession.getState().clear(closedReason)
      qc.clear()
      void navigate({ to: '/sign-in', replace: true })
    }
  }, [conn, closedReason, navigate, qc, t])

  return (
    <SearchProvider>
      <LayoutProvider>
        <SidebarProvider defaultOpen={defaultOpen}>
          <SkipToMain />
          <AppSidebar />
          <SidebarInset
            className={cn(
              // Content container for container queries
              '@container/content',

              // A fixed layout fills the window height
              'has-data-[layout=fixed]:h-svh',

              // A fixed layout inside an inset sidebar leaves room for the margins
              'peer-data-[variant=inset]:has-data-[layout=fixed]:h-[calc(100svh-(var(--spacing)*4))]'
            )}
          >
            {children ?? <Outlet />}
          </SidebarInset>
        </SidebarProvider>
      </LayoutProvider>
      <ReloginDialog />
      <InstrumentScheduler />
    </SearchProvider>
  )
}
