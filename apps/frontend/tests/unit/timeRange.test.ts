import { afterEach, describe, expect, it, vi } from "vitest"

import { midnightDaysAgo } from "@/lib/timeRange"

describe("midnightDaysAgo", () => {
  afterEach(() => vi.useRealTimers())

  it("uses the given timezone's today, not the browser's", () => {
    // 2026-12-05 20:00 UTC is already 12-06 in Tokyo.
    vi.useFakeTimers({ now: Date.UTC(2026, 11, 5, 20, 0, 0) })
    expect(midnightDaysAgo(0, "Asia/Tokyo")).toBe(Date.UTC(2026, 11, 5, 15, 0, 0) / 1000)
    expect(midnightDaysAgo(0, "UTC")).toBe(Date.UTC(2026, 11, 5, 0, 0, 0) / 1000)
  })

  it("steps back whole days across a month boundary", () => {
    vi.useFakeTimers({ now: Date.UTC(2026, 11, 3, 12, 0, 0) })
    expect(midnightDaysAgo(7, "UTC")).toBe(Date.UTC(2026, 10, 26, 0, 0, 0) / 1000)
  })
})
