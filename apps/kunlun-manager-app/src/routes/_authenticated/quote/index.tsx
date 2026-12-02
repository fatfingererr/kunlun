import { createFileRoute } from '@tanstack/react-router'
import { QuoteSubscriptions } from '@/features/quote'

export const Route = createFileRoute('/_authenticated/quote/')({
  component: QuoteSubscriptions,
})
