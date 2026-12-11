import type { TFunction } from "i18next"
import { z } from "zod"

import tocCodes from "@/lib/toc-codes.json"

// Chapter presets are stored as language-neutral codes and translated when shown, so a preset
// follows the interface language and never collides with a typed title. The codes, which a book
// holds once, and the spellings they are recognised by live in `toc-codes.json`, which the server
// reads too.

/** How many chapters the quick-add menu lists. Any chapter number is valid; typing "第 25 章" in
 *  the title prompt stores the same code (`tocIdentifierFromTitle`). */
export const TOC_CHAPTER_COUNT = 20

/** How many of each other numbered preset (描き下ろし, おまけ) the quick-add menu lists; the title
 *  prompt takes any number. */
export const TOC_NUMBERED_COUNT = 9

export const TOC_IDENTIFIER_TABLE_OF_CONTENTS = "toc"

const MAX_NUMBER: number = tocCodes.max_number

/** Spellings grouped by the language they come from. All of them are matched regardless of the
 *  interface language, so a Japanese chapter title is still recognised under a Chinese UI. */
type Aliases = Partial<Record<string, string[]>>

const flatten = (aliases: Aliases): string[] => Object.values(aliases).flatMap((words) => words ?? [])

/** Unnumbered presets by code. */
const PLAIN: Record<string, { key: string; aliases: string[] }> = Object.fromEntries(
  tocCodes.plain.map(({ code, key, aliases }) => [code, { key, aliases: flatten(aliases) }]),
)

/** `第{n}章` as a pattern over a typed title: the number captured, spacing around it optional. */
function aliasPattern(alias: string): RegExp {
  const [before, after] = alias.split("{n}").map((part) => part.trim().replace(/[.*+?^${}()|[\]\\]/g, "\\$&"))
  return new RegExp(`^${before}\\s*([0-9]{1,4})\\s*${after}$`, "i")
}

/** Numbered presets by kind: `<prefix><n>`, shown through `key` with `{{n}}`. */
export const NUMBERED_TOC_KINDS = Object.fromEntries(
  tocCodes.numbered.map(({ kind, prefix, key, aliases }) => [
    kind,
    { prefix, key, patterns: flatten(aliases).map(aliasPattern) },
  ]),
) as Record<NumberedTocKind, { prefix: string; key: string; patterns: RegExp[] }>

export type NumberedTocKind = "chapter" | "kakioroshi" | "omake" | "characters"

export function numberedTocIdentifier(kind: NumberedTocKind, n: number): string {
  return `${NUMBERED_TOC_KINDS[kind].prefix}${n}`
}

export function tocChapterIdentifier(n: number): string {
  return numberedTocIdentifier("chapter", n)
}

/** The kind and number of a numbered code, or `null`. */
function numbered(identifier: string): { kind: NumberedTocKind; n: number } | null {
  const lower = identifier.trim().toLowerCase()
  for (const kind of Object.keys(NUMBERED_TOC_KINDS) as NumberedTocKind[]) {
    const match = new RegExp(`^${NUMBERED_TOC_KINDS[kind].prefix}([1-9][0-9]{0,3})$`).exec(lower)
    if (match && Number(match[1]) <= MAX_NUMBER) return { kind, n: Number(match[1]) }
  }
  return null
}

export function isReservedTocIdentifier(value: string): boolean {
  const lower = value.trim().toLowerCase()
  return Object.hasOwn(PLAIN, lower) || numbered(lower) !== null
}

/** A typed title as the code it names — a preset's label in any language it was ever shown in, or
 *  a numbered one ("第3章", "描き下ろし 2") — so it is translated and recognised everywhere; `null`
 *  for any other title, which is stored as typed. */
export function tocIdentifierFromTitle(title: string, t: TFunction): string | null {
  const trimmed = title.trim()
  const lower = trimmed.toLowerCase()
  for (const [code, { key, aliases }] of Object.entries(PLAIN)) {
    const own = (t(key) ?? "").trim().toLowerCase()
    if (lower === code || lower === own || aliases.some((alias) => alias.toLowerCase() === lower)) return code
  }
  for (const kind of Object.keys(NUMBERED_TOC_KINDS) as NumberedTocKind[]) {
    for (const pattern of NUMBERED_TOC_KINDS[kind].patterns) {
      const n = Number(pattern.exec(trimmed)?.[1] ?? 0)
      if (n >= 1 && n <= MAX_NUMBER) return numberedTocIdentifier(kind, n)
    }
  }
  return null
}

export function displayTocName(name: string, t: TFunction): string {
  const lower = name.trim().toLowerCase()
  if (Object.hasOwn(PLAIN, lower)) return t(PLAIN[lower].key) ?? name
  const found = numbered(lower)
  if (found) return t(NUMBERED_TOC_KINDS[found.kind].key, { n: found.n }) ?? name
  return name
}

// Blocks a hand-typed title from colliding with a reserved preset identifier.
export const tocTitleSchema = z
  .string()
  .trim()
  .min(1)
  .refine((value) => !isReservedTocIdentifier(value), {
    message: "reserved-toc-identifier",
  })
