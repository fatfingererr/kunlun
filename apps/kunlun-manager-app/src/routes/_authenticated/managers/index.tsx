import { createFileRoute } from '@tanstack/react-router'
import { Managers } from '@/features/managers'

export const Route = createFileRoute('/_authenticated/managers/')({
  component: Managers,
})
