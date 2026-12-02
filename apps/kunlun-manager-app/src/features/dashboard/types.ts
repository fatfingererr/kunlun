import type { AppError, PnlAnswer } from '@/lib/types'

/** The dashboard's fund PnL query, shared by its PnL blocks. */
export type PnlQuery = {
  data?: PnlAnswer
  isLoading: boolean
  error: AppError | null
}
