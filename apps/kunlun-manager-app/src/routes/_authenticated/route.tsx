import { createFileRoute, redirect } from '@tanstack/react-router'
import { useSession } from '@/stores/session'
import { canOpen } from '@/lib/nav'
import { AuthenticatedLayout } from '@/components/layout/authenticated-layout'

/**
 * Every page behind it needs a session; a user whose password was set by an administrator
 * changes it first, and pages of another role lead to the "not allowed" page.
 */
export const Route = createFileRoute('/_authenticated')({
  beforeLoad: ({ location }) => {
    const login = useSession.getState().login
    if (!login) {
      throw redirect({ to: '/sign-in', search: { redirect: location.href } })
    }
    if (login.session.user.must_change_password) {
      throw redirect({ to: '/change-password' })
    }
    if (!canOpen(location.pathname, login.session.user.role)) {
      throw redirect({ to: '/403' })
    }
  },
  component: AuthenticatedLayout,
})
