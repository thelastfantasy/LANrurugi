import { describe, expect, it } from "vitest"

import type { DuplicatePageGroup, DuplicatePageInfo } from "@/api/types"
import {
  mapDuplicatePageAfterRemoval,
  mapTankPageAfterDuplicateBatch,
  mapTankPageAfterDuplicateRemoval,
} from "@/lib/duplicatePageMap"

function page(n: number): DuplicatePageInfo {
  return {
    page: n,
    name: `${String(n).padStart(4, "0")}.png`,
    size: 100,
    crc32: n,
    sha1: String(n).repeat(40).slice(0, 40),
  }
}

function group(keep: number, duplicates: number[]): DuplicatePageGroup {
  return { keep: page(keep), duplicates: duplicates.map(page) }
}

describe("duplicatePageMap", () => {
  const groups = [group(1, [2]), group(3, [4, 5]), group(6, [7])]

  it("maps removed duplicates to the kept page and shifts later pages", () => {
    expect(mapDuplicatePageAfterRemoval(1, groups, [2, 4, 5, 7])).toBe(1)
    expect(mapDuplicatePageAfterRemoval(2, groups, [2, 4, 5, 7])).toBe(1)
    expect(mapDuplicatePageAfterRemoval(3, groups, [2, 4, 5, 7])).toBe(2)
    expect(mapDuplicatePageAfterRemoval(4, groups, [2, 4, 5, 7])).toBe(2)
    expect(mapDuplicatePageAfterRemoval(5, groups, [2, 4, 5, 7])).toBe(2)
    expect(mapDuplicatePageAfterRemoval(6, groups, [2, 4, 5, 7])).toBe(3)
    expect(mapDuplicatePageAfterRemoval(7, groups, [2, 4, 5, 7])).toBe(3)
    expect(mapDuplicatePageAfterRemoval(8, groups, [2, 4, 5, 7])).toBe(4)
  })

  it("maps Tankoubon global pages around a replaced member", () => {
    const chapter = { startPage: 11, endPage: 20 }
    const removed = [2, 4, 5, 7]
    expect(mapTankPageAfterDuplicateRemoval(5, chapter, groups, removed, 10)).toBe(5)
    expect(mapTankPageAfterDuplicateRemoval(12, chapter, groups, removed, 10)).toBe(11)
    expect(mapTankPageAfterDuplicateRemoval(13, chapter, groups, removed, 10)).toBe(12)
    expect(mapTankPageAfterDuplicateRemoval(14, chapter, groups, removed, 10)).toBe(12)
    expect(mapTankPageAfterDuplicateRemoval(20, chapter, groups, removed, 10)).toBe(16)
    expect(mapTankPageAfterDuplicateRemoval(21, chapter, groups, removed, 10)).toBe(17)
    expect(mapTankPageAfterDuplicateRemoval(24, chapter, groups, removed, 10)).toBe(20)
  })

  it("keeps page 1 when the member loses its only page to a keep mapping", () => {
    const single = [group(1, [2])]
    expect(mapTankPageAfterDuplicateRemoval(11, { startPage: 10, endPage: 11 }, single, [2], 1)).toBe(
      10,
    )
  })

  it("maps Tankoubon global pages after a batch of replaced members", () => {
    const chapters = [
      { arcId: "a", startPage: 1, endPage: 5 },
      { arcId: "b", startPage: 6, endPage: 10 },
      { arcId: "c", startPage: 11, endPage: 15 },
    ]
    // a loses 1 page (2,3→2,4→? here groups: keep1 dup2; keep3 dup4 => 2 removals => 3 pages)
    // b loses 1 page (keep1 dup2 => 1 page); c unchanged 5 pages.
    const replacements = [
      { oldArchiveId: "a", groups, removedPages: [2, 4], newPageCount: 3 },
      { oldArchiveId: "b", groups, removedPages: [2], newPageCount: 1 },
    ]
    expect(mapTankPageAfterDuplicateBatch(2, chapters, replacements)).toBe(1)
    expect(mapTankPageAfterDuplicateBatch(3, chapters, replacements)).toBe(2)
    expect(mapTankPageAfterDuplicateBatch(5, chapters, replacements)).toBe(2)
    expect(mapTankPageAfterDuplicateBatch(6, chapters, replacements)).toBe(4)
    expect(mapTankPageAfterDuplicateBatch(7, chapters, replacements)).toBe(4)
    expect(mapTankPageAfterDuplicateBatch(10, chapters, replacements)).toBe(4)
    expect(mapTankPageAfterDuplicateBatch(11, chapters, replacements)).toBe(5)
    expect(mapTankPageAfterDuplicateBatch(15, chapters, replacements)).toBe(9)
  })
})
