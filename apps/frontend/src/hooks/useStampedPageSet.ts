import { useStampedPages, useStampedPagesForArchives } from "@/api/hooks"
import type { TankoubonChapter } from "@/hooks/useTankoubonReading"

/** The stamped pages of an archive, or of a Tankoubon merged across its members and converted to
 *  global page numbers, as strings (the form the stamps endpoint lists them in). */
export function useStampedPageSet(archiveId: string | null, tankChapters: TankoubonChapter[] | null): Set<string> {
  const single = useStampedPages(tankChapters ? null : archiveId)
  const members = useStampedPagesForArchives(
    tankChapters ? archiveId : null,
    tankChapters ? tankChapters.map((c) => c.arcId) : [],
  )
  if (!tankChapters) return new Set(single.data?.result ?? [])
  return new Set(
    tankChapters.flatMap((chapter, i) =>
      (members[i]?.data?.result ?? []).map((localPage) => String(chapter.startPage + Number(localPage) - 1)),
    ),
  )
}
