import { createFileRoute } from '@tanstack/react-router'
import { Pnl } from '@/features/pnl'

export const Route = createFileRoute('/_authenticated/pnl/')({
  component: Pnl,
})
