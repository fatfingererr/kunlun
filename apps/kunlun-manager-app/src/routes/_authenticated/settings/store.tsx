import { createFileRoute } from '@tanstack/react-router'
import { StoreStatus } from '@/features/settings/store-status'

export const Route = createFileRoute('/_authenticated/settings/store')({
  component: StoreStatus,
})
