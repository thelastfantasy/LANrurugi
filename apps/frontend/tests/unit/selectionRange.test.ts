import { describe, expect, it } from "vitest"

import { invertPage, selectRange } from "@/lib/utils/selectionRange"

const page = ["a", "b", "c", "d", "e"]

describe("selectRange", () => {
  it("selects everything between the anchor and an unselected target, either direction", () => {
    expect(selectRange(["b"], page, "b", "d")).toEqual(["b", "c", "d"])
    expect(selectRange(["d"], page, "d", "b")).toEqual(["d", "b", "c"])
  })

  it("deselects the range when the target was selected", () => {
    expect(selectRange(["a", "b", "c", "d", "x"], page, "b", "d")).toEqual(["a", "x"])
  })

  it("is a plain toggle without a usable anchor", () => {
    expect(selectRange([], page, null, "c")).toEqual(["c"])
    expect(selectRange(["c"], page, "c", "c")).toEqual([])
    expect(selectRange(["x"], page, "gone", "c")).toEqual(["x", "c"])
  })
})

describe("invertPage", () => {
  it("flips this page and keeps other pages' picks", () => {
    expect(invertPage(["a", "c", "x"], page)).toEqual(["x", "b", "d", "e"])
  })
})
