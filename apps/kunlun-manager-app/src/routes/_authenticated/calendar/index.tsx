import { createFileRoute } from '@tanstack/react-router'
import { TradingCalendar } from '@/features/calendar'

export const Route = createFileRoute('/_authenticated/calendar/')({
  component: TradingCalendar,
})
