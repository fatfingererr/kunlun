import { describe, expect, it } from 'vitest'
import { NAV, canOpen, navFor } from './nav'

const urls = (role: Parameters<typeof navFor>[0]) =>
  navFor(role).flatMap((g) => g.items.map((i) => i.url))

describe('role-based navigation', () => {
  it('shows every page to an admin', () => {
    expect(urls('admin')).toEqual(NAV.flatMap((g) => g.items.map((i) => i.url)))
    expect(urls('admin')).toContain('/managers')
    expect(urls('admin')).toContain('/settings/store')
    expect(urls('admin')).toContain('/quote')
  })

  it('hides the fund list, user administration, the quote subscriptions and the store status from a manager', () => {
    const m = urls('manager')
    expect(m).not.toContain('/funds')
    expect(m).not.toContain('/managers')
    expect(m).not.toContain('/quote')
    expect(m).not.toContain('/settings/store')
    for (const u of [
      '/',
      '/accounts',
      '/tasks',
      '/bank',
      '/transfers',
      '/risk',
      '/ledger',
      '/pnl',
      '/publish',
      '/calendar',
      '/instruments',
      '/audit',
      '/announcements',
      '/settings',
    ]) {
      expect(m).toContain(u)
    }
    expect(navFor('manager').every((g) => g.items.length > 0)).toBe(true)
  })

  it('lists the trading calendar in the system group after the publication', () => {
    for (const role of ['admin', 'manager'] as const) {
      const system = navFor(role).find((g) => g.key === 'nav.system')
      const urls = system?.items.map((i) => i.url) ?? []
      expect(urls.indexOf('/calendar'), role).toBe(urls.indexOf('/publish') + 1)
    }
    expect(canOpen('/calendar', 'manager')).toBe(true)
    expect(canOpen('/calendar', 'admin')).toBe(true)
  })

  it('lists the instrument master in the system group after the trading calendar', () => {
    for (const role of ['admin', 'manager'] as const) {
      const system = navFor(role).find((g) => g.key === 'nav.system')
      const urls = system?.items.map((i) => i.url) ?? []
      expect(urls.indexOf('/instruments'), role).toBe(
        urls.indexOf('/calendar') + 1
      )
      expect(system?.items.find((i) => i.url === '/instruments')?.icon).toBe(
        'instruments'
      )
    }
    expect(canOpen('/instruments', 'manager')).toBe(true)
    expect(canOpen('/instruments', 'admin')).toBe(true)
    expect(canOpen('/instruments', null)).toBe(false)
  })

  it('lists the quote subscriptions in the system group after the instrument master, for admins only', () => {
    const system = navFor('admin').find((g) => g.key === 'nav.system')
    const urls = system?.items.map((i) => i.url) ?? []
    expect(urls.indexOf('/quote')).toBe(urls.indexOf('/instruments') + 1)
    const item = system?.items.find((i) => i.url === '/quote')
    expect(item?.key).toBe('nav.quote')
    expect(item?.icon).toBe('quote')
    expect(item?.roles).toEqual(['admin'])
    const managerSystem = navFor('manager').find((g) => g.key === 'nav.system')
    expect(managerSystem?.items.map((i) => i.url)).not.toContain('/quote')
    expect(canOpen('/quote', 'admin')).toBe(true)
    expect(canOpen('/quote', 'manager')).toBe(false)
    expect(canOpen('/quote/', 'manager')).toBe(false)
    expect(canOpen('/quote', null)).toBe(false)
    expect(canOpen('/quotes', 'manager')).toBe(true)
  })

  it('lists the system announcements in the system group after the audit, for every role', () => {
    for (const role of ['admin', 'manager'] as const) {
      const system = navFor(role).find((g) => g.key === 'nav.system')
      const urls = system?.items.map((i) => i.url) ?? []
      expect(urls.indexOf('/announcements'), role).toBe(
        urls.indexOf('/audit') + 1
      )
      const item = system?.items.find((i) => i.url === '/announcements')
      expect(item?.key).toBe('nav.announcements')
      expect(item?.icon).toBe('announcements')
      expect(item?.roles).toBeUndefined()
      expect(canOpen('/announcements', role)).toBe(true)
    }
    expect(canOpen('/announcements', null)).toBe(false)
  })

  it('lists risk control in the money group after the transfers', () => {
    for (const role of ['admin', 'manager'] as const) {
      const money = navFor(role).find((g) => g.key === 'nav.money')
      const urls = money?.items.map((i) => i.url) ?? []
      expect(urls.indexOf('/risk'), role).toBe(urls.indexOf('/transfers') + 1)
    }
    expect(canOpen('/risk', 'manager')).toBe(true)
    expect(canOpen('/risk/B0010000001', 'manager')).toBe(true)
  })

  it('lists tasks in the general group after the accounts', () => {
    for (const role of ['admin', 'manager'] as const) {
      const general = navFor(role).find((g) => g.key === 'nav.general')
      const urls = general?.items.map((i) => i.url) ?? []
      expect(urls.indexOf('/tasks'), role).toBe(urls.indexOf('/accounts') + 1)
      const money = navFor(role).find((g) => g.key === 'nav.money')
      expect(money?.items.map((i) => i.url)).not.toContain('/tasks')
    }
    expect(canOpen('/tasks', 'manager')).toBe(true)
    expect(canOpen('/tasks/12', 'manager')).toBe(true)
  })

  it('shows nothing without a session', () => {
    expect(navFor(null)).toEqual([])
    expect(canOpen('/', null)).toBe(false)
  })

  it('guards the restricted paths', () => {
    expect(canOpen('/managers', 'manager')).toBe(false)
    expect(canOpen('/settings/store', 'manager')).toBe(false)
    expect(canOpen('/settings/storefront', 'manager')).toBe(true)
    expect(canOpen('/settings', 'manager')).toBe(true)
    expect(canOpen('/funds', 'manager')).toBe(false)
    expect(canOpen('/funds/B001', 'manager')).toBe(false)
    expect(canOpen('/fundsx', 'manager')).toBe(true)
    expect(canOpen('/funds/B001', 'admin')).toBe(true)
    expect(canOpen('/managers', 'admin')).toBe(true)
  })
})
