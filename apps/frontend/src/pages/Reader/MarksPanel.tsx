import { useQuery } from "@tanstack/react-query"
import { useTranslation } from "react-i18next"

import { fetchJson } from "@/api/client"
import {
  useBookmarksForArchive,
  useBookmarksForTankoubon,
  useDeleteStamp,
  useRemoveBookmark,
} from "@/api/hooks"
import type { StampedPagesResponse, StampsByPageResponse } from "@/api/types"

import { QuickBookmarkBolt } from "./BookmarkGlyph"

/** A stamp plus the page it sits on, in the reader's own page numbering. */
export interface MarkStamp {
  id: string
  page: number
  content: string
}

/** One member archive's slice of a Tankoubon read, as `useTankoubonReading` numbers it. */
export interface MarkChapter {
  arcId: string
  startPage: number
  endPage: number
}

/** Every stamp of the book currently open, in reading-page order.
 *
 * The API addresses stamps per archive (`/archives/{id}/stamps` lists pages,
 * `/archives/{id}/stamps/{page}` lists the stamps on one), and a Tankoubon is addressed by global
 * page, so a Tankoubon's stamps are gathered member by member and shifted by the chapter's own
 * start page. Deliberately one query (not one per page) — the panel opens rarely, and each extra
 * hook would re-run on every bookmark change next to it. */
function useMarksStamps(
  archiveId: string | null,
  isTank: boolean,
  chapters: MarkChapter[],
) {
  return useQuery({
    queryKey: ["marks-stamps", archiveId, isTank, chapters.length],
    enabled: archiveId !== null,
    queryFn: async (): Promise<MarkStamp[]> => {
      const books: { id: string; offset: number }[] = isTank
        ? chapters.map((c) => ({ id: c.arcId, offset: c.startPage - 1 }))
        : [{ id: archiveId as string, offset: 0 }]
      const out: MarkStamp[] = []
      for (const book of books) {
        const pages = await fetchJson<StampedPagesResponse>(`/archives/${book.id}/stamps`)
        const perPage = await Promise.all(
          pages.result.map((page) =>
            fetchJson<StampsByPageResponse>(`/archives/${book.id}/stamps/${page}`).then(
              (r) => ({ page: Number(page), stamps: r.result }),
            ),
          ),
        )
        for (const entry of perPage) {
          for (const stamp of entry.stamps) {
            out.push({
              id: stamp.id,
              page: entry.page + book.offset,
              content: stamp.content,
            })
          }
        }
      }
      out.sort((a, b) => a.page - b.page)
      return out
    },
  })
}

/**
 * "Bookmarks and stamps" management, opened by `Shift+B`.
 *
 * The reader's ordinary affordances are per-page (the toolbar button, the `B` key); this is the
 * one place to see the whole book's marks at once — a reader who bookmarked six pages while
 * looking for a scene otherwise has to visit each page to get rid of them. Bookmarks are
 * renamed elsewhere (the toolbar's own rename), so rows here jump and delete; a stamp's text is
 * the stamp, so stamp rows only jump and delete too.
 */
export function MarksPanel({
  archiveId,
  isTank,
  chapters,
  onJump,
  onClose,
}: {
  archiveId: string | null
  isTank: boolean
  chapters: MarkChapter[]
  onJump: (page: number) => void
  onClose: () => void
}) {
  const { t } = useTranslation()
  const single = useBookmarksForArchive(isTank ? null : archiveId)
  const tank = useBookmarksForTankoubon(isTank ? archiveId : null)
  const bookmarks = (isTank ? tank : single).data ?? []
  const stamps = useMarksStamps(archiveId, isTank, chapters)
  const removeBookmark = useRemoveBookmark()
  const deleteStamp = useDeleteStamp()

  return (
    <>
      <div
        id="overlay-shade"
        style={{ display: "block", opacity: 0.6 }}
        onClick={onClose}
      />
      <div
        className="reader-marks-osd"
        role="dialog"
        aria-modal="true"
        aria-label={t("reader.marksPanelTitle")}
      >
        <div className="reader-marks-head">
          <span className="reader-marks-title">{t("reader.marksPanelTitle")}</span>
          <button
            type="button"
            className="reader-marks-close"
            aria-label={t("common.close")}
            onClick={onClose}
          >
            <i className="fa fa-xmark" aria-hidden="true" />
          </button>
        </div>
        <div className="reader-marks-body">
          <section className="reader-marks-section">
            <h3 className="reader-marks-heading">
              {t("reader.marksBookmarks")}
              <span className="reader-marks-count">{bookmarks.length}</span>
            </h3>
            {bookmarks.length === 0 ? (
              <p className="reader-marks-empty">{t("reader.marksEmpty")}</p>
            ) : (
              <ul className="reader-marks-list">
                {bookmarks.map((b) => (
                  <li key={b.page} className="reader-marks-row">
                    <button
                      type="button"
                      className="reader-marks-page"
                      onClick={() => onJump(b.page)}
                      title={t("reader.marksJump", { page: b.page })}
                    >
                      {b.page}
                    </button>
                    <span className="reader-marks-text">
                      {b.quick ? (
                        <span
                          className="reader-marks-quick"
                          title={t("reader.quickBookmark")}
                        >
                          <QuickBookmarkBolt set aria-hidden="true" />{" "}
                          {t("reader.quickBookmark")}
                        </span>
                      ) : null}
                      {b.name ?? <span className="reader-marks-unnamed">{t("reader.marksUnnamed")}</span>}
                    </span>
                    <button
                      type="button"
                      className="reader-marks-delete"
                      aria-label={t("reader.marksDelete")}
                      title={t("reader.marksDelete")}
                      onClick={() =>
                        archiveId &&
                        removeBookmark.mutate({ archiveId, page: b.page, quick: b.quick })
                      }
                    >
                      <i className="fa fa-trash-can" aria-hidden="true" />
                    </button>
                  </li>
                ))}
              </ul>
            )}
          </section>
          <section className="reader-marks-section">
            <h3 className="reader-marks-heading">
              {t("reader.marksStamps")}
              <span className="reader-marks-count">{stamps.data?.length ?? 0}</span>
            </h3>
            {stamps.data && stamps.data.length === 0 ? (
              <p className="reader-marks-empty">{t("reader.marksEmpty")}</p>
            ) : (
              <ul className="reader-marks-list">
                {(stamps.data ?? []).map((s) => (
                  <li key={s.id} className="reader-marks-row">
                    <button
                      type="button"
                      className="reader-marks-page"
                      onClick={() => onJump(s.page)}
                      title={t("reader.marksJump", { page: s.page })}
                    >
                      {s.page}
                    </button>
                    <span className="reader-marks-text" title={s.content}>
                      {s.content}
                    </span>
                    <button
                      type="button"
                      className="reader-marks-delete"
                      aria-label={t("reader.marksDelete")}
                      title={t("reader.marksDelete")}
                      onClick={() => deleteStamp.mutate(s.id)}
                    >
                      <i className="fa fa-trash-can" aria-hidden="true" />
                    </button>
                  </li>
                ))}
              </ul>
            )}
          </section>
        </div>
      </div>
    </>
  )
}
