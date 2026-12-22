import { describe, expect, it } from "vitest"

import { galleryUrlFromLocation, quickViewPath } from "@/lib/quickView"

describe("quick view address", () => {
  it("round-trips a gallery URL with its own query", () => {
    const url = "https://example.org/g/1/abc/?p=2&x=%E3%81%82#top"
    const path = quickViewPath(url)
    expect(path).toBe("/quickview/example.org/g/1/abc/%3Fp=2&x=%25E3%2581%2582%23top")
    // The reader's own `?p=` is not the gallery's.
    expect(galleryUrlFromLocation(path, "?p=5&overview=1")).toBe(url)
  })

  it("accepts what a user types", () => {
    expect(galleryUrlFromLocation("/quickview/https:/example.org/g/1/", "")).toBe("https://example.org/g/1/")
    expect(galleryUrlFromLocation("/quickview/example.org/g/1/", "?page=3")).toBe("https://example.org/g/1/?page=3")
    expect(galleryUrlFromLocation(quickViewPath("http://example.org/g/1/").replace("//", "/"), "")).toBe(
      "http://example.org/g/1/",
    )
    expect(galleryUrlFromLocation("/quickview/", "")).toBeNull()
    expect(galleryUrlFromLocation("/reader/x", "")).toBeNull()
  })
})
