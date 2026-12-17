/** Per-history-entry UI state for the Upload page.
 *
 * Stored in sessionStorage keyed by React Router's `location.key` and read back only when the
 * browser reaches that entry with BACK/FORWARD (POP). Opening /upload again from a link starts
 * fresh. */
export interface QueueViewState {
  /** Scroll offsets of each queue group's inner list, by plugin namespace. */
  scroll: Record<string, number>
  /** Open/closed state of each queue group accordion, by plugin namespace. */
  openGroups: Record<string, boolean>
  /** Expanded state of each share-import row, by queue item id. */
  shareExpanded: Record<string, boolean>
  /** Window scroll position of the download page. */
  pageScroll: number
}

const KEY_PREFIX = "lanrurugi:queue-view:"

export function queueViewKeyFor(locationKey: string): string {
  return `${KEY_PREFIX}${locationKey}`
}

function numberRecord(value: unknown): Record<string, number> {
  const result: Record<string, number> = {}
  if (!value || typeof value !== "object") return result
  for (const [key, v] of Object.entries(value as Record<string, unknown>)) {
    if (typeof v === "number" && Number.isFinite(v) && v >= 0) result[key] = v
  }
  return result
}

function booleanRecord(value: unknown): Record<string, boolean> {
  const result: Record<string, boolean> = {}
  if (!value || typeof value !== "object") return result
  for (const [key, v] of Object.entries(value as Record<string, unknown>)) {
    if (typeof v === "boolean") result[key] = v
  }
  return result
}

export function readQueueViewState(storageKey: string): QueueViewState {
  try {
    const raw = sessionStorage.getItem(storageKey)
    if (!raw) return { scroll: {}, openGroups: {}, shareExpanded: {}, pageScroll: 0 }
    const parsed: unknown = JSON.parse(raw)
    if (!parsed || typeof parsed !== "object") {
      return { scroll: {}, openGroups: {}, shareExpanded: {}, pageScroll: 0 }
    }
    const record = parsed as Record<string, unknown>
    // Older format was a flat `{ [namespace]: scrollTop }` object.
    const legacyScroll = "scroll" in record ? undefined : numberRecord(parsed)
    const pageScroll = record.pageScroll
    return {
      scroll: record.scroll !== undefined ? numberRecord(record.scroll) : legacyScroll ?? {},
      openGroups: booleanRecord(record.openGroups),
      shareExpanded: booleanRecord(record.shareExpanded),
      pageScroll:
        typeof pageScroll === "number" && Number.isFinite(pageScroll) && pageScroll >= 0
          ? Math.round(pageScroll)
          : 0,
    }
  } catch {
    return { scroll: {}, openGroups: {}, shareExpanded: {}, pageScroll: 0 }
  }
}

function writeQueueViewState(storageKey: string, state: QueueViewState) {
  try {
    sessionStorage.setItem(storageKey, JSON.stringify(state))
  } catch {
    // Storage unavailable (private mode/quota): restoration is a convenience, not a must.
  }
}

function patchQueueViewState(
  storageKey: string,
  patch: (state: QueueViewState) => QueueViewState,
) {
  writeQueueViewState(storageKey, patch(readQueueViewState(storageKey)))
}

export function writeQueueScrollPosition(storageKey: string, namespace: string, top: number) {
  patchQueueViewState(storageKey, (state) => ({
    ...state,
    scroll: { ...state.scroll, [namespace]: Math.max(0, Math.round(top)) },
  }))
}

export function writeQueueGroupOpen(storageKey: string, namespace: string, open: boolean) {
  patchQueueViewState(storageKey, (state) => ({
    ...state,
    openGroups: { ...state.openGroups, [namespace]: open },
  }))
}

export function writeShareImportExpanded(storageKey: string, itemId: string, expanded: boolean) {
  patchQueueViewState(storageKey, (state) => ({
    ...state,
    shareExpanded: { ...state.shareExpanded, [itemId]: expanded },
  }))
}

export function writeQueuePageScroll(storageKey: string, top: number) {
  patchQueueViewState(storageKey, (state) => ({
    ...state,
    pageScroll: Math.max(0, Math.round(top)),
  }))
}

/** A URL-only `replace` mints a new location key without remounting the page; carry the state of
 * the entry it replaced along so browser BACK still finds it. */
export function migrateQueueViewState(previousKey: string, nextKey: string) {
  if (!previousKey || previousKey === nextKey) return
  try {
    if (sessionStorage.getItem(nextKey)) return
    const saved = sessionStorage.getItem(previousKey)
    if (saved) sessionStorage.setItem(nextKey, saved)
  } catch {
    // ignore unavailable storage
  }
}
