import { describe, expect, it } from "vitest"

import type { ArchiveMetadata } from "@/api/types"
import { archiveMarks } from "@/pages/Library/ArchiveMarks"

// The component takes i18next's `t`; these marks only need its return value.
const t = ((key: string, values?: Record<string, unknown>) =>
  values ? `${key}(${Object.values(values).join(",")})` : key) as unknown as Parameters<typeof archiveMarks>[1]

function archive(overrides: Partial<ArchiveMetadata> = {}): ArchiveMetadata {
  return {
    arcid: "abc123",
    title: "t",
    pagecount: 10,
    progress: 0,
    tags: [],
    isnew: false,
    ...overrides,
  } as ArchiveMetadata
}

describe("archiveMarks", () => {
  it("keeps file facts in priority order and reasons apart", () => {
    const { direct, reasons } = archiveMarks(
      archive({
        isnew: true,
        extension: "epub",
        has_patch: true,
        match_reason: { kind: "members", members: [{ name: "m1" }] },
      }),
      t,
      true,
      { members: 3, tank: false },
    )
    expect(direct.map((mark) => mark.key)).toEqual(["new", "format", "patch"])
    expect(reasons.map((mark) => mark.key)).toEqual(["update", "match", "duplicates"])
    expect(reasons.find((mark) => mark.key === "match")?.tooltip).toBeTruthy()
  })

  it("marks a damaged file first and a Tankoubon with its own badge", () => {
    const { direct } = archiveMarks(
      archive({ arcid: "TANK_1", damaged: true, pagecount: 5, progress: 5 }),
      t,
      false,
      null,
    )
    expect(direct.map((mark) => mark.key)).toEqual(["damaged", "read", "tankoubon"])
  })

  it("has nothing to show for an ordinary archive", () => {
    const { direct, reasons } = archiveMarks(archive(), t, false, null)
    expect(direct).toEqual([])
    expect(reasons).toEqual([])
  })
})
