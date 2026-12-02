/**
 * The window's navigation and which role sees which page.
 *
 * kunlun-system enforces every permission itself (E2300 otherwise); the navigation only hides
 * pages a role does not use: the fund list, user administration, the quote subscriptions and the
 * store status are for admins, everything else is for admins and managers (a manager sees only
 * the funds assigned to it, inside the other pages). The system announcements page is the same
 * for every role.
 */
import type { MessageKey } from '@/i18n/translate'
import type { Role } from './types'

export type NavIcon =
  | 'dashboard'
  | 'funds'
  | 'managers'
  | 'accounts'
  | 'tasks'
  | 'bank'
  | 'transfers'
  | 'risk'
  | 'ledger'
  | 'pnl'
  | 'publish'
  | 'calendar'
  | 'instruments'
  | 'quote'
  | 'audit'
  | 'announcements'
  | 'store'
  | 'settings'

export type NavItemDef = {
  key: MessageKey
  url: string
  icon: NavIcon
  /** Roles that see the item; absent means every role. */
  roles?: Role[]
}

export type NavGroupDef = {
  key: MessageKey
  items: NavItemDef[]
}

export const NAV: NavGroupDef[] = [
  {
    key: 'nav.general',
    items: [
      { key: 'nav.dashboard', url: '/', icon: 'dashboard' },
      { key: 'nav.funds', url: '/funds', icon: 'funds', roles: ['admin'] },
      {
        key: 'nav.managers',
        url: '/managers',
        icon: 'managers',
        roles: ['admin'],
      },
      { key: 'nav.accounts', url: '/accounts', icon: 'accounts' },
      { key: 'nav.tasks', url: '/tasks', icon: 'tasks' },
    ],
  },
  {
    key: 'nav.money',
    items: [
      { key: 'nav.bank', url: '/bank', icon: 'bank' },
      { key: 'nav.transfers', url: '/transfers', icon: 'transfers' },
      { key: 'nav.risk', url: '/risk', icon: 'risk' },
      { key: 'nav.ledger', url: '/ledger', icon: 'ledger' },
      { key: 'nav.pnl', url: '/pnl', icon: 'pnl' },
    ],
  },
  {
    key: 'nav.system',
    items: [
      { key: 'nav.publish', url: '/publish', icon: 'publish' },
      { key: 'nav.calendar', url: '/calendar', icon: 'calendar' },
      { key: 'nav.instruments', url: '/instruments', icon: 'instruments' },
      { key: 'nav.quote', url: '/quote', icon: 'quote', roles: ['admin'] },
      { key: 'nav.audit', url: '/audit', icon: 'audit' },
      {
        key: 'nav.announcements',
        url: '/announcements',
        icon: 'announcements',
      },
      {
        key: 'nav.store',
        url: '/settings/store',
        icon: 'store',
        roles: ['admin'],
      },
      { key: 'nav.settings', url: '/settings', icon: 'settings' },
    ],
  },
]

/** Pages only some roles may open, by path prefix. */
const RESTRICTED: { prefix: string; roles: Role[] }[] = [
  { prefix: '/funds', roles: ['admin'] },
  { prefix: '/managers', roles: ['admin'] },
  { prefix: '/quote', roles: ['admin'] },
  { prefix: '/settings/store', roles: ['admin'] },
]

/** The navigation a role sees: items of other roles removed, empty groups dropped. */
export function navFor(role: Role | null | undefined): NavGroupDef[] {
  if (!role) return []
  return NAV.map((g) => ({
    ...g,
    items: g.items.filter((i) => !i.roles || i.roles.includes(role)),
  })).filter((g) => g.items.length > 0)
}

/** Whether a role may open a path. */
export function canOpen(path: string, role: Role | null | undefined): boolean {
  if (!role) return false
  const rule = RESTRICTED.find(
    (r) => path === r.prefix || path.startsWith(r.prefix + '/')
  )
  return !rule || rule.roles.includes(role)
}
