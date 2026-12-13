// The Library page's `/search` request, derived from the address bar and this browser's saved
// preferences. The server builds the same request when it answers the first search inside the page
// (`crates/lanrurugi-server/src/initial_search.rs`), from the address bar plus the cookie below.

import {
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
  uncategorized?: boolean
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
  if (options.uncategorized) params.set("uncategorized", "true")
  if (options.tankonly) params.set("tankonly", "true")
  if (options.hidecompleted) params.set("hidecompleted", "true")
  if (options.groupbyTanks === false) params.set("groupby_tanks", "false")
  return params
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
    selectedCategory === NO_SOURCE_ONLY
  )
}

/** The two source filters are search-syntax atoms rather than Redis-backed flags: `has:source`
 *  reads a maintained membership set, and `-has:source` is ordinary negation of the same atom. */
export function builtinFilterFor(selectedCategory: string): string {
  return selectedCategory === SOURCE_ONLY
    ? "has:source"
    : selectedCategory === NO_SOURCE_ONLY
      ? "-has:source"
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
    uncategorized: selectedCategory === UNCATEGORIZED_ONLY,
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
  const options = librarySearchOptions({
    appliedFilter: appliedFilterFrom(urlParams),
    selectedCategory: urlParams.get("c") ?? "",
    hideCompleted: storedHideCompleted(),
    groupbyTanks: storedGroupbyTanks(),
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
