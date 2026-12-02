import { Outlet } from '@tanstack/react-router'
import { Database, Palette, PlugZap, ScrollText, UserCog } from 'lucide-react'
import { useT } from '@/i18n/provider'
import { useSession } from '@/stores/session'
import { Separator } from '@/components/ui/separator'
import { AnnouncementBanner } from '@/components/announcement-banner'
import { LanguageSwitch } from '@/components/language-switch'
import { Header } from '@/components/layout/header'
import { Main } from '@/components/layout/main'
import { PendingButton } from '@/components/pending-panel'
import { Search } from '@/components/search'
import { StoreBanner } from '@/components/store-banner'
import { ThemeSwitch } from '@/components/theme-switch'
import { SidebarNav } from './components/sidebar-nav'

export function Settings() {
  const { t } = useT()
  const isAdmin = useSession((s) => s.login?.session.user.role === 'admin')
  const items = [
    { title: t('nav.profile'), href: '/settings', icon: <UserCog size={18} /> },
    {
      title: t('nav.appearance'),
      href: '/settings/appearance',
      icon: <Palette size={18} />,
    },
    {
      title: t('nav.connection'),
      href: '/settings/connection',
      icon: <PlugZap size={18} />,
    },
    {
      title: t('nav.logs'),
      href: '/settings/logs',
      icon: <ScrollText size={18} />,
    },
    ...(isAdmin
      ? [
          {
            title: t('nav.store'),
            href: '/settings/store',
            icon: <Database size={18} />,
          },
        ]
      : []),
  ]

  return (
    <>
      <Header fixed>
        <Search className='me-auto' />
        <PendingButton />
        <LanguageSwitch />
        <ThemeSwitch />
      </Header>
      <Main fixed>
        <StoreBanner />
        <AnnouncementBanner />
        <div className='space-y-0.5'>
          <h1 className='text-2xl font-bold tracking-tight md:text-3xl'>
            {t('settings.title')}
          </h1>
          <p className='text-muted-foreground'>{t('settings.desc')}</p>
        </div>
        <Separator className='my-4 lg:my-6' />
        <div className='flex flex-1 flex-col space-y-2 overflow-hidden md:space-y-2 lg:flex-row lg:space-y-0 lg:space-x-12'>
          <aside className='top-0 lg:sticky lg:w-1/5'>
            <SidebarNav items={items} />
          </aside>
          <div className='flex w-full overflow-y-hidden p-1'>
            <Outlet />
          </div>
        </div>
      </Main>
    </>
  )
}
