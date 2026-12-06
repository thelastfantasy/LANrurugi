/**
 * Shared relative-time formatting: "just now" / "5 minutes ago" for a recent instant, the short
 * absolute stamp once it is a week old, and the exact instant a `title` shows on hover. Pure —
 * takes the clock (`now`) instead of reading it, so every caller and every test agrees.
 */
import type { TFunction } from "i18next"

import { formatDateTime } from "@/lib/dateFormat"

const SECOND = 1000
const MINUTE = 60 * SECOND
const HOUR = 60 * MINUTE
const DAY = 24 * HOUR
const WEEK = 7 * DAY

/** Once it is a week old (or in the future): the app's standard date and time, without seconds. */
function shortAbsolute(date: Date): string {
  return formatDateTime(date, { seconds: false })
}

/** The full stamp an element carries in its `title`, so a relative label stays checkable. `locale`
 *  is unused: dates follow the interface language (`@/lib/dateFormat`). */
export function absoluteTimestamp(iso: string, _locale?: string): string {
  return formatDateTime(iso) || iso
}

/**
 * "just now" / "5 minutes ago" for a recent instant, and the short absolute stamp once it is a week
 * old. `now` is injectable so the buckets stay testable without waiting.
 */
export function formatRelativeTime(
  iso: string,
  t: TFunction,
  _locale: string,
  now: Date = new Date(),
): string {
  const date = new Date(iso)
  // An unparseable stamp is shown as it arrived rather than as "invalid date".
  if (Number.isNaN(date.getTime())) return iso

  const elapsed = now.getTime() - date.getTime()
  // Future instants (clock skew, a timestamp used for "next run") read better as an absolute time.
  if (elapsed < 0) return shortAbsolute(date)

  if (elapsed < MINUTE) return t("time.justNow")
  if (elapsed < HOUR) {
    const minutes = Math.floor(elapsed / MINUTE)
    return t("time.minutesAgo", { count: minutes, n: minutes })
  }
  if (elapsed < DAY) {
    const hours = Math.floor(elapsed / HOUR)
    return t("time.hoursAgo", { count: hours, n: hours })
  }
  if (elapsed < WEEK) {
    const days = Math.floor(elapsed / DAY)
    return t("time.daysAgo", { count: days, n: days })
  }
  return shortAbsolute(date)
}
