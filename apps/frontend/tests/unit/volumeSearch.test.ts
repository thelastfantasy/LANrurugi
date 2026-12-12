import { describe, expect, it } from "vitest"

import { searchUrl, volumeQuery, volumesIn } from "@/lib/utils/volumeSearch"

describe("volumeQuery", () => {
  it("follows how the owned titles write the number, padding included", () => {
    expect(volumeQuery("ナナとカオル", ["第01巻", "第06巻"], 4)).toBe("ナナとカオル 第04巻")
    expect(volumeQuery("Foo", [undefined, "Vol.3"], 12)).toBe("Foo Vol.12")
  })

  it("falls back to the bare number", () => {
    expect(volumeQuery("Foo", [undefined, "下"], 2)).toBe("Foo 2")
  })
})

describe("searchUrl", () => {
  it("encodes the words into every {q}", () => {
    expect(searchUrl("https://e.org/s?q={q}&alt={q}", "ナナ 第04巻")).toBe(
      "https://e.org/s?q=%E3%83%8A%E3%83%8A%20%E7%AC%AC04%E5%B7%BB&alt=%E3%83%8A%E3%83%8A%20%E7%AC%AC04%E5%B7%BB",
    )
  })
})

describe("volumesIn", () => {
  it("expands ranges", () => {
    expect(volumesIn([{ from: 2, to: 4 }, { from: 7, to: 7 }])).toEqual([2, 3, 4, 7])
  })
})
