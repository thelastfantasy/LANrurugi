/**
 * The one way the app shows a date: the interface language's own zero-padded format (dayjs's
 * localized `L` / `LTS` / `LT`, e.g. `2026/12/06 23:30:00` in Chinese and Japanese,
 * `12/06/2026 11:30:00 PM` in English) in the timezone set in Settings — the browser's own until
 * Settings has loaded, for a guest, or when it names a zone the browser refuses.
 */
import dayjs from "dayjs"
import localizedFormat from "dayjs/plugin/localizedFormat"
import timezone from "dayjs/plugin/timezone"
import utc from "dayjs/plugin/utc"
// The i18next singleton itself, not `@/i18n`: that module loads this one's locales.
import i18n from "i18next"

dayjs.extend(utc)
dayjs.extend(timezone)
dayjs.extend(localizedFormat)

/** The app's language codes to dayjs's, each its own chunk fetched with that language's
 *  translations (`@/i18n`'s backend): a Chinese reader downloads Chinese only. English is built
 *  into dayjs; `as` (Assamese) has no dayjs locale and reads as English. */
const DAYJS_LOCALES: Record<string, { name: string; load: () => Promise<unknown> }> = {
  zh: { name: "zh-cn", load: () => import("dayjs/locale/zh-cn") },
  zh_Hant: { name: "zh-tw", load: () => import("dayjs/locale/zh-tw") },
  ja: { name: "ja", load: () => import("dayjs/locale/ja") },
  ko: { name: "ko", load: () => import("dayjs/locale/ko") },
  de: { name: "de", load: () => import("dayjs/locale/de") },
  es: { name: "es", load: () => import("dayjs/locale/es") },
  fr: { name: "fr", load: () => import("dayjs/locale/fr") },
  id: { name: "id", load: () => import("dayjs/locale/id") },
  it: { name: "it", load: () => import("dayjs/locale/it") },
  nb_NO: { name: "nb", load: () => import("dayjs/locale/nb") },
  pt: { name: "pt", load: () => import("dayjs/locale/pt") },
  vi: { name: "vi", load: () => import("dayjs/locale/vi") },
}

const loadedLocales = new Set<string>()

/** Fetches `language`'s date formats (once). Resolves even if the fetch fails: dates then read in
 *  English rather than the interface waiting on them. */
export function loadDateLocale(language: string): Promise<void> {
  const entry = DAYJS_LOCALES[language]
  if (!entry || loadedLocales.has(entry.name)) return Promise.resolve()
  return entry.load().then(
    () => void loadedLocales.add(entry.name),
    () => undefined,
  )
}

function currentLocale(): string {
  const entry = DAYJS_LOCALES[i18n.language]
  return entry && loadedLocales.has(entry.name) ? entry.name : "en"
}

let displayTimeZone: string | undefined

/** A time zone's name in the interface language at `at` (`日本标准时间`, `Japan Standard Time`), so a
 *  summer-time zone names the season it is in. The IANA id when the browser cannot name it. */
export function formatTimeZoneName(zone: string, at: Instant): string {
  try {
    const parts = new Intl.DateTimeFormat(currentLocale(), { timeZone: zone, timeZoneName: "long" }).formatToParts(
      dayjs(at).toDate(),
    )
    return parts.find((p) => p.type === "timeZoneName")?.value ?? zone
  } catch {
    return zone
  }
}

/** `text` in parentheses as the interface language writes them: full-width for Chinese and Japanese. */
export function parenthesized(text: string): string {
  return /^(zh|ja)/.test(i18n.language) ? `（${text}）` : ` (${text})`
}

/** Called once Settings is known; every later format uses that zone. */
export function setDisplayTimeZone(zone: string | null | undefined): void {
  displayTimeZone = zone || undefined
}

export function getDisplayTimeZone(): string | undefined {
  return displayTimeZone
}

/** A `Date`, epoch milliseconds, or an ISO string. */
export type Instant = Date | number | string

/** Epoch seconds, as most of the API sends them, to the milliseconds `Instant` takes. */
export function fromSeconds(seconds: number): number {
  return seconds * 1000
}

export interface FormatOptions {
  /** Defaults to the Settings zone. */
  timeZone?: string
  /** Defaults to `true`. */
  seconds?: boolean
}

function zoned(value: Instant, zone: string | undefined): dayjs.Dayjs | null {
  const base = dayjs(value)
  if (!base.isValid()) return null
  const locale = currentLocale()
  if (zone) {
    try {
      return base.tz(zone).locale(locale)
    } catch {
      // A zone name the browser does not know: its own zone still gives the right instant.
    }
  }
  return base.locale(locale)
}

/** Date and time, e.g. `2026/12/06 23:30:00`. Empty for an unreadable value. */
export function formatDateTime(value: Instant, { timeZone = displayTimeZone, seconds = true }: FormatOptions = {}): string {
  return zoned(value, timeZone)?.format(seconds ? "L LTS" : "L LT") ?? ""
}

/** Date, short weekday and time, e.g. `2026/12/07 周一 03:00` — for a list of upcoming runs. */
export function formatDateTimeWithWeekday(
  value: Instant,
  { timeZone = displayTimeZone, seconds = true }: FormatOptions = {},
): string {
  return zoned(value, timeZone)?.format(seconds ? "L ddd LTS" : "L ddd LT") ?? ""
}

/** The date alone, e.g. `2026/12/06`. */
/** The weekday alone, in a dayjs format (`ddd` short, `dddd` long), in the Settings zone. */
export function formatWeekday(
  value: Instant,
  format: "ddd" | "dddd",
  { timeZone = displayTimeZone }: Pick<FormatOptions, "timeZone"> = {},
): string {
  return zoned(value, timeZone)?.format(format) ?? ""
}

export function formatDate(value: Instant, { timeZone = displayTimeZone }: Pick<FormatOptions, "timeZone"> = {}): string {
  return zoned(value, timeZone)?.format("L") ?? ""
}

/** The time alone, e.g. `23:30:00`. */
export function formatTime(value: Instant, { timeZone = displayTimeZone, seconds = true }: FormatOptions = {}): string {
  return zoned(value, timeZone)?.format(seconds ? "LTS" : "LT") ?? ""
}

/** Whether `value` falls on today, both read in the display zone. */
export function isToday(value: Instant): boolean {
  const day = zoned(value, displayTimeZone)
  const today = zoned(Date.now(), displayTimeZone)
  return day !== null && today !== null && day.format("YYYY-MM-DD") === today.format("YYYY-MM-DD")
}
