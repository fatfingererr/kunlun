/**
 * Intraday PnL curve of a fund, sampled on this computer.
 *
 * kunlun-position answers the current figures only. The dashboard keeps one point per answer
 * (`as_of_us`, `day_net`) for every market and currency of the fund, in local storage, so the
 * curve covers the time the window was open. Each series belongs to one trading day of its
 * market: a row of a newer trading day starts the series again. Points are kept in time order,
 * one per answer time, at most {@link MAX_POINTS} per series.
 */
import type { PnlRow } from './types'

/** One sample: unix milliseconds and the day net PnL in currency units. */
export type SeriesPoint = { t: number; v: number }

/** The points of one market and currency on one trading day. */
export type Series = { day: number; points: SeriesPoint[] }

/** Series by `market:ccy`. */
export type FundSeries = Record<string, Series>

/** Upper bound of points per series (16 hours of 30-second samples). */
export const MAX_POINTS = 2000

const STORAGE_PREFIX = 'kunlun.manager.pnlseries:'

/** The series key of a market and currency. */
export function seriesKey(market: string, ccy: string): string {
  return `${market}:${ccy}`
}

/**
 * The storage key of the series of a fund (its code) or of an account (its full account) for one
 * session (`queueKey` = `<addr>|<username>`).
 */
export function storageKey(queueKey: string, node: string): string {
  return `${STORAGE_PREFIX}${queueKey}|${node}`
}

/**
 * Adds the rows of one answer taken at `asOfUs`: one point per row with a trading day and a
 * numeric `day_net`. Answers not newer than the last point of a series change nothing.
 */
export function addSample(
  prev: FundSeries,
  rows: PnlRow[],
  asOfUs: number
): FundSeries {
  const t = Math.floor(asOfUs / 1000)
  const next: FundSeries = { ...prev }
  for (const r of rows) {
    const day = r.trading_day
    const v = Number(r.day_net)
    if (!day || !Number.isFinite(v)) continue
    const key = seriesKey(r.market, r.ccy)
    const cur = next[key]
    if (!cur || day > cur.day) {
      next[key] = { day, points: [{ t, v }] }
      continue
    }
    if (day < cur.day) continue
    const last = cur.points[cur.points.length - 1]
    if (last && t <= last.t) continue
    const points = [...cur.points, { t, v }]
    next[key] = {
      day,
      points:
        points.length > MAX_POINTS
          ? points.slice(points.length - MAX_POINTS)
          : points,
    }
  }
  return next
}

/** Reads stored series; anything unreadable counts as no series. */
export function parseSeries(text: string | null): FundSeries {
  if (!text) return {}
  try {
    const raw: unknown = JSON.parse(text)
    if (!raw || typeof raw !== 'object') return {}
    const out: FundSeries = {}
    for (const [key, s] of Object.entries(raw as Record<string, unknown>)) {
      if (!s || typeof s !== 'object') continue
      const { day, points } = s as { day?: unknown; points?: unknown }
      if (typeof day !== 'number' || !Array.isArray(points)) continue
      const valid = points.filter(
        (p): p is SeriesPoint =>
          !!p &&
          typeof (p as SeriesPoint).t === 'number' &&
          typeof (p as SeriesPoint).v === 'number'
      )
      out[key] = { day, points: valid.slice(-MAX_POINTS) }
    }
    return out
  } catch {
    return {}
  }
}

/** Loads a fund's series from local storage. */
export function loadSeries(key: string): FundSeries {
  try {
    return parseSeries(localStorage.getItem(key))
  } catch {
    return {}
  }
}

/** Saves a fund's series to local storage; a full or missing storage keeps them in memory only. */
export function saveSeries(key: string, series: FundSeries): void {
  try {
    localStorage.setItem(key, JSON.stringify(series))
  } catch {
    // The curve then covers this run only.
  }
}
