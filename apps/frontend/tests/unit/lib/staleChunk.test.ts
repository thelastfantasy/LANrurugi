import { afterEach, describe, expect, it, vi } from "vitest"

import { isStaleChunkError, reloadForStaleChunk } from "@/lib/staleChunk"

describe("staleChunk", () => {
  afterEach(() => {
    sessionStorage.clear()
    vi.restoreAllMocks()
  })

  it("recognises each browser's failed dynamic import", () => {
    expect(isStaleChunkError(new TypeError("error loading dynamically imported module: http://x/a.js"))).toBe(true)
    expect(isStaleChunkError(new TypeError("Failed to fetch dynamically imported module: http://x/a.js"))).toBe(true)
    expect(isStaleChunkError(new TypeError("Importing a module script failed."))).toBe(true)
    expect(isStaleChunkError(new Error("x is not defined"))).toBe(false)
  })

  it("reloads once, then leaves a repeat failure to the error page", () => {
    const reload = vi.fn()
    vi.spyOn(window, "location", "get").mockReturnValue({ ...window.location, reload })
    const error = new TypeError("Importing a module script failed.")
    expect(reloadForStaleChunk(error)).toBe(true)
    expect(reloadForStaleChunk(error)).toBe(false)
    expect(reload).toHaveBeenCalledTimes(1)
  })

  it("leaves other errors alone", () => {
    expect(reloadForStaleChunk(new Error("boom"))).toBe(false)
  })
})
