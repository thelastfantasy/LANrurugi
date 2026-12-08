import { formatDate, formatDateTime, formatTimeZoneName, fromSeconds, parenthesized } from "@/lib/dateFormat"

import { expandNamespace } from "./namespaceAliases"

export type TagsByNamespace = Record<string, string[]>

/** Bucket key for bare tags — distinct from a real `"other"` namespace to avoid collision. */
export const BARE_TAG_NAMESPACE = " bare"

export function splitTagsByNamespace(tags: string | null | undefined): TagsByNamespace {
  const byNamespace: TagsByNamespace = {}
  if (tags === null || tags === undefined || tags === "") return byNamespace
  for (const tag of tags.split(/,\s?/)) {
    const match = /^([^:]*):(.*)$/.exec(tag)
    const namespace = match ? match[1].trim() : BARE_TAG_NAMESPACE
    const value = match ? match[2].trim() : tag.trim()
    if (!value) continue
    ;(byNamespace[namespace] ??= []).push(value)
  }
  return byNamespace
}

/** Inverse of `splitTagsByNamespace`. Key `""` (not `"other"`) to request a bare tag. */
export function buildTagList(byNamespace: TagsByNamespace): string[] {
  return Object.entries(byNamespace).flatMap(([namespace, values]) =>
    values.map((v) => buildNamespacedTag(namespace === BARE_TAG_NAMESPACE ? "" : namespace, v)),
  )
}

export function buildNamespacedTag(namespace: string, tag: string): string {
  return namespace !== "" ? `${namespace}:${tag}` : tag
}

/** Builds a `namespace:value` search-query token; multi-word values are quoted since space is an
 * AND-separator in the search grammar. */
export function buildSearchToken(namespace: string, value: string, exact = false): string {
  if (value.includes(" ")) return buildNamespacedTag(namespace, `"${value}"`)
  const namespacedTag = buildNamespacedTag(namespace, value)
  return exact ? `${namespacedTag}$` : namespacedTag
}

/** Strips one pair of surrounding double quotes. */
function unquote(text: string): string {
  return text.length >= 2 && text.startsWith('"') && text.endsWith('"') ? text.slice(1, -1).trim() : text
}

/** Turns a tag copied as a search token — this app's own or e-hentai's, `female:"hair buns$"` — into
 * the stored form `female:hair buns` (#297): the quotes and the exact-match `$` are search syntax,
 * not part of the tag. Only a surrounding pair of quotes and a trailing `$` are removed; anything
 * inside the value is kept. Returns `""` when nothing is left. */
export function normalizeTag(raw: string): string {
  const tag = unquote(raw.trim())
  const colon = tag.indexOf(":")
  // A shorthand (`f:`) is stored as the namespace it stands for.
  const namespace = colon > 0 ? expandNamespace(tag.slice(0, colon).trim().toLowerCase()) : ""
  let value = colon > 0 ? tag.slice(colon + 1).trim() : tag
  value = unquote(value)
  if (value.endsWith("$")) value = value.slice(0, -1).trim()
  value = unquote(value)
  if (!value) return ""
  return buildNamespacedTag(namespace, value)
}

export const TIMESTAMP_NAMESPACE = /^(date|time)/i

export function displayNamespace(key: string): string {
  if (key === "date_added") return "Date Added"
  return key.charAt(0).toUpperCase() + key.slice(1)
}

/** `withTime` adds the time of day to a time tag's date: for a device that cannot hover, where
 *  [`tagValueTitle`] never shows. */
export function formatTagValue(namespace: string, value: string, timezone: string, withTime = false): string {
  if (!TIMESTAMP_NAMESPACE.test(namespace)) return value
  return formatTimestampLocalized(value, timezone, withTime)
}

/** A time tag's value as shown: the app's standard date (and time), in `timezone`. */
export function formatTimestampLocalized(value: string, timezone: string, withTime = false): string {
  const seconds = Number(value)
  if (!Number.isFinite(seconds)) return value
  const at = fromSeconds(seconds)
  const zone = { timeZone: timezone || undefined }
  return (withTime ? formatDateTime(at, zone) : formatDate(at, zone)) || value
}

/** A time tag's value as search matches it: `YYYY-MM-DD` (and time), fixed whatever the interface
 *  language, since it is what a typed query is compared against. */
export function formatTimestampForDisplay(value: string, timezone: string, withTime = false): string {
  const seconds = Number(value)
  if (!Number.isFinite(seconds)) return value
  const options: Intl.DateTimeFormatOptions = {
    year: "numeric",
    month: "2-digit",
    day: "2-digit",
    ...(withTime ? { hour: "2-digit", minute: "2-digit", second: "2-digit", hourCycle: "h23" } : {}),
    timeZone: timezone || undefined,
  }
  let parts: Intl.DateTimeFormatPart[]
  try {
    parts = new Intl.DateTimeFormat("en-US", options).formatToParts(new Date(seconds * 1000))
  } catch {
    parts = new Intl.DateTimeFormat("en-US", { ...options, timeZone: undefined }).formatToParts(
      new Date(seconds * 1000),
    )
  }
  const get = (type: string) => parts.find((p) => p.type === type)?.value ?? ""
  const date = `${get("year")}-${get("month")}-${get("day")}`
  return withTime ? `${date} ${get("hour")}:${get("minute")}:${get("second")}` : date
}

/** A tag value's hover text. A time tag shows only its date in the chip; the hover gives the full
 *  local time to the second, in the same timezone as the chip, with the zone's name in the
 *  interface language. */
export function tagValueTitle(namespace: string, value: string, timezone: string): string {
  if (!TIMESTAMP_NAMESPACE.test(namespace)) return value
  const seconds = Number(value)
  if (!Number.isFinite(seconds)) return value
  // A zone the browser does not know reads in the browser's own, and says so.
  let zone = Intl.DateTimeFormat().resolvedOptions().timeZone
  if (timezone) {
    try {
      new Intl.DateTimeFormat(undefined, { timeZone: timezone })
      zone = timezone
    } catch {
      // Keeps the browser's zone.
    }
  }
  const at = fromSeconds(seconds)
  return `${formatDateTime(at, { timeZone: zone })}${parenthesized(formatTimeZoneName(zone, at))}`
}

export function tagValueForSearch(namespace: string, value: string, timezone: string): string {
  if (!TIMESTAMP_NAMESPACE.test(namespace)) return value
  return formatTimestampForDisplay(value, timezone)
}

export function convertTimestamp(value: string): string {
  const seconds = Number(value)
  if (!Number.isFinite(seconds)) return value
  return formatDate(fromSeconds(seconds))
}

export interface ColorCodedTag {
  namespace: string
  text: string
}

export function colorCodeTags(tags: string | null | undefined, timezone?: string): ColorCodedTag[] {
  const byNamespace = splitTagsByNamespace(tags)
  const allKeys = Object.keys(byNamespace)
  const filteredKeys = allKeys.filter((k) => !TIMESTAMP_NAMESPACE.test(k))
  const keysToShow = (filteredKeys.length ? filteredKeys : allKeys).sort()

  const out: ColorCodedTag[] = []
  for (const key of keysToShow) {
    const displayNamespaceKey = key === BARE_TAG_NAMESPACE ? "other" : key
    for (const value of byNamespace[key]) {
      out.push({
        namespace: displayNamespaceKey.toLowerCase(),
        text: TIMESTAMP_NAMESPACE.test(key)
          ? timezone !== undefined
            ? formatTimestampForDisplay(value, timezone)
            : convertTimestamp(value)
          : value,
      })
    }
  }
  return out
}

export function getTagSearchURL(namespace: string, tag: string, timezone?: string): string {
  if (namespace === "source") {
    return /^https?:\/\//.test(tag) ? tag : `https://${tag}`
  }
  const isTimestamp = timezone !== undefined && TIMESTAMP_NAMESPACE.test(namespace)
  const searchValue = isTimestamp ? tagValueForSearch(namespace, tag, timezone) : tag
  const query = buildSearchToken(namespace, searchValue, !isTimestamp)
  return `/?q=${encodeURIComponent(query)}`
}

/** Namespaces the archive editor's "clear tags" keeps: where the archive came from and when. */
export const PROTECTED_TAG_NAMESPACES = ["date_added", "source", "timestamp"]

/** Whether `tag` sits in one of those scanner-owned namespaces: neither a plugin's own output nor
 * something a person typed, so "only overwrite the plugin tags" and the eraser both leave it be. */
export function isProtectedTag(tag: string): boolean {
  const colon = tag.indexOf(":")
  return colon > 0 && PROTECTED_TAG_NAMESPACES.includes(tag.slice(0, colon).trim().toLowerCase())
}

/** `tags` with every tag removed except those in `keep`'s namespaces; `tags` itself (same string)
 * when nothing would be removed. */
export function clearTagsExcept(tags: string, keep: readonly string[]): string {
  const all = tags
    .split(/,\s?/)
    .map((t) => t.trim())
    .filter(Boolean)
  const kept = all.filter((tag) => {
    const colon = tag.indexOf(":")
    return colon > 0 && keep.includes(tag.slice(0, colon).trim().toLowerCase())
  })
  return kept.length === all.length ? tags : kept.join(", ")
}

/** The eraser with "only clear plugin-added tags" on: a tag a person marked survives, and so does
 * every scanner-owned namespace (`source:`, `date_added:`, `timestamp:`) whether or not one of
 * them ever ends up marked; everything unmarked is plugin output and goes. */
export function clearAutomaticTags(tags: string, manual: ReadonlySet<string>): string {
  const all = tags
    .split(/,\s?/)
    .map((t) => t.trim())
    .filter(Boolean)
  const kept = all.filter((tag) => isProtectedTag(tag) || manual.has(tag))
  return kept.length === all.length ? tags : kept.join(", ")
}

/** The values of every `source:` tag in a comma-joined tag string. */
export function sourceTagValues(tags: string): string[] {
  return tags
    .split(/,\s?/)
    .map((t) => t.trim())
    .filter((t) => t.toLowerCase().startsWith("source:"))
    .map((t) => t.slice("source:".length).trim())
    .filter(Boolean)
}

/** The manual tags of a list/search payload as a lookup set, or `undefined` when the payload
 * carries none at all — `undefined` means "unknown", which renders no marks, while an empty set
 * means "this record has none". */
export function manualTagSet(manualTags: string | null | undefined): ReadonlySet<string> | undefined {
  if (manualTags === undefined || manualTags === null) return undefined
  return new Set(
    manualTags
      .split(",")
      .map((tag) => tag.trim())
      .filter(Boolean),
  )
}
