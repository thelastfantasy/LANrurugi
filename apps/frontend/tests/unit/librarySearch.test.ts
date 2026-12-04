import { afterEach, describe, expect, it } from "vitest"

import { initialLibrarySearchPath } from "@/lib/librarySearch"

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
  })
})
