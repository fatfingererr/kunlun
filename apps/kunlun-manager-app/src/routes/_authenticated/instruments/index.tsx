import { createFileRoute } from '@tanstack/react-router'
import { InstrumentMaster } from '@/features/instruments'

export const Route = createFileRoute('/_authenticated/instruments/')({
  component: InstrumentMaster,
})
