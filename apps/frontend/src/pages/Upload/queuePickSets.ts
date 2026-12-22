import type { DownloadQueueItem, QueueError } from "@/api/types"

/** The buckets a group's submenu offers under "all errors" — one selection each, not one per
 * `QueueError["kind"]`. `plugin_reported`'s code is the plugin's own string, an open set no menu
 * could enumerate, so five buckets a person actually picks between beat 28 rows of jargon. */
export type QueueErrorCategory = "plugin" | "network" | "duplicate" | "storage" | "other"

/** Menu order: the causes a person bulk-clears most often come first. */
export const QUEUE_ERROR_CATEGORIES = ["plugin", "network", "duplicate", "storage", "other"] as const

/** Exhaustive by type, so a new `QueueError` variant cannot quietly fall into no bucket at all. */
const CATEGORY_BY_KIND: Record<QueueError["kind"], QueueErrorCategory> = {
  plugin_reported: "plugin",
  plugin_execution_failed: "plugin",
  malformed_plugin_response: "plugin",
  empty_plugin_result: "plugin",
  invalid_url: "network",
  invalid_http_method: "network",
  http_request_failed: "network",
  http_status: "network",
  egress_unavailable: "network",
  truncated_download: "network",
  downloaded_not_archive: "network",
  no_plugin_for_url: "plugin",
  handoff_too_deep: "plugin",
  handoff_item_gone: "plugin",
  handoff_source_unusable: "plugin",
  archive_password_required: "storage",
  archive_password_wrong: "storage",
  unpack_failed: "storage",
  unpack_no_images: "storage",
  unpack_no_space: "storage",
  unpack_tool_missing: "storage",
  duplicate_archive: "duplicate",
  duplicate_filename: "duplicate",
  duplicate_filename_cleaned: "duplicate",
  already_patched: "duplicate",
  superseded_by_newer_revision: "duplicate",
  source_already_imported: "duplicate",
  source_download_in_progress: "duplicate",
  write_failed: "storage",
  bundle_failed: "storage",
  ingest_failed: "storage",
  copy_length_mismatch: "storage",
  durability_failed: "storage",
  staged_content_corrupted: "storage",
  verify_readback_mismatch: "storage",
  internal: "other",
  stale_after_restart: "other",
  share_import: "other",
}

/** The bucket a failed row belongs to; `null` for a row that carries no error. */
export function queueErrorCategory(error: QueueError | null | undefined): QueueErrorCategory | null {
  if (!error) return null
  // A server newer than this file can send a `kind` that isn't listed above; it still has to be
  // selectable, so it lands in "other" instead of vanishing from the menu.
  return CATEGORY_BY_KIND[error.kind] ?? "other"
}

/** Spelled out rather than composed from the bucket name, so a typo shows up as a missing key
 * in the locale files rather than as a menu row rendering its own key. */
export const QUEUE_ERROR_CATEGORY_LABEL: Record<QueueErrorCategory, string> = {
  plugin: "upload.queueErrorPlugin",
  network: "upload.queueErrorNetwork",
  duplicate: "upload.queueErrorDuplicate",
  storage: "upload.queueErrorStorage",
  other: "upload.queueErrorOther",
}

export interface GroupPickSet {
  namespace: string
  /** Every selectable row of this group, in queue order — what "All" in its submenu selects. */
  allIds: string[]
  /** Rows that have not started yet. */
  queuedIds: string[]
  errorIds: string[]
  /** Only the buckets this group actually has, in {@link QUEUE_ERROR_CATEGORIES} order. */
  errorsByCategory: { category: QueueErrorCategory; ids: string[] }[]
}

/** The submenu tree behind "Select All": one entry per group, one selection per state and per
 * error bucket inside it. Scoped by `selectableIds` — and the caller passes the visible tab's ids
 * there — so an entry can never select a row the list is not showing. */
export function groupPickSets(
  items: readonly DownloadQueueItem[],
  selectableIds: ReadonlySet<string>,
): GroupPickSet[] {
  const byGroup = new Map<string, GroupPickSet>()
  const idsByCategory = new Map<string, Map<QueueErrorCategory, string[]>>()

  for (const item of items) {
    if (!selectableIds.has(item.id)) continue
    let set = byGroup.get(item.plugin_namespace)
    if (!set) {
      set = { namespace: item.plugin_namespace, allIds: [], queuedIds: [], errorIds: [], errorsByCategory: [] }
      byGroup.set(item.plugin_namespace, set)
      idsByCategory.set(item.plugin_namespace, new Map())
    }
    set.allIds.push(item.id)
    if (item.state === "queued") set.queuedIds.push(item.id)
    if (item.state !== "error") continue
    set.errorIds.push(item.id)
    const category = queueErrorCategory(item.error)
    if (!category) continue
    const buckets = idsByCategory.get(item.plugin_namespace)
    buckets?.set(category, [...(buckets.get(category) ?? []), item.id])
  }

  for (const set of byGroup.values()) {
    const buckets = idsByCategory.get(set.namespace)
    set.errorsByCategory = QUEUE_ERROR_CATEGORIES.flatMap((category) => {
      const ids = buckets?.get(category)
      return ids ? [{ category, ids }] : []
    })
  }
  return [...byGroup.values()]
}

/** IDs of the completed rows whose download began before `cutoffMs` (epoch ms). The label says
 * "completed", but the cutoff is judged by when the task started — the user's own rule, chosen so
 * a run started yesterday evening is already "before today" however late it finished.
 * `created_at` only covers rows that never stamped a start. */
export function completedBefore(
  items: readonly DownloadQueueItem[],
  cutoffMs: number,
): string[] {
  return items
    .filter((item) => item.state === "done" && (item.started_at ?? item.created_at) < cutoffMs)
    .map((item) => item.id)
}
