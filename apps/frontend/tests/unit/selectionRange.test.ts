import { describe, expect, it } from "vitest"

import { appendByRank, invertPage, placeByRank, selectRange } from "@/lib/utils/selectionRange"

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

describe("placeByRank", () => {
  const rank = new Map([["a", 0], ["b", 1], ["c", 2], ["d", 3], ["e", 4]])

  it("puts newly ticked ids where the results have them, not in click order", () => {
    expect(placeByRank([], ["d"], rank)).toEqual(["d"])
    expect(placeByRank(["d"], ["d", "a"], rank)).toEqual(["a", "d"])
    expect(placeByRank(["a", "d"], ["a", "d", "c", "b"], rank)).toEqual(["a", "b", "c", "d"])
  })

  it("keeps a hand-arranged order and sends ids of unknown place to the end", () => {
    expect(placeByRank(["d", "a"], ["d", "a", "x"], rank)).toEqual(["d", "a", "x"])
    expect(placeByRank(["d", "a"], ["d", "a", "e"], rank)).toEqual(["d", "a", "e"])
    expect(placeByRank(["a", "c"], ["c"], rank)).toEqual(["c"])
  })
})

describe("appendByRank", () => {
  const rank = new Map([["a", 0], ["b", 1], ["c", 2], ["d", 3], ["e", 4]])

  it("appends new ids in result order once the list was arranged by hand", () => {
    expect(appendByRank(["d", "a"], ["d", "a", "b", "c"], rank)).toEqual(["d", "a", "b", "c"])
    expect(appendByRank(["d", "a"], ["a", "d", "c"], rank)).toEqual(["d", "a", "c"])
    expect(appendByRank(["d", "a"], ["d", "a", "x"], rank)).toEqual(["d", "a", "x"])
    expect(appendByRank(["d", "a"], ["x", "d"], rank)).toEqual(["d", "x"])
  })
})
