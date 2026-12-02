import { useNavigate, useRouter } from '@tanstack/react-router'
import { useT } from '@/i18n/provider'
import type { MessageKey } from '@/i18n/translate'
import { Button } from '@/components/ui/button'

function ErrorPage({
  code,
  title,
  desc,
}: {
  code: string
  title: MessageKey
  desc: MessageKey
}) {
  const navigate = useNavigate()
  const { history } = useRouter()
  const { t } = useT()
  return (
    <div className='h-svh'>
      <div className='m-auto flex h-full w-full flex-col items-center justify-center gap-2'>
        <h1 className='text-[7rem] leading-tight font-bold'>{code}</h1>
        <span className='font-medium'>{t(title)}</span>
        <p className='text-center text-muted-foreground'>{t(desc)}</p>
        <div className='mt-6 flex gap-4'>
          <Button variant='outline' onClick={() => history.go(-1)}>
            {t('errors.goBack')}
          </Button>
          <Button onClick={() => void navigate({ to: '/' })}>
            {t('errors.home')}
          </Button>
        </div>
      </div>
    </div>
  )
}

export function NotFoundError() {
  return (
    <ErrorPage
      code='404'
      title='errors.notFoundTitle'
      desc='errors.notFoundDesc'
    />
  )
}

export function ForbiddenError() {
  return (
    <ErrorPage
      code='403'
      title='errors.forbiddenTitle'
      desc='errors.forbiddenDesc'
    />
  )
}

export function GeneralError() {
  return (
    <ErrorPage
      code='500'
      title='errors.generalTitle'
      desc='errors.generalDesc'
    />
  )
}

export function MaintenanceError() {
  return (
    <ErrorPage
      code='503'
      title='errors.maintenanceTitle'
      desc='errors.maintenanceDesc'
    />
  )
}

export function UnauthorisedError() {
  return (
    <ErrorPage
      code='401'
      title='errors.unauthorizedTitle'
      desc='errors.unauthorizedDesc'
    />
  )
}
