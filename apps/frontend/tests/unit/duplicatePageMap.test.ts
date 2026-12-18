import { describe, expect, it } from "vitest"

import type { DuplicatePageGroup } from "@/api/types"
import { mapDuplicatePageAfterRemoval } from "@/lib/duplicatePageMap"

const page = (n: number) => ({
  page: n,
  name: `${String(n).padStart(3, "0")}.png`,
  size: 1,
  sha1: "00",
})

const group = (keep: number, duplicates: number[]): DuplicatePageGroup => ({
  reason: "identical_bytes",
  keep: page(keep),
  duplicates: duplicates.map(page),
})

describe("mapDuplicatePageAfterRemoval", () => {
  it("maps a removed duplicate to its group's first surviving page", () => {
    const groups = [group(1, [3, 5])]
    expect(mapDuplicatePageAfterRemoval(3, groups, [3])).toBe(1)
    expect(mapDuplicatePageAfterRemoval(5, groups, [3, 5])).toBe(1)
  })

  it("maps a removed kept page to the first duplicate that survives", () => {
    const groups = [group(1, [3, 5])]
    expect(mapDuplicatePageAfterRemoval(1, groups, [1])).toBe(2)
    expect(mapDuplicatePageAfterRemoval(1, groups, [1, 3])).toBe(3)
  })

  it("does not map an unselected duplicate that stays in the archive", () => {
    const groups = [group(1, [3, 5])]
    expect(mapDuplicatePageAfterRemoval(5, groups, [3])).toBe(4)
  })

  it("accounts for removed groups and pages before the target", () => {
    const groups = [group(1, [3]), group(4, [6])]
    expect(mapDuplicatePageAfterRemoval(4, groups, [3])).toBe(3)
    expect(mapDuplicatePageAfterRemoval(6, groups, [3, 6])).toBe(3)
  })
})
