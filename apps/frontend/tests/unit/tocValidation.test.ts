import type { TFunction } from "i18next"
import { describe, expect, it } from "vitest"

import en from "@/i18n/locales/en.json"
import ja from "@/i18n/locales/ja.json"
import zh from "@/i18n/locales/zh.json"
import zhHant from "@/i18n/locales/zh_Hant.json"
import tocTable from "@/lib/toc-codes.json"
import { displayTocName, isReservedTocIdentifier, tocIdentifierFromTitle } from "@/lib/utils/tocValidation"

const labels: Record<string, string> = {
  "reader.cover": "封面",
  "reader.afterword": "作者留言",
  "reader.characters": "人物介绍",
}
const t = ((key: string, options?: { n?: number }) => {
  if (key === "reader.chapterN") return `第 ${options?.n} 章`
  if (key === "reader.kakioroshiN") return `新绘 ${options?.n}`
  if (key === "reader.omakeN") return `附赠 ${options?.n}`
  if (key === "reader.charactersN") return `人物介绍 ${options?.n}`
  return labels[key] ?? key
}) as unknown as Parameters<typeof displayTocName>[1]

describe("chapter identifiers", () => {
  it("turns a typed chapter title into the quick-add identifier, past the menu's 20", () => {
    expect(tocIdentifierFromTitle("第3章", t)).toBe("c3")
    expect(tocIdentifierFromTitle(" 第 25 章 ", t)).toBe("c25")
    expect(tocIdentifierFromTitle("Chapter 120", t)).toBe("c120")
    expect(tocIdentifierFromTitle("第3话", t)).toBeNull()
    expect(tocIdentifierFromTitle("第0章", t)).toBeNull()
    expect(tocIdentifierFromTitle("第三章", t)).toBeNull()
    expect(tocIdentifierFromTitle("第3章 后记", t)).toBeNull()
  })

  it("reads numbered character intros, keeping the plain label as the legacy code", () => {
    expect(tocIdentifierFromTitle("人物介绍2", t)).toBe("characters2")
    expect(tocIdentifierFromTitle(" 人物介绍 3 ", t)).toBe("characters3")
    expect(tocIdentifierFromTitle("登場人物紹介4", t)).toBe("characters4")
    expect(tocIdentifierFromTitle("Characters 12", t)).toBe("characters12")
    expect(tocIdentifierFromTitle("人物介绍", t)).toBe("characters")
  })

  it("reads numbered 描き下ろし and おまけ past the menu's 9", () => {
    expect(tocIdentifierFromTitle("描き下ろし 12", t)).toBe("kakioroshi12")
    expect(tocIdentifierFromTitle("書き下ろし3", t)).toBe("kakioroshi3")
    expect(tocIdentifierFromTitle("おまけ2", t)).toBe("omake2")
    expect(tocIdentifierFromTitle("附赠 5", t)).toBe("omake5")
    expect(tocIdentifierFromTitle("おまけ", t)).toBeNull()
  })

  it("reads a preset's label in any language as its code", () => {
    expect(tocIdentifierFromTitle("表紙", t)).toBe("cover")
    expect(tocIdentifierFromTitle("封面", t)).toBe("cover")
    expect(tocIdentifierFromTitle("あと書き", t)).toBe("afterword")
    expect(tocIdentifierFromTitle("奥付", t)).toBe("colophon")
    expect(tocIdentifierFromTitle("封面介绍", t)).toBeNull()
  })

  it("displays and reserves the codes", () => {
    expect(displayTocName("c25", t)).toBe("第 25 章")
    expect(displayTocName("kakioroshi3", t)).toBe("新绘 3")
    expect(displayTocName("omake1", t)).toBe("附赠 1")
    expect(displayTocName("characters2", t)).toBe("人物介绍 2")
    expect(displayTocName("characters", t)).toBe("人物介绍")
    expect(displayTocName("cover", t)).toBe("封面")
    expect(displayTocName("c0", t)).toBe("c0")
    expect(isReservedTocIdentifier("C25")).toBe(true)
    expect(isReservedTocIdentifier("cover")).toBe(true)
    expect(isReservedTocIdentifier("omake")).toBe(true)
    expect(isReservedTocIdentifier("characters2")).toBe(true)
    expect(isReservedTocIdentifier("c0")).toBe(false)
    expect(isReservedTocIdentifier("constructor")).toBe(false)
  })
})

describe("aliases from toc-codes.json", () => {
  const t = ((key: string) => key) as unknown as TFunction
  it("reads a numbered title with or without spacing, up to the shared maximum", () => {
    expect(tocIdentifierFromTitle("第 25 章", t)).toBe("c25")
    expect(tocIdentifierFromTitle("おまけ3", t)).toBe("omake3")
    expect(tocIdentifierFromTitle("Newly Drawn 2", t)).toBe("kakioroshi2")
    expect(tocIdentifierFromTitle("第0章", t)).toBeNull()
    expect(isReservedTocIdentifier("c9999")).toBe(true)
    expect(isReservedTocIdentifier("c10000")).toBe(false)
  })
})

describe("toc-codes.json completeness", () => {
  const table = tocTable as {
    plain: { key: string }[]
    numbered: { key: string }[]
  }
  const locales = ["en", "zh", "ja", "zh_Hant"] as const
  const loaded: Record<(typeof locales)[number], Record<string, string>> = {
    en, zh, ja, zh_Hant: zhHant,
  }

  it("has every key the menu shows, in all four complete languages", () => {
    for (const entry of [...table.plain, ...table.numbered]) {
      for (const language of locales) {
        expect(loaded[language][entry.key], `${language}: ${entry.key}`).toBeTruthy()
      }
    }
  })

  it("groups aliases by language so a typed title still matches a title from another language", () => {
    for (const entry of table.plain) {
      const aliases = (entry as unknown as { code: string; aliases: Record<string, string[]> }).aliases
      expect(Object.keys(aliases).length, entry.key).toBeGreaterThan(0)
      for (const words of Object.values(aliases)) expect(words.length).toBeGreaterThan(0)
    }
  })
})
