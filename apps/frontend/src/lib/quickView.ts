/** 038 quick view: a gallery read without downloading it. Its reader id is `QV` + 32 hex digits
 * (`crates/lanrurugi-api/src/quick_view/mod.rs`), and it is served from `/api/quickview/{id}`. */
const QUICK_VIEW_ID = /^QV[0-9a-f]{32}$/i

export const QUICK_VIEW_PREFIX = "/quickview/"

/** The reader's own query parameters; anything else in the address belongs to the gallery URL. */
const READER_PARAMS = ["p", "overview", "keepProgress", "readerDebug"]

export function isQuickViewId(id: string | null | undefined): boolean {
  return !!id && QUICK_VIEW_ID.test(id)
}

/** The in-app address that quick-views `url`: `/quickview/site/g/1/` (`https://` is implied; the
 * router would fold its `//` anyway). Only `%`, `?` and `#` are escaped, so the gallery's own query
 * stays apart from the reader's `?p=`. */
export function quickViewPath(url: string): string {
  const bare = url.trim().replace(/^https:\/\//i, "")
  return QUICK_VIEW_PREFIX + bare.replace(/[%?#]/g, (c) => encodeURIComponent(c))
}

/** The gallery URL an address like `/quickview/<url>` names, `null` when it names none. Accepts
 * what a user types too: no scheme (https), `https:/` with merged slashes, an unescaped query. */
export function galleryUrlFromLocation(pathname: string, search: string): string | null {
  if (!pathname.startsWith(QUICK_VIEW_PREFIX)) return null
  let url = pathname
    .slice(QUICK_VIEW_PREFIX.length)
    .replace(/%(25|3F|23)/gi, (m) => decodeURIComponent(m))
    .replace(/^(https?):\/+/i, "$1://")
    .trim()
  if (!url) return null
  if (!/^[a-z][a-z0-9+.-]*:\/\//i.test(url)) url = `https://${url}`
  const extra = new URLSearchParams(search)
  for (const name of READER_PARAMS) extra.delete(name)
  const query = extra.toString()
  if (query) url += (url.includes("?") ? "&" : "?") + query
  return url
}

/** The API path an archive-like id's metadata, files and thumbnails live under (no `/api`). */
export function archiveApiBase(id: string): string {
  return isQuickViewId(id) ? `/quickview/${id}` : `/archives/${id}`
}

/** One page's thumbnail, for an archive or a quick-view session. */
export function archiveThumbUrl(id: string, page: number): string {
  return `/api${archiveApiBase(id)}/thumbnail?page=${page}`
}
