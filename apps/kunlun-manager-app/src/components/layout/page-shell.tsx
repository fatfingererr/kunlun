import { AnnouncementBanner } from '@/components/announcement-banner'
import { LanguageSwitch } from '@/components/language-switch'
import { PendingButton } from '@/components/pending-panel'
import { Search } from '@/components/search'
import { StoreBanner } from '@/components/store-banner'
import { ThemeSwitch } from '@/components/theme-switch'
import { Header } from './header'
import { Main } from './main'

/**
 * The frame of every signed-in page: the header (page search, pending requests, language,
 * theme), the connection and store warnings, the system announcements in force, the page title
 * and its actions.
 */
export function PageShell({
  title,
  desc,
  actions,
  fixed,
  children,
}: {
  title: React.ReactNode
  desc?: React.ReactNode
  actions?: React.ReactNode
  fixed?: boolean
  children: React.ReactNode
}) {
  return (
    <>
      <Header fixed>
        <Search className='me-auto' />
        <PendingButton />
        <LanguageSwitch />
        <ThemeSwitch />
      </Header>
      <Main fixed={fixed}>
        <StoreBanner />
        <AnnouncementBanner />
        <div className='mb-4 flex flex-wrap items-end justify-between gap-3'>
          <div className='min-w-0'>
            <h2 className='text-2xl font-bold tracking-tight'>{title}</h2>
            {desc ? <p className='text-muted-foreground'>{desc}</p> : null}
          </div>
          {actions ? (
            <div className='flex flex-wrap gap-2'>{actions}</div>
          ) : null}
        </div>
        {children}
      </Main>
    </>
  )
}
