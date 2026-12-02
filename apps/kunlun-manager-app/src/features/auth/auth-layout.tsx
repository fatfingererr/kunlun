import { useState } from 'react'
import { Logo } from '@/assets/logo'
import { useT } from '@/i18n/provider'
import { AboutDialog, DisclaimerNote } from '@/components/about-dialog'
import { LanguageSwitch } from '@/components/language-switch'
import { ThemeSwitch } from '@/components/theme-switch'

type AuthLayoutProps = {
  children: React.ReactNode
}

export function AuthLayout({ children }: AuthLayoutProps) {
  const { t } = useT()
  const [aboutOpen, setAboutOpen] = useState(false)
  return (
    <div className='relative container grid h-svh max-w-none items-center justify-center'>
      <div className='absolute end-4 top-4 flex gap-1'>
        <LanguageSwitch />
        <ThemeSwitch />
      </div>
      <div className='mx-auto flex w-full flex-col justify-center space-y-2 py-8 sm:w-[440px] sm:p-8'>
        <div className='mb-4 flex items-center justify-center gap-2'>
          <Logo className='size-8' />
          <div>
            <h1 className='text-xl font-medium'>{t('app.name')}</h1>
            <p className='text-xs text-muted-foreground'>{t('app.tagline')}</p>
          </div>
        </div>
        {children}
        <DisclaimerNote onOpen={() => setAboutOpen(true)} />
      </div>
      <AboutDialog open={aboutOpen} onOpenChange={setAboutOpen} />
    </div>
  )
}
