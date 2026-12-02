import { describe, expect, it } from 'vitest'
import { viewerOf } from './viewer'

describe('viewer', () => {
  it('has no role before sign-in', () => {
    expect(viewerOf(null)).toMatchObject({
      role: null,
      isAdmin: false,
      isManager: false,
      soleFund: null,
    })
  })

  it('never gives an admin a sole fund', () => {
    expect(viewerOf({ role: 'admin', funds: ['A001'] })).toMatchObject({
      isAdmin: true,
      soleFund: null,
    })
  })

  it('focuses a manager of one fund on it', () => {
    expect(viewerOf({ role: 'manager', funds: ['A001'] })).toMatchObject({
      isManager: true,
      funds: ['A001'],
      soleFund: 'A001',
    })
  })

  it('keeps fund lists for a manager of several funds or none', () => {
    expect(
      viewerOf({ role: 'manager', funds: ['A001', 'B001'] }).soleFund
    ).toBeNull()
    expect(viewerOf({ role: 'manager', funds: [] }).soleFund).toBeNull()
  })
})
