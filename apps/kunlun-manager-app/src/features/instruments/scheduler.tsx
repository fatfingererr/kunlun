import { useInstrumentSchedule } from '@/hooks/use-instruments'

/**
 * Keeps the instrument master current while signed in (`useInstrumentSchedule`). It renders
 * nothing and lives on its own, so its clock re-renders only itself.
 */
export function InstrumentScheduler() {
  useInstrumentSchedule()
  return null
}
