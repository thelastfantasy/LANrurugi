import { describe, expect, it } from "vitest"

import { cleanSearchQuery } from "@/lib/searchQuery"

describe("cleanSearchQuery", () => {
  it("drops the half of a bracket a pasted title slice brings along", () => {
    expect(cleanSearchQuery("フエタキシ)] ハイエルフ")).toBe("フエタキシ ハイエルフ")
    expect(cleanSearchQuery("[サークル (フエタキシ")).toBe("サークル フエタキシ")
    expect(cleanSearchQuery("【DL版】 「タイトル」")).toBe("DL版 タイトル")
  })

  it("keeps grouping, OR, negation and commas", () => {
    expect(cleanSearchQuery("(a | b) -c, d")).toBe("(a | b) -c, d")
    expect(cleanSearchQuery("-[circle]")).toBe("-circle")
    expect(cleanSearchQuery("a | b) c")).toBe("a | b c")
  })

  it("turns decorative symbols into spaces", () => {
    expect(cleanSearchQuery("恋★愛♡ ハート♪")).toBe("恋 愛 ハート")
  })

  it("leaves quoted text alone", () => {
    expect(cleanSearchQuery('"恋★愛)" title:"[a] (b"')).toBe('"恋★愛)" title:"[a] (b"')
    expect(cleanSearchQuery("filename:'a (1).zip' x)")).toBe("filename:'a (1).zip' x")
    // An apostrophe in an ordinary term is text, not a quote.
    expect(cleanSearchQuery("girl's) x")).toBe("girl's x")
  })

  it("collapses spaces and drops a trailing backslash", () => {
    expect(cleanSearchQuery("  a   b \\")).toBe("a b")
    expect(cleanSearchQuery(")]")).toBe("")
  })
})
