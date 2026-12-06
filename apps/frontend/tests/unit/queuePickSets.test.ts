import { describe, expect, it } from "vitest"

import type { DownloadQueueItem, QueueError } from "@/api/types"
import { groupPickSets, queueErrorCategory } from "@/pages/Upload/queuePickSets"

const item = (
  id: string,
  namespace: string,
  state: DownloadQueueItem["state"],
  error: QueueError | null = null,
): DownloadQueueItem => ({
  id,
  url: `https://example.com/${id}`,
  plugin_namespace: namespace,
  category: null,
  auto_fetch_metadata: false,
  overwrite_on_duplicate: false,
  state,
  job_id: null,
  title: null,
  metadata_preview: null,
  metadata_preview_at: null,
  error,
  created_at: 0,
})

const allSelectable = (items: DownloadQueueItem[]) => new Set(items.map((i) => i.id))

describe("queueErrorCategory", () => {
  it("buckets every kind it knows by cause", () => {
    expect(queueErrorCategory({ kind: "http_status", url: "u", status: 404 })).toBe("network")
    expect(queueErrorCategory({ kind: "plugin_reported", plugin: "p", error_code: "c", data: {} })).toBe("plugin")
    expect(queueErrorCategory({ kind: "duplicate_archive", existing_id: "a", reason: "content_hash" })).toBe(
      "duplicate",
    )
    expect(queueErrorCategory({ kind: "verify_readback_mismatch", path: "p", offset: 0, len: 1 })).toBe("storage")
    expect(queueErrorCategory({ kind: "share_import", reason: "declined" })).toBe("other")
  })

  it("has no bucket for a row that carries no error", () => {
    expect(queueErrorCategory(null)).toBeNull()
    expect(queueErrorCategory(undefined)).toBeNull()
  })
})

describe("groupPickSets", () => {
  it("keeps each group's rows in queue order, split by state", () => {
    const items = [
      item("a1", "download/chaika", "queued"),
      item("a2", "download/chaika", "error", { kind: "http_status", url: "u", status: 503 }),
      item("a3", "download/chaika", "queued"),
      item("a4", "download/chaika", "done"),
    ]
    // `done` is not a selectable state, so the panel's own set leaves it out — `groupPickSets`
    // trusts that set rather than re-deciding which states count.
    const sets = groupPickSets(items, new Set(["a1", "a2", "a3"]))

    expect(sets).toHaveLength(1)
    expect(sets[0].namespace).toBe("download/chaika")
    expect(sets[0].allIds).toEqual(["a1", "a2", "a3"])
    expect(sets[0].queuedIds).toEqual(["a1", "a3"])
    expect(sets[0].errorIds).toEqual(["a2"])
    expect(sets[0].errorsByCategory).toEqual([{ category: "network", ids: ["a2"] }])
  })

  it("only offers the buckets a group actually has, in menu order", () => {
    const items = [
      item("b1", "download/x", "error", { kind: "duplicate_filename", existing_id: "a", filename: "f" }),
      item("b2", "download/x", "error", { kind: "internal" }),
      item("b3", "download/x", "error", { kind: "empty_plugin_result", plugin: "p" }),
      item("b4", "download/x", "error", { kind: "http_request_failed", url: "u" }),
    ]
    const sets = groupPickSets(items, allSelectable(items))

    expect(sets[0].errorsByCategory.map((b) => b.category)).toEqual(["plugin", "network", "duplicate", "other"])
    expect(sets[0].errorsByCategory.map((b) => b.ids)).toEqual([["b3"], ["b4"], ["b1"], ["b2"]])
    // Nothing has started, so there is no not-started entry to offer.
    expect(sets[0].queuedIds).toEqual([])
  })

  it("excludes ids outside the caller's scope, so an entry never selects a hidden row", () => {
    const items = [item("c1", "download/x", "queued"), item("c2", "download/x", "queued")]
    const sets = groupPickSets(items, new Set(["c2"]))

    expect(sets[0].allIds).toEqual(["c2"])
    expect(sets[0].queuedIds).toEqual(["c2"])
  })

  it("keeps groups in the order their first selectable row appears", () => {
    const items = [
      item("d1", "download/b", "queued"),
      item("d2", "download/a", "queued"),
      item("d3", "download/b", "queued"),
    ]
    const sets = groupPickSets(items, allSelectable(items))

    expect(sets.map((s) => s.namespace)).toEqual(["download/b", "download/a"])
  })
})
