import { describe, expect, it } from "vitest"

import type { DownloadQueueItem } from "@/api/types"
import { completedBefore } from "@/pages/Upload/queuePickSets"

// Only the fields this rule reads; the rest of the row is irrelevant to the cutoff.
const row = (over: Partial<DownloadQueueItem>): DownloadQueueItem =>
  ({ id: "row", state: "done", created_at: 0, ...over }) as DownloadQueueItem

/** "Clear those completed before today" is a midnight cutoff judged by when the download STARTED,
 * not when it ended: a run that began yesterday evening is "before today" even if it finished at
 * 00:00:30, and only its start can express that. */
describe("completedBefore", () => {
  const cutoff = 1_000

  it("clears a row that started before the cutoff", () => {
    expect(completedBefore([row({ id: "old", started_at: 900, finished_at: 950 })], cutoff)).toEqual([
      "old",
    ])
  })

  it("clears an overnight row that started yesterday but finished today", () => {
    expect(
      completedBefore([row({ id: "overnight", started_at: 400, finished_at: 1_500 })], cutoff),
    ).toEqual(["overnight"])
  })

  it("keeps a row that started after the cutoff", () => {
    expect(
      completedBefore([row({ id: "today", started_at: 1_500, finished_at: 1_600 })], cutoff),
    ).toEqual([])
  })

  it("falls back to created_at for rows that never stamped a start", () => {
    expect(completedBefore([row({ id: "legacy", created_at: 500 })], cutoff)).toEqual(["legacy"])
    expect(completedBefore([row({ id: "recent", created_at: 2_000 })], cutoff)).toEqual([])
  })

  it("treats the cutoff instant itself as still today", () => {
    expect(completedBefore([row({ id: "edge", started_at: cutoff })], cutoff)).toEqual([])
  })

  it("ignores rows that have not finished", () => {
    expect(
      completedBefore(
        [
          row({ id: "running", state: "downloading", started_at: 100, finished_at: null }),
          row({ id: "queued", state: "queued", started_at: null, finished_at: null }),
        ],
        cutoff,
      ),
    ).toEqual([])
  })
})
