import { useQueries, useQuery, useQueryClient } from "@tanstack/react-query"
import { useMemo } from "react"

import { fetchJson } from "@/api/client"
import { useTankoubonFull } from "@/api/hooks"
import type {
  ArchiveFilesResponse,
  ArchiveMetadata,
  ArchivePage,
  PatchSource,
  TocEntry,
} from "@/api/types"

export interface TankoubonChapter {
  arcId: string
  title: string
  /** Global page numbers, not this archive's local ones. */
  startPage: number
  endPage: number
}

/** A member whose pages could not be listed (corrupt, deleted, or no longer readable). */
export interface TankoubonUnreadableChapter {
  arcId: string
  title: string
  error: unknown
}

/** A member whose `.patch.zip` could not be read: the member still reads, minus the patched pages. */
export interface TankoubonDamagedPatch {
  arcId: string
  title: string
  sources: PatchSource[]
}

/** How long a member's page list from the batch counts as fresh: long enough that mounting the
 *  per-member queries right after the batch does not refetch every one of them. */
const MEMBER_PAGES_FRESH_MS = 5 * 60_000

/** One member in `GET /tankoubons/{id}/files`: its `/files` answer, or why there is none. */
interface TankoubonMemberFiles {
  id: string
  job?: number
  pages?: ArchiveFilesResponse["pages"]
  patch_damage?: ArchiveFilesResponse["patch_damage"]
  status?: number
}

/** Reads a Tankoubon as one concatenated book by splicing member archives' pages in order. */
export function useTankoubonReading(tankId: string | null) {
  const full = useTankoubonFull(tankId)

  // Keep the member list/query options stable so `useQueries` (and therefore the reader's
  // `pages.data` identity) does not get a brand-new object on every React render. A stable
  // `pages.data` is important for the reader's debounced prefetch effect: otherwise every
  // re-render (dimensions arriving, file sizes arriving, etc.) resets the 300ms prefetch timer.
  const members = useMemo(
    () => full.data?.result.full_data ?? [],
    [full.data],
  )
  // Read separately from `full.data`, which is replaced on every progress save: keyed on the whole
  // response, the spliced page list became a new array per page turn, and the infinite-scroll
  // effect that depends on it remounted and dropped a jump's pending load-window update.
  const chapterNames = full.data?.result.chapter_names
  const memberIds = useMemo(() => members.map((m) => m.arcid), [members])
  // Every member's page list in one request, written into each member's own `archive-pages` entry:
  // asking each member separately made a long tankoubon a hundred-odd requests before page one.
  // The per-member queries below then start from that data and only refetch a member whose entry
  // is invalidated on its own (a patch, a replacement).
  const queryClient = useQueryClient()
  const batch = useQuery({
    queryKey: ["tankoubon-files", tankId, memberIds.join(",")],
    queryFn: async () => {
      const result = await fetchJson<{ members: TankoubonMemberFiles[] }>(`/tankoubons/${tankId}/files`)
      for (const member of result.members) {
        if (member.pages) {
          queryClient.setQueryData<ArchiveFilesResponse>(["archive-pages", member.id], {
            job: member.job ?? 0,
            pages: member.pages,
            patch_damage: member.patch_damage,
          })
        }
      }
      return true
    },
    enabled: tankId !== null && memberIds.length > 0,
    staleTime: Infinity,
    retry: false,
  })
  // A failed batch (an older server) falls back to asking each member, as before.
  const batchSettled = batch.isSuccess || batch.isError
  const queryOptions = useMemo(
    () => memberIds.map((id) => ({
      queryKey: ["archive-pages", id],
      queryFn: () => fetchJson<ArchiveFilesResponse>(`/archives/${id}/files`),
      enabled: tankId !== null && batchSettled,
      staleTime: MEMBER_PAGES_FRESH_MS,
    })),
    [memberIds, tankId, batchSettled],
  )

  // Use `combine` so `useQueries` returns one stable combined object. Without combine it returns a
  // brand-new array on every render even when the underlying query results are unchanged; that
  // instability would make the derived `pages`/`pages.data` change on every reader re-render and
  // reset the debounced prefetch timer just from dimensions/file-sizes arriving.
  const pageQueries = useQueries({
    queries: queryOptions,
    combine: (results) => ({
      data: results.map((q) => q.data),
      errors: results.map((q) => q.error),
      someLoading: results.some((q) => q.isLoading),
    }),
  })

  // A member that cannot be listed (a corrupt archive, one deleted while it was in the tankoubon)
  // must not take the whole book down with it: the rest of the book is still readable, so the
  // failing chapters are skipped and reported instead. Only when *every* member fails is this a
  // failure of the tankoubon itself.
  const failedMembers = members.filter((_, i) => pageQueries.errors[i])
  const isLoading = full.isLoading || (memberIds.length > 0 && !batchSettled) || pageQueries.someLoading
  const isError =
    full.isError || (members.length > 0 && failedMembers.length === members.length)
  const error = full.error ?? pageQueries.errors.find((e) => e)

  const { chapters, pages, toc, unreadableChapters, damagedPatches } = useMemo(() => {
    const chapters: TankoubonChapter[] = []
    const pages: ArchivePage[] = []
    const unreadableChapters: TankoubonUnreadableChapter[] = []
    const damagedPatches: TankoubonDamagedPatch[] = []
    let toc: TocEntry[] = []

    if (!isLoading && !isError) {
      const nameById = new Map((chapterNames ?? []).map((c) => [c.id, c.name]))
      let offset = 0
      members.forEach((member, i) => {
        const displayTitle = nameById.get(member.arcid) || member.title
        const damage = pageQueries.data[i]?.patch_damage
        if (damage) {
          damagedPatches.push({
            arcId: member.arcid,
            title: displayTitle,
            sources: damage.sources,
          })
        }
        const memberPages = pageQueries.data[i]?.pages ?? []
        if (memberPages.length === 0) {
          if (pageQueries.errors[i]) {
            unreadableChapters.push({
              arcId: member.arcid,
              title: displayTitle,
              error: pageQueries.errors[i],
            })
          }
          return
        }
        const startPage = offset + 1
        const endPage = offset + memberPages.length
        chapters.push({ arcId: member.arcid, title: displayTitle, startPage, endPage })
        pages.push(...memberPages)
        toc.push({ name: displayTitle, page: startPage, synthetic: true })
        for (const entry of member.toc) {
          toc.push({ name: entry.name, page: startPage + entry.page - 1 })
        }
        offset = endPage
      })
    }

    return { chapters, pages, toc, unreadableChapters, damagedPatches }
  }, [chapterNames, pageQueries, members, isLoading, isError])

  /** Maps a global page to its member archive + local page, or `null` if out of range. */
  function getArchiveForPage(globalPage: number): { arcId: string; localPage: number } | null {
    const chapter = chapters.find((c) => globalPage >= c.startPage && globalPage <= c.endPage)
    if (!chapter) return null
    return { arcId: chapter.arcId, localPage: globalPage - chapter.startPage + 1 }
  }

  const tank = full.data?.result
  const metadataData = useMemo<ArchiveMetadata | undefined>(() => {
    if (!tank || isLoading || isError) return undefined
    return {
      arcid: tank.id,
      title: tank.name,
      filename: "",
      tags: tank.tags,
      summary: tank.summary,
      isnew: false,
      extension: ".tank",
      progress: tank.progress,
      pagecount: pages.length,
      lastreadtime: 0,
      size: members.reduce((sum, m) => sum + m.size, 0),
      toc,
      archive_count: members.length,
    }
  }, [tank, isLoading, isError, pages.length, toc, members])

  const pagesData = useMemo<ArchiveFilesResponse | undefined>(
    () => (!isLoading && !isError ? { job: 0, pages } : undefined),
    [isLoading, isError, pages],
  )

  const metadata: { isLoading: boolean; isError: boolean; error: unknown; data: ArchiveMetadata | undefined } = {
    isLoading,
    isError,
    error,
    data: metadataData,
  }

  const pagesResult: { isLoading: boolean; isError: boolean; error: unknown; data: ArchiveFilesResponse | undefined } = {
    isLoading,
    isError,
    error,
    data: pagesData,
  }

  return {
    metadata,
    pages: pagesResult,
    chapters,
    unreadableChapters,
    damagedPatches,
    getArchiveForPage,
  }
}
