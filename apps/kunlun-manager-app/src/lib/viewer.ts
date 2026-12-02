/**
 * Who the window serves, and how that shapes the views.
 *
 * Pages are built from shared blocks and pick their composition from the viewer instead of
 * testing the role themselves:
 *
 * | Viewer | Sees |
 * |---|---|
 * | admin | every fund, the system cards (store, publication, pending requests, trading calendar), fund lists and pickers |
 * | manager of several funds | its funds, with fund lists and pickers limited to them |
 * | manager of one fund (`soleFund`) | views focused on that fund: no fund list, no fund picker |
 *
 * kunlun-system enforces every permission itself; the viewer only decides what a view shows.
 */
import type { Role } from './types'

export type Viewer = {
  role: Role | null
  isAdmin: boolean
  isManager: boolean
  /** Funds assigned to a manager (an admin sees every fund and has none listed here). */
  funds: string[]
  /** The only fund of a manager with exactly one fund. */
  soleFund: string | null
}

/** The viewer of a signed-in user (`null` before sign-in). */
export function viewerOf(
  user: { role: Role; funds: string[] } | null | undefined
): Viewer {
  if (!user) {
    return {
      role: null,
      isAdmin: false,
      isManager: false,
      funds: [],
      soleFund: null,
    }
  }
  const isAdmin = user.role === 'admin'
  return {
    role: user.role,
    isAdmin,
    isManager: user.role === 'manager',
    funds: user.funds,
    soleFund: !isAdmin && user.funds.length === 1 ? user.funds[0] : null,
  }
}
