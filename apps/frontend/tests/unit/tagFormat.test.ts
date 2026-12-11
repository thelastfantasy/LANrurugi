import i18n from "i18next"
import { describe, expect, it } from "vitest"

import { formatDateTime, formatTimeZoneName, loadDateLocale } from "@/lib/dateFormat"
import {
  buildSearchToken,
  clearAutomaticTags,
  clearTagsExcept,
  formatTagValue,
  getTagSearchURL,
  isProtectedTag,
  normalizeTag,
  PROTECTED_TAG_NAMESPACES,
  sourceTagValues,
  tagValueTitle,
} from "@/lib/tagFormat"

describe("buildSearchToken", () => {
  it("leaves a single-word namespaced value unquoted, with the exact-match suffix when requested", () => {
    expect(buildSearchToken("female", "milf", true)).toBe("female:milf$")
    expect(buildSearchToken("female", "milf", false)).toBe("female:milf")
  })

  it("quotes only the value half (namespace stays outside), matching e-hentai own syntax (issue #59)", () => {
    expect(buildSearchToken("female", "huge breasts", true)).toBe('female:"huge breasts"')
    // Quoting already implies an exact match server-side — the `$` suffix would be redundant, so
    // `exact` has no separate effect once the value contains a space.
    expect(buildSearchToken("female", "huge breasts", false)).toBe('female:"huge breasts"')
  })

  // `LANRURUGI_TEST_TITLE_MULTIWORD_JA` — a real, non-synthetic multi-word Japanese archive title,
  // kept out of source per this repo's own convention (real copyrighted work titles never
  // hardcoded — see .env.example's own docs on TEST_REAL_DOWNLOAD_URL et al. for the same
  // reasoning applied elsewhere). Unset by default; this test is skipped (not failed) when it's
  // missing, since a synthetic ASCII placeholder wouldn't actually exercise the CJK-text code path
  // this test cares about.
  const multiwordJaTitle = process.env.LANRURUGI_TEST_TITLE_MULTIWORD_JA
  it.skipIf(!multiwordJaTitle)("quotes a bare (non-namespaced) multi-word value the same way", () => {
    const title = multiwordJaTitle as string
    const singleWord = title.replace(/\s+/g, "")
    expect(buildSearchToken("", singleWord, false)).toBe(singleWord)
    expect(buildSearchToken("", title, false)).toBe(`"${title}"`)
  })
})

describe("getTagSearchURL", () => {
  it("builds a plain exact-match URL for a single-word tag", () => {
    expect(getTagSearchURL("female", "milf")).toBe("/?q=female%3Amilf%24")
  })

  it("quotes a multi-word tag value instead of leaving a bare space in the query", () => {
    expect(getTagSearchURL("female", "huge breasts")).toBe("/?q=female%3A%22huge%20breasts%22")
  })

  it("leaves source tags as external links, untouched by quoting", () => {
    expect(getTagSearchURL("source", "e-hentai.org/g/123/abc")).toBe("https://e-hentai.org/g/123/abc")
  })
})

// #297: a tag copied as a search token is stored in its plain form.
describe("normalizeTag", () => {
  it("stores a namespace shorthand as the namespace it stands for", () => {
    expect(normalizeTag("f:big breasts")).toBe("female:big breasts")
    expect(normalizeTag('F:"big breasts"$')).toBe("female:big breasts")
    expect(normalizeTag("cos:misaya")).toBe("cosplayer:misaya")
    expect(normalizeTag("s:e-hentai.org/g/1/a")).toBe("source:e-hentai.org/g/1/a")
    // Only a whole shorthand namespace expands.
    expect(normalizeTag("fx:thing")).toBe("fx:thing")
  })

  it("drops the quotes and the exact-match suffix of a copied search token", () => {
    expect(normalizeTag('female:"hair buns$"')).toBe("female:hair buns")
    expect(normalizeTag('female:"cervix penetration$"')).toBe("female:cervix penetration")
    expect(normalizeTag("female:glasses$")).toBe("female:glasses")
    expect(normalizeTag('female:"big breasts"')).toBe("female:big breasts")
    expect(normalizeTag('"female:sole female$"')).toBe("female:sole female")
  })

  it("trims and lower-cases the namespace only", () => {
    expect(normalizeTag("  Female : Hair Buns  ")).toBe("female:Hair Buns")
  })

  it("keeps a quote or a dollar sign inside the value", () => {
    expect(normalizeTag('other:say "hi" twice')).toBe('other:say "hi" twice')
    expect(normalizeTag("other:$100 bill")).toBe("other:$100 bill")
  })

  it("leaves URLs and plain tags alone", () => {
    expect(normalizeTag("source:e-hentai.org/g/1/abc")).toBe("source:e-hentai.org/g/1/abc")
    expect(normalizeTag("tankoubon")).toBe("tankoubon")
  })

  it("returns nothing for an empty token", () => {
    expect(normalizeTag('female:""')).toBe("")
    expect(normalizeTag("   ")).toBe("")
  })
})

describe("clearTagsExcept", () => {
  it("keeps only the protected namespaces", () => {
    const tags = "artist:foo, female:milf, source:e-hentai.org/g/1/a, date_added:1700000000, timestamp:1600000000, bare"
    expect(clearTagsExcept(tags, PROTECTED_TAG_NAMESPACES)).toBe(
      "source:e-hentai.org/g/1/a, date_added:1700000000, timestamp:1600000000",
    )
  })

  it("returns the same string when nothing would go", () => {
    const tags = "source:x, date_added:1"
    expect(clearTagsExcept(tags, PROTECTED_TAG_NAMESPACES)).toBe(tags)
  })

  it("keeps hand-typed tags and the scanner's own namespaces when only auto tags go", () => {
    const manual = new Set(["female:milf"])
    expect(
      clearAutomaticTags("female:stockings, female:milf, source:e-hentai.org/g/1/a, date_added:1700000000", manual),
    ).toBe("female:milf, source:e-hentai.org/g/1/a, date_added:1700000000")
  })

  it("keeps the scanner's namespaces whether or not anyone marked them", () => {
    // `timestamp:` is automatic in every library that predates the marks, and still survives.
    expect(clearAutomaticTags("timestamp:1600000000, artist:foo", new Set())).toBe(
      "timestamp:1600000000",
    )
  })

  it("returns the same string when there is nothing automatic to clear", () => {
    const tags = "artist:foo, date_added:1"
    expect(clearAutomaticTags(tags, new Set(["artist:foo", "date_added:1"]))).toBe(tags)
  })

  it("drops every unmarked tag, which is what a library that predates the marks has", () => {
    expect(clearAutomaticTags("artist:foo, female:bar", new Set())).toBe("")
  })

  it("detects the scanner-owned namespaces a scrape and the eraser must leave alone", () => {
    expect(isProtectedTag("source:e-hentai.org/g/1/a")).toBe(true)
    expect(isProtectedTag("date_added:1700000000")).toBe(true)
    expect(isProtectedTag(" timestamp:1600000000")).toBe(true)
    expect(isProtectedTag("female:stockings")).toBe(false)
    // A bare tag whose text happens to start with a protected word is not that namespace.
    expect(isProtectedTag("sourcecode")).toBe(false)
  })

  it("does not keep a bare tag that merely starts with a protected word", () => {
    expect(clearTagsExcept("sourcecode, source:x", ["source"])).toBe("source:x")
  })
})

describe("sourceTagValues", () => {
  it("lists every source tag's value", () => {
    expect(sourceTagValues("artist:a, source:nhentai.net/g/1, source: e-hentai.org/g/2/b,source:")).toEqual([
      "nhentai.net/g/1",
      "e-hentai.org/g/2/b",
    ])
  })
})

describe("tagValueTitle", () => {
  it("names the zone in the interface language, in its own parentheses", async () => {
    if (!i18n.isInitialized) await i18n.init({ lng: "en", resources: {} })
    await loadDateLocale("zh")
    await i18n.changeLanguage("zh")
    try {
      expect(tagValueTitle("date_added", "1733369425", "Asia/Tokyo")).toMatch(/12:30:25（日本标准时间）$/)
    } finally {
      await i18n.changeLanguage("en")
    }
  })

  it("gives a time tag's full local time, to the second, in the configured zone", () => {
    const title = tagValueTitle("date_added", "1733369425", "Asia/Tokyo")
    // 12:30:25 in Tokyo, in the test's interface language (English): seconds, then the zone.
    expect(title).toBe("12/05/2024 12:30:25 PM (Japan Standard Time)")
  })

  it("leaves other tags and unreadable times as they are", () => {
    expect(tagValueTitle("artist", "someone", "Asia/Tokyo")).toBe("someone")
    expect(tagValueTitle("timestamp", "not a time", "Asia/Tokyo")).toBe("not a time")
  })

  it("falls back to the browser's zone, and names it, for a zone name it does not know", () => {
    const browser = Intl.DateTimeFormat().resolvedOptions().timeZone
    expect(tagValueTitle("timestamp", "1733369425", "Not/AZone")).toBe(
      `${formatDateTime(1733369425 * 1000, { timeZone: browser })} (${formatTimeZoneName(browser, 1733369425 * 1000)})`,
    )
  })
})

describe("formatTagValue withTime", () => {
  it("adds the time of day to the second, for a device that cannot hover", () => {
    expect(formatTagValue("date_added", "1733369425", "Asia/Tokyo")).toBe("12/05/2024")
    expect(formatTagValue("date_added", "1733369425", "Asia/Tokyo", true)).toBe("12/05/2024 12:30:25 PM")
    expect(formatTagValue("artist", "someone", "Asia/Tokyo", true)).toBe("someone")
  })
})
