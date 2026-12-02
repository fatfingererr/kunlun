import { createFileRoute, redirect } from '@tanstack/react-router'
import { useSession } from '@/stores/session'
import { ChangePassword } from '@/features/auth/change-password'

export const Route = createFileRoute('/(auth)/change-password')({
  beforeLoad: () => {
    if (!useSession.getState().login) throw redirect({ to: '/sign-in' })
  },
  component: ChangePassword,
})
