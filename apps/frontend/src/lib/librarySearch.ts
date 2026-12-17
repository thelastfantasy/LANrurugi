// The Library page's `/search` request, derived from the address bar and this browser's saved
// preferences. The server builds the same request when it answers the first search inside the page
// (`crates/lanrurugi-server/src/initial_search.rs`), from the address bar plus the cookie below.

import {
  DUPLICATE_ONLY,
  NEW_ONLY,
  NO_SOURCE_ONLY,
  PAGE_SIZE,
  SOURCE_ONLY,
  TANKOUBON_ONLY,
  UNCATEGORIZED_ONLY,
  UNTAGGED_ONLY,
} from "./constants"
import { cleanSearchQuery } from "./searchQuery"
import { effectiveSortDir } from "./sortOrder"
import {
  DEFAULT_INDEX_ORDER,
  DEFAULT_INDEX_SORT,
  GROUP_TANKS_KEY,
  HIDE_COMPLETED_KEY,
  INDEX_ORDER_KEY,
  INDEX_SORT_KEY,
} from "./storageKeys"

export interface SearchOptions {
  filter?: string
  category?: string
  /** `"title"` (default), `"lastread"`, or any tag namespace (e.g. `"date_added"`). */
  sortby?: string
  order?: "asc" | "desc"
  /** Pagination cursor — an index into the result set, not a page number. */
  start?: number
  newonly?: boolean
  untaggedonly?: boolean
  tankonly?: boolean
  hidecompleted?: boolean
  groupbyTanks?: boolean
  /** Defaults to `true`; set `false` to skip firing the request entirely. */
  enabled?: boolean
}

export function searchParams(options: SearchOptions): URLSearchParams {
  const params = new URLSearchParams()
  if (options.filter) params.set("filter", options.filter)
  if (options.category) params.set("category", options.category)
  if (options.sortby) params.set("sortby", options.sortby)
  if (options.order) params.set("order", options.order)
  if (options.start !== undefined) params.set("start", String(options.start))
  if (options.newonly) params.set("newonly", "true")
  if (options.untaggedonly) params.set("untaggedonly", "true")
  if (options.tankonly) params.set("tankonly", "true")
  if (options.hidecompleted) params.set("hidecompleted", "true")
  if (options.groupbyTanks === false) params.set("groupby_tanks", "false")
  return params
}

/** A layout/sort saved search pins — carried in the address bar only while that saved search is
 *  the view on screen. Nothing here is written to `/preferences` or the browser cache: going back
 *  to the home address (no query) drops it and the account's own layout applies again. */
export interface LibraryLayoutOverride {
  mode?: "thumbnail" | "compact"
  columns?: number
  crop?: boolean
  hide_read?: boolean
  group_tanks?: boolean
}

const LAYOUT_OVERRIDE_KEYS = ["mode", "columns", "crop", "hide_read", "group_tanks"] as const

function flagFromUrl(value: string | null): boolean | undefined {
  if (value === "1") return true
  if (value === "0") return false
  return undefined
}

export function layoutOverrideFrom(urlParams: URLSearchParams): LibraryLayoutOverride {
  const out: LibraryLayoutOverride = {}
  const mode = urlParams.get("mode")
  if (mode === "thumbnail" || mode === "compact") out.mode = mode
  const columns = Number(urlParams.get("columns"))
  if (Number.isInteger(columns) && columns > 0 && columns <= 20) out.columns = columns
  const crop = flagFromUrl(urlParams.get("crop"))
  if (crop !== undefined) out.crop = crop
  const hideRead = flagFromUrl(urlParams.get("hide_read"))
  if (hideRead !== undefined) out.hide_read = hideRead
  const groupTanks = flagFromUrl(urlParams.get("group_tanks"))
  if (groupTanks !== undefined) out.group_tanks = groupTanks
  return out
}

export function writeLayoutOverride(
  params: URLSearchParams,
  layout: LibraryLayoutOverride | null | undefined,
): void {
  for (const key of LAYOUT_OVERRIDE_KEYS) params.delete(key)
  if (!layout) return
  if (layout.mode !== undefined) params.set("mode", layout.mode)
  if (layout.columns !== undefined) params.set("columns", String(layout.columns))
  if (layout.crop !== undefined) params.set("crop", layout.crop ? "1" : "0")
  if (layout.hide_read !== undefined) params.set("hide_read", layout.hide_read ? "1" : "0")
  if (layout.group_tanks !== undefined) {
    params.set("group_tanks", layout.group_tanks ? "1" : "0")
  }
}

/** The search box's applied text, as the page sends it. */
export function appliedFilterFrom(urlParams: URLSearchParams): string {
  return cleanSearchQuery(urlParams.get("q") ?? "")
}

/** The address bar wins, then the account's saved sort (once loaded), then this browser's. */
export function sortbyFrom(urlParams: URLSearchParams, saved?: string): string {
  return (
    urlParams.get("sort") ?? saved ?? localStorage.getItem(INDEX_SORT_KEY) ?? DEFAULT_INDEX_SORT
  )
}

export function orderFrom(urlParams: URLSearchParams, saved?: string): "asc" | "desc" {
  const fromUrl = urlParams.get("sortdir")
  if (fromUrl === "asc" || fromUrl === "desc") return fromUrl
  if (saved === "asc" || saved === "desc") return saved
  return (localStorage.getItem(INDEX_ORDER_KEY) as "asc" | "desc" | null) ?? DEFAULT_INDEX_ORDER
}

/** Zero-based; the address bar's `p` is one-based. */
export function pageFrom(urlParams: URLSearchParams): number {
  const fromUrl = Number(urlParams.get("p"))
  return Number.isInteger(fromUrl) && fromUrl > 0 ? fromUrl - 1 : 0
}

export function storedHideCompleted(): boolean {
  return localStorage.getItem(HIDE_COMPLETED_KEY) === "true"
}

export function storedGroupbyTanks(): boolean {
  return localStorage.getItem(GROUP_TANKS_KEY) !== "false"
}

export function isBuiltinSelector(selectedCategory: string): boolean {
  return (
    selectedCategory === NEW_ONLY ||
    selectedCategory === UNTAGGED_ONLY ||
    selectedCategory === TANKOUBON_ONLY ||
    selectedCategory === UNCATEGORIZED_ONLY ||
    selectedCategory === SOURCE_ONLY ||
    selectedCategory === NO_SOURCE_ONLY ||
    selectedCategory === DUPLICATE_ONLY
  )
}

/** The two source filters are search-syntax atoms rather than Redis-backed flags: `has:source`
 *  reads a maintained membership set, and `-has:source` is ordinary negation of the same atom. */
export function builtinFilterFor(selectedCategory: string): string {
  return selectedCategory === SOURCE_ONLY
    ? "has:source"
    : selectedCategory === NO_SOURCE_ONLY
      ? "-has:source"
      : selectedCategory === DUPLICATE_ONLY
        ? "has:duplicate-pages"
        : ""
}

/** The filters every search-shaped request shares — the applied search *and* the autocomplete's
 *  own hit counts, so a candidate's stated count is the number the page will actually show. */
export function librarySearchContext(input: {
  appliedFilter: string
  selectedCategory: string
  hideCompleted: boolean
  groupbyTanks: boolean
}) {
  const { appliedFilter, selectedCategory } = input
  return {
    filter: [appliedFilter, builtinFilterFor(selectedCategory)].filter(Boolean).join(" "),
    category:
      !isBuiltinSelector(selectedCategory) && selectedCategory ? selectedCategory : undefined,
    newonly: selectedCategory === NEW_ONLY,
    untaggedonly: selectedCategory === UNTAGGED_ONLY,
    tankonly: selectedCategory === TANKOUBON_ONLY,
    hidecompleted: input.hideCompleted,
    groupbyTanks: input.groupbyTanks,
  }
}

export function librarySearchOptions(input: {
  appliedFilter: string
  selectedCategory: string
  hideCompleted: boolean
  groupbyTanks: boolean
  sortby: string
  order: "asc" | "desc"
  page: number
}): SearchOptions {
  return {
    sortby: input.sortby,
    order: effectiveSortDir(input.sortby, input.order),
    start: input.page * PAGE_SIZE,
    ...librarySearchContext(input),
  }
}

/** The request the Library page's first render sends for this address: the account's saved sort
 *  has not loaded yet at that point, so only the address bar and this browser count. */
export function initialLibrarySearchPath(search: string): string {
  const urlParams = new URLSearchParams(search)
  const layout = layoutOverrideFrom(urlParams)
  const options = librarySearchOptions({
    appliedFilter: appliedFilterFrom(urlParams),
    selectedCategory: urlParams.get("c") ?? "",
    hideCompleted: layout.hide_read ?? storedHideCompleted(),
    groupbyTanks: layout.group_tanks ?? storedGroupbyTanks(),
    sortby: sortbyFrom(urlParams),
    order: orderFrom(urlParams),
    page: pageFrom(urlParams),
  })
  return `/search?${searchParams(options).toString()}`
}

export const LIBRARY_COOKIE = "lrr_library"

/** Mirrors the saved sort and filters into a cookie, the only place the server can read them when
 *  it runs the first search. `null` means nothing saved, as in `localStorage`. */
export function syncLibraryCookie(): void {
  const value = JSON.stringify({
    sort: localStorage.getItem(INDEX_SORT_KEY),
    dir: localStorage.getItem(INDEX_ORDER_KEY),
    hc: storedHideCompleted(),
    gt: storedGroupbyTanks(),
  })
  document.cookie = `${LIBRARY_COOKIE}=${encodeURIComponent(value)}; Path=/; Max-Age=31536000; SameSite=Lax`
}
