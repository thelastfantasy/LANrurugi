import { describe, expect, it } from "vitest"

import { chapterIdentifierFromTitle, displayTocName, isReservedTocIdentifier } from "@/lib/utils/tocValidation"

const t = ((key: string, options?: { n?: number }) =>
  key === "reader.chapterN" ? `第 ${options?.n} 章` : key) as unknown as Parameters<typeof displayTocName>[1]

describe("chapter identifiers", () => {
  it("turns a typed chapter title into the quick-add identifier, past the menu's 20", () => {
    expect(chapterIdentifierFromTitle("第3章")).toBe("c3")
    expect(chapterIdentifierFromTitle(" 第 25 章 ")).toBe("c25")
    expect(chapterIdentifierFromTitle("Chapter 120")).toBe("c120")
    expect(chapterIdentifierFromTitle("第3话")).toBeNull()
    expect(chapterIdentifierFromTitle("第0章")).toBeNull()
    expect(chapterIdentifierFromTitle("第三章")).toBeNull()
    expect(chapterIdentifierFromTitle("第3章 后记")).toBeNull()
  })

  it("displays and reserves any chapter number, not only the menu's", () => {
    expect(displayTocName("c25", t)).toBe("第 25 章")
    expect(displayTocName("c0", t)).toBe("c0")
    expect(isReservedTocIdentifier("C25")).toBe(true)
    expect(isReservedTocIdentifier("c0")).toBe(false)
    expect(isReservedTocIdentifier("cover")).toBe(false)
  })
})
