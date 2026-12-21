/** 038 quick view: a gallery read without downloading it. Its reader id is `QV` + 32 hex digits
 * (`crates/lanrurugi-api/src/quick_view/mod.rs`), and it is served from `/api/quickview/{id}`. */
const QUICK_VIEW_ID = /^QV[0-9a-f]{32}$/i

export function isQuickViewId(id: string | null | undefined): boolean {
  return !!id && QUICK_VIEW_ID.test(id)
}

/** The API path an archive-like id's metadata, files and thumbnails live under (no `/api`). */
export function archiveApiBase(id: string): string {
  return isQuickViewId(id) ? `/quickview/${id}` : `/archives/${id}`
}

/** One page's thumbnail, for an archive or a quick-view session. */
export function archiveThumbUrl(id: string, page: number): string {
  return `/api${archiveApiBase(id)}/thumbnail?page=${page}`
}
