import { afterEach, describe, expect, it } from "vitest"

import {
  initialLibrarySearchPath,
  layoutOverrideFrom,
  writeLayoutOverride,
} from "@/lib/librarySearch"

/** Same cases as `crates/lanrurugi-server/src/initial_search.rs`'s
 *  `builds_the_same_path_as_the_frontend`: the server's copy must produce these byte for byte. */
function withStorage(entries: Record<string, string>) {
  localStorage.clear()
  for (const [key, value] of Object.entries(entries)) localStorage.setItem(key, value)
}

describe("initialLibrarySearchPath", () => {
  afterEach(() => localStorage.clear())

  it("matches the server's paths", () => {
    withStorage({})
    expect(initialLibrarySearchPath("")).toBe("/search?sortby=date_added&order=desc&start=0")
    expect(
      initialLibrarySearchPath(
        "?q=%E3%83%95%E3%82%A8%E3%82%BF%E3%82%AD%E3%82%B7)%5D%20%E3%83%8F%E3%82%A4",
      ),
    ).toBe(
      "/search?filter=%E3%83%95%E3%82%A8%E3%82%BF%E3%82%AD%E3%82%B7+%E3%83%8F%E3%82%A4&sortby=date_added&order=desc&start=0",
    )
    withStorage({ indexSort: "title", indexOrder: "asc", hidecompleted: "true", grouptanks: "false" })
    expect(initialLibrarySearchPath("?q=a&sort=relevance&sortdir=desc&p=3&c=SOURCE_ONLY")).toBe(
      "/search?filter=a+has%3Asource&sortby=relevance&order=asc&start=200&hidecompleted=true&groupby_tanks=false",
    )
    withStorage({ indexSort: "artist", indexOrder: "asc" })
    expect(initialLibrarySearchPath("?c=SET_1&p=0")).toBe(
      "/search?category=SET_1&sortby=artist&order=asc&start=0",
    )
    withStorage({})
    expect(initialLibrarySearchPath("?c=TANKOUBON_ONLY")).toBe(
      "/search?sortby=date_added&order=desc&start=0&tankonly=true",
    )
    expect(initialLibrarySearchPath("?c=DUPLICATE_ONLY")).toBe(
      "/search?filter=has%3Aduplicate-pages&sortby=date_added&order=desc&start=0",
    )
    // A saved search's pinned layout travels in the address bar and wins over the cache for that
    // view only.
    withStorage({ hidecompleted: "false", grouptanks: "true" })
    expect(initialLibrarySearchPath("?hide_read=1&group_tanks=0")).toBe(
      "/search?sortby=date_added&order=desc&start=0&hidecompleted=true&groupby_tanks=false",
    )
  })

  it("reads and rewrites a saved search's pinned layout in the address bar", () => {
    const params = new URLSearchParams(
      "q=a&mode=compact&columns=3&crop=0&hide_read=1&group_tanks=0&sort=title",
    )
    expect(layoutOverrideFrom(params)).toEqual({
      mode: "compact",
      columns: 3,
      crop: false,
      hide_read: true,
      group_tanks: false,
    })
    // Invalid values are ignored, not treated as a pin.
    expect(layoutOverrideFrom(new URLSearchParams("mode=bogus&columns=0&crop=yes"))).toEqual({})
    writeLayoutOverride(params, { hide_read: false })
    expect(params.toString()).toBe("q=a&sort=title&hide_read=0")
    writeLayoutOverride(params, null)
    expect(params.toString()).toBe("q=a&sort=title")
  })
})
