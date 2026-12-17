import type { DuplicatePageGroup } from "@/api/types"

/** The page that survives after removing duplicate pages in one archive: a removed duplicate maps
 * to its group's kept page, and every page shifts down by the removed pages before it. */
export function mapDuplicatePageAfterRemoval(
  page: number,
  groups: readonly DuplicatePageGroup[],
  removedPages: readonly number[],
): number {
  const removed = new Set(removedPages)
  let target = page
  if (removed.has(page)) {
    const group = groups.find(
      (entry) =>
        entry.keep.page === page || entry.duplicates.some((duplicate) => duplicate.page === page),
    )
    if (group) {
      const pages = [group.keep.page, ...group.duplicates.map((duplicate) => duplicate.page)]
      target = pages.find((candidate) => !removed.has(candidate)) ?? group.keep.page
    }
  }
  const removedBefore = removedPages.filter((removedPage) => removedPage > 0 && removedPage < target).length
  return Math.max(1, target - removedBefore)
}

export interface PageRange {
  startPage: number
  endPage: number
}

/** Maps a global Tankoubon page after one member is replaced by a shorter archive. Pages before
 * the member keep their numbers, pages inside it follow the duplicate mapping, and pages after it
 * shift by the number of pages the member lost. */
export function mapTankPageAfterDuplicateRemoval(
  currentPage: number,
  chapter: PageRange | null,
  groups: readonly DuplicatePageGroup[],
  removedPages: readonly number[],
  newPageCount: number,
): number {
  if (!chapter) return currentPage
  const { startPage, endPage } = chapter
  if (currentPage < startPage) return currentPage
  if (currentPage > endPage) {
    // `removedPages` and `groups` use the member's local page numbers; the member itself sits at
    // `[startPage, endPage]` in the Tankoubon's global page list.
    return Math.max(1, currentPage - removedPages.length)
  }
  const localPage = currentPage - startPage + 1
  const mappedLocal = mapDuplicatePageAfterRemoval(localPage, groups, removedPages)
  return startPage + Math.min(Math.max(1, mappedLocal), Math.max(1, newPageCount)) - 1
}


export interface TankDuplicateReplacement {
  oldArchiveId: string
  groups: readonly DuplicatePageGroup[]
  removedPages: readonly number[]
  newPageCount: number
}

export interface TankChapterRange {
  arcId: string
  startPage: number
  endPage: number
}

/** Maps a global Tankoubon page after any number of member archives were replaced together.
 * Old chapters are walked in order while accumulating the new page counts, so a batch that
 * shortens several earlier members still lands on the right surviving page. */
export function mapTankPageAfterDuplicateBatch(
  currentPage: number,
  chapters: readonly TankChapterRange[],
  replacements: readonly TankDuplicateReplacement[],
): number {
  const byId = new Map(replacements.map((entry) => [entry.oldArchiveId, entry]))
  let newOffset = 0
  for (const chapter of chapters) {
    const replacement = byId.get(chapter.arcId)
    const oldLength = Math.max(1, chapter.endPage - chapter.startPage + 1)
    const newLength = replacement ? Math.max(1, replacement.newPageCount) : oldLength
    const oldOffset = chapter.startPage - 1
    if (currentPage < chapter.startPage) {
      return Math.max(1, newOffset + (currentPage - oldOffset))
    }
    if (currentPage <= chapter.endPage) {
      if (!replacement) {
        return newOffset + (currentPage - chapter.startPage + 1)
      }
      const localPage = currentPage - chapter.startPage + 1
      const mappedLocal = mapDuplicatePageAfterRemoval(
        localPage,
        replacement.groups,
        replacement.removedPages,
      )
      return newOffset + Math.min(Math.max(1, mappedLocal), newLength)
    }
    newOffset += newLength
  }
  const oldTotal = chapters.length > 0 ? chapters[chapters.length - 1].endPage : 0
  return Math.max(1, newOffset + (currentPage - oldTotal))
}
