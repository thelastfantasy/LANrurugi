import { describe, expect, it } from "vitest"

import type { HandoffSelection } from "@/api/types"
import {
  bestSource,
  chooseAll,
  chooseMissing,
  chooseNone,
  initialChoices,
  refillByPriority,
  summarize,
  toRequest,
} from "@/pages/Upload/SelectionModal/selectionState"

const selection: HandoffSelection = {
  title: "Work",
  url: "https://example.invalid/work/",
  plugin: "download/agg",
  sources: [
    { id: "rg", name: "RG", status: "ready" },
    { id: "kf", name: "KF", status: "no_plugin" },
    { id: "tb", name: "TB", status: "ready" },
  ],
  items: [
    { key: "v01", label: "v01", variant: false, owned: true, sources: { rg: { parts: 1, size: 10 } }, suggested: null },
    { key: "v02", label: "v02", variant: false, owned: false, sources: { kf: { parts: 1 }, tb: { parts: 2, size: 20 } }, suggested: "tb" },
    { key: "v02b", label: "v02b", variant: true, owned: false, sources: { rg: { parts: 1, size: 5 } }, suggested: null },
    { key: "v03", label: "v03", variant: false, owned: false, sources: { kf: { parts: 1 } }, suggested: null },
  ],
  auto_select: false,
  volume_policy: "missing",
  make_tankoubon: false,
}

describe("hand-off selection", () => {
  it("picks the first usable source in the user's order", () => {
    expect(bestSource(selection, selection.items[0])).toBe("rg")
    expect(bestSource(selection, selection.items[1])).toBe("tb")
    expect(bestSource(selection, selection.items[3])).toBeNull()
  })

  it("starts from the server's suggestions", () => {
    expect(initialChoices(selection)).toEqual({ v01: null, v02: "tb", v02b: null, v03: null })
  })

  it("quick choices skip owned items and re-uploads", () => {
    expect(chooseMissing(selection)).toEqual({ v01: null, v02: "tb", v02b: null, v03: null })
    expect(chooseAll(selection)).toEqual({ v01: "rg", v02: "tb", v02b: null, v03: null })
    expect(chooseNone(selection)).toEqual({ v01: null, v02: null, v02b: null, v03: null })
  })

  it("refilling keeps which items are ticked", () => {
    expect(refillByPriority(selection, { v01: null, v02: "kf", v02b: "rg", v03: null })).toEqual({
      v01: null,
      v02: "tb",
      v02b: "rg",
      v03: null,
    })
  })

  it("sums sizes only when every chosen cell reports one", () => {
    expect(summarize(selection, { v01: "rg", v02: "tb" })).toEqual({ count: 2, bytes: 30 })
    expect(summarize(selection, { v02: "kf" })).toEqual({ count: 1, bytes: null })
    expect(summarize(selection, {})).toEqual({ count: 0, bytes: 0 })
    expect(toRequest({ v01: "rg", v02: null })).toEqual([{ item: "v01", source: "rg" }])
  })
})
