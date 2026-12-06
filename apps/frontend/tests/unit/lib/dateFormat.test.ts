import i18n from "i18next"
import { afterEach, beforeAll, describe, expect, it, vi } from "vitest"

import {
  formatDate,
  formatDateTime,
  formatTime,
  isToday,
  loadDateLocale,
  setDisplayTimeZone,
} from "@/lib/dateFormat"

// 2026-12-06 05:03:09 UTC = 14:03:09 in Tokyo.
const AT = Date.UTC(2026, 11, 6, 5, 3, 9)

beforeAll(async () => {
  await i18n.init({ lng: "en", resources: {} })
  await Promise.all(["zh", "zh_Hant", "ja", "de"].map(loadDateLocale))
})

afterEach(async () => {
  setDisplayTimeZone(undefined)
  vi.useRealTimers()
  await i18n.changeLanguage("en")
})

describe("dateFormat", () => {
  it("writes each interface language's own zero-padded format, in the Settings zone", async () => {
    setDisplayTimeZone("Asia/Tokyo")
    const cases: [string, string, string][] = [
      ["zh", "2026/12/06 14:03:09", "2026/12/06"],
      ["zh_Hant", "2026/12/06 14:03:09", "2026/12/06"],
      ["ja", "2026/12/06 14:03:09", "2026/12/06"],
      ["en", "12/06/2026 2:03:09 PM", "12/06/2026"],
      ["de", "06.12.2026 14:03:09", "06.12.2026"],
    ]
    for (const [language, dateTime, date] of cases) {
      await i18n.changeLanguage(language)
      expect(formatDateTime(AT), language).toBe(dateTime)
      expect(formatDate(AT), language).toBe(date)
    }
  })

  it("drops the seconds on request and formats the time alone", async () => {
    setDisplayTimeZone("Asia/Tokyo")
    await i18n.changeLanguage("zh")
    expect(formatDateTime(AT, { seconds: false })).toBe("2026/12/06 14:03")
    expect(formatTime(AT)).toBe("14:03:09")
    expect(formatTime(AT, { seconds: false })).toBe("14:03")
  })

  it("takes an explicit zone over the Settings one, and seconds-based ISO strings", async () => {
    setDisplayTimeZone("Asia/Tokyo")
    await i18n.changeLanguage("zh")
    expect(formatDateTime(AT, { timeZone: "UTC" })).toBe("2026/12/06 05:03:09")
    expect(formatDateTime("2026-12-06T05:03:09Z")).toBe("2026/12/06 14:03:09")
  })

  it("reads a zone the browser refuses in the browser's own, and leaves bad input empty", () => {
    setDisplayTimeZone("Not/AZone")
    expect(formatDateTime(AT)).toBe(formatDateTime(AT, { timeZone: undefined }))
    expect(formatDateTime("not a date")).toBe("")
  })

  it("decides 'today' in the Settings zone, not the browser's", () => {
    vi.useFakeTimers({ now: Date.UTC(2026, 11, 6, 20, 0, 0) }) // 12-07 05:00 in Tokyo
    setDisplayTimeZone("Asia/Tokyo")
    expect(isToday(Date.UTC(2026, 11, 6, 16, 0, 0))).toBe(true) // 12-07 01:00 Tokyo
    expect(isToday(Date.UTC(2026, 11, 6, 14, 0, 0))).toBe(false) // 12-06 23:00 Tokyo
  })
})
