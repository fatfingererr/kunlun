import { createFileRoute } from '@tanstack/react-router'
import { SettingsLogs } from '@/features/settings/pages'

export const Route = createFileRoute('/_authenticated/settings/logs')({
  component: SettingsLogs,
})
