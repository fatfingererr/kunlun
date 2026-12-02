import { Link } from '@tanstack/react-router'
import {
  Activity,
  ArrowLeftRight,
  BookText,
  Building2,
  CalendarDays,
  ChartLine,
  Database,
  Landmark,
  LayoutDashboard,
  ListChecks,
  Megaphone,
  Package,
  Radio,
  ScrollText,
  Settings,
  ShieldCheck,
  UserCog,
  Users,
} from 'lucide-react'
import { Logo } from '@/assets/logo'
import { useT } from '@/i18n/provider'
import { useSession } from '@/stores/session'
import { navFor, type NavIcon } from '@/lib/nav'
import { useLayout } from '@/context/layout-provider'
import {
  Sidebar,
  SidebarContent,
  SidebarFooter,
  SidebarHeader,
  SidebarMenu,
  SidebarMenuButton,
  SidebarMenuItem,
  SidebarRail,
} from '@/components/ui/sidebar'
import { NavGroup } from './nav-group'
import { NavUser } from './nav-user'

const NAV_ICONS: Record<NavIcon, React.ElementType> = {
  dashboard: LayoutDashboard,
  funds: Building2,
  managers: UserCog,
  accounts: Users,
  tasks: ListChecks,
  bank: Landmark,
  transfers: ArrowLeftRight,
  risk: ShieldCheck,
  ledger: BookText,
  pnl: ChartLine,
  publish: Radio,
  calendar: CalendarDays,
  instruments: Package,
  quote: Activity,
  audit: ScrollText,
  announcements: Megaphone,
  store: Database,
  settings: Settings,
}

export function AppSidebar() {
  const { collapsible, variant } = useLayout()
  const { t } = useT()
  const role = useSession((s) => s.login?.session.user.role)
  const groups = navFor(role).map((g) => ({
    title: t(g.key),
    items: g.items.map((i) => ({
      title: t(i.key),
      url: i.url,
      icon: NAV_ICONS[i.icon],
    })),
  }))
  return (
    <Sidebar collapsible={collapsible} variant={variant}>
      <SidebarHeader>
        <SidebarMenu>
          <SidebarMenuItem>
            <SidebarMenuButton size='lg' asChild>
              <Link to='/'>
                <Logo className='size-8' />
                <div className='grid flex-1 text-start text-sm leading-tight'>
                  <span className='truncate font-semibold'>
                    {t('app.name')}
                  </span>
                  <span className='truncate text-xs text-muted-foreground'>
                    {role ? t(`role.${role}`) : ''}
                  </span>
                </div>
              </Link>
            </SidebarMenuButton>
          </SidebarMenuItem>
        </SidebarMenu>
      </SidebarHeader>
      <SidebarContent>
        {groups.map((props) => (
          <NavGroup key={props.title} {...props} />
        ))}
      </SidebarContent>
      <SidebarFooter>
        <NavUser />
      </SidebarFooter>
      <SidebarRail />
    </Sidebar>
  )
}
