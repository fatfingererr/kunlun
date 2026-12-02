import type { TransferView } from '@/lib/types'

/** The account a transfer is about (`A:<account>` on either side), if any. */
export function accountOf(v: TransferView): string {
  const h = [v.txn.to_holder, v.txn.from_holder].find((x) => x.startsWith('A:'))
  return h ? h.slice(2) : ''
}
