/**
 * Window preferences (theme, font, sidebar, the PnL boards' market tab and trend range, the fund
 * a manager of several funds looked at last) in local storage. The WebView's origin keeps local
 * storage across runs; nothing here is sent anywhere.
 */
const PREFIX = 'kunlun.manager.pref.'

/** The market tab of the PnL boards (the dashboard's, the account PnL page's). */
export const DASHBOARD_MARKET_PREF = 'dashboard.market'

/** The range of the PnL boards' daily trend. */
export const DASHBOARD_RANGE_PREF = 'dashboard.trendRange'

/**
 * The fund a manager of several funds looked at last on the dashboard, per login
 * (`queue_key` = `<addr>|<username>`).
 */
export function dashboardFundPref(queueKey: string): string {
  return `dashboard.fund.${queueKey}`
}

export function getPref(name: string): string | undefined {
  try {
    return localStorage.getItem(PREFIX + name) ?? undefined
  } catch {
    return undefined
  }
}

export function setPref(name: string, value: string): void {
  try {
    localStorage.setItem(PREFIX + name, value)
  } catch {
    // A window without storage keeps the choice for this run only.
  }
}

export function removePref(name: string): void {
  try {
    localStorage.removeItem(PREFIX + name)
  } catch {
    // Nothing kept, nothing to remove.
  }
}
