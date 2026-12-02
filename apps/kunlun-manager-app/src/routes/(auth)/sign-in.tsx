import { z } from 'zod'
import { createFileRoute, redirect } from '@tanstack/react-router'
import { useSession } from '@/stores/session'
import { SignIn } from '@/features/auth/sign-in'

const searchSchema = z.object({
  redirect: z.string().optional(),
})

export const Route = createFileRoute('/(auth)/sign-in')({
  validateSearch: searchSchema,
  beforeLoad: () => {
    if (useSession.getState().login) throw redirect({ to: '/' })
  },
  component: SignIn,
})
