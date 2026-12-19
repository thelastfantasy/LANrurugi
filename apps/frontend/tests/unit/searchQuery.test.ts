import { readFileSync } from "node:fs"
import { resolve } from "node:path"

import { describe, expect, it } from "vitest"

import { asksAboutProgress, cleanSearchQuery } from "@/lib/searchQuery"

describe("cleanSearchQuery", () => {
  it("drops the half of a bracket a pasted title slice brings along", () => {
    expect(cleanSearchQuery("フエタキシ)] ハイエルフ")).toBe("フエタキシ ハイエルフ")
    expect(cleanSearchQuery("[サークル (フエタキシ")).toBe("サークル フエタキシ")
    expect(cleanSearchQuery("【DL版】 「タイトル」")).toBe("DL版 タイトル")
  })

  it("keeps grouping, OR, negation and commas (which are term text)", () => {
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

// The server cleans the address bar's query the same way when it embeds the Library's first
// search in the page (`lanrurugi_search::clean_query`); both sides read this table.
describe("cleanSearchQuery shared cases", () => {
  const cases = JSON.parse(
    readFileSync(
      resolve(__dirname, "../../../../crates/lanrurugi-search/tests/fixtures/clean_query_cases.json"),
      "utf8",
    ),
  ) as [string, string][]
  it.each(cases)("%j", (input, expected) => {
    expect(cleanSearchQuery(input)).toBe(expected)
  })
})

describe("asksAboutProgress", () => {
  it("recognises queries about reading progress", () => {
    for (const q of ["is:completed", "IS:Reading artist:foo", "read:>=100%", "(progress:<50%)", "-is:unread"]) {
      expect(asksAboutProgress(q), q).toBe(true)
    }
  })

  it("leaves other queries alone", () => {
    for (const q of ["", "artist:foo", "is:tank", '"read:me"', "pages:>100"]) {
      expect(asksAboutProgress(q), q).toBe(false)
    }
  })
})
