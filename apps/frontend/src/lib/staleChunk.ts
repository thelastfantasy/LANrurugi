/**
 * A page's code is fetched when it is first opened. After an upgrade an open tab still asks for the
 * old build's file names, which are gone, and the dev server can drop a module mid-reload; either
 * way the import fails and the page would stay on the error screen until a manual refresh. A
 * refresh fetches the current files, so it is done here once — not again within a short window,
 * so a file that is really missing cannot keep reloading the page.
 */
const RELOADED_AT_KEY = "lanrurugi-stale-chunk-reload"
const QUIET_MS = 10_000

/** Firefox, Chrome and Safari's wording for a failed dynamic import or its stylesheet. */
const CHUNK_FAILURE =
  /error loading dynamically imported module|Failed to fetch dynamically imported module|Importing a module script failed|Unable to preload CSS/i

export function isStaleChunkError(error: unknown): boolean {
  const message = error instanceof Error ? error.message : String(error ?? "")
  return CHUNK_FAILURE.test(message)
}

/** Reloads the page for a failed code fetch; `false` when it is not one, or one was just tried. */
export function reloadForStaleChunk(error: unknown): boolean {
  if (!isStaleChunkError(error)) return false
  try {
    const last = Number(sessionStorage.getItem(RELOADED_AT_KEY))
    if (last && Date.now() - last < QUIET_MS) return false
    sessionStorage.setItem(RELOADED_AT_KEY, String(Date.now()))
  } catch {
    // Without storage there is no guard against a loop, so leave it to the error page.
    return false
  }
  window.location.reload()
  return true
}
