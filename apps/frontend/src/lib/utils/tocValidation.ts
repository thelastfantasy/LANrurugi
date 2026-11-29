import type { TFunction } from "i18next"
import { z } from "zod"

// Identifiers must stay unique per archive so the backend can dedup (`add_toc_entry`).
/** How many chapters the quick-add menu lists. Any chapter number is valid; typing "第 25 章" in
 *  the title prompt stores the same identifier (`chapterIdentifierFromTitle`). */
export const TOC_CHAPTER_COUNT = 20

export const TOC_IDENTIFIER_TABLE_OF_CONTENTS = "toc"

export function tocChapterIdentifier(n: number): string {
  return `c${n}`
}

/** The chapter number of a `c<n>` identifier, or `null`. */
function chapterNumber(identifier: string): number | null {
  const match = /^c([1-9][0-9]{0,3})$/.exec(identifier.trim().toLowerCase())
  return match ? Number(match[1]) : null
}

export function isReservedTocIdentifier(value: string): boolean {
  const lower = value.trim().toLowerCase()
  return lower === TOC_IDENTIFIER_TABLE_OF_CONTENTS || chapterNumber(lower) !== null
}

/** A typed chapter title — "第3章", "第 3 章", "Chapter 3" — as the identifier the quick-add menu
 *  stores for it, so it shows translated and reads as a chapter everywhere; `null` for any other
 *  title. */
export function chapterIdentifierFromTitle(title: string): string | null {
  const match = /^(?:第\s*([0-9]{1,4})\s*章|chapter\s*([0-9]{1,4}))$/i.exec(title.trim())
  const n = match ? Number(match[1] ?? match[2]) : 0
  return n >= 1 ? tocChapterIdentifier(n) : null
}

export function displayTocName(name: string, t: TFunction): string {
  const lower = name.trim().toLowerCase()
  // Reserved identifiers are stored language-neutrally and translated here — the semantic keys
  // below are the same ones the quick-add menu offers, so both ends agree. (The literal English
  // source sentences this used to pass never existed in any locale, so a quick-added chapter
  // showed "Chapter {{n}}" verbatim.)
  if (lower === TOC_IDENTIFIER_TABLE_OF_CONTENTS) return t("reader.tableOfContents") ?? "Table of Contents"
  const n = chapterNumber(lower)
  if (n !== null) return t("reader.chapterN", { n }) ?? `Chapter ${n}`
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
