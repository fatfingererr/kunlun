import { createFileRoute } from '@tanstack/react-router'
import { Funds } from '@/features/funds'

export const Route = createFileRoute('/_authenticated/funds/')({
  component: Funds,
})
