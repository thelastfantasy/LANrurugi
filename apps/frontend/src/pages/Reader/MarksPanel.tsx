import { useQuery } from "@tanstack/react-query"
import { useState } from "react"
import { useTranslation } from "react-i18next"

import { fetchJson } from "@/api/client"
import {
  useBookmarksForArchive,
  useBookmarksForTankoubon,
  useDeleteStamp,
  useRemoveBookmark,
  useSetBookmarkName,
} from "@/api/hooks"
import type { StampedPagesResponse, StampsByPageResponse } from "@/api/types"
import { Tooltip } from "@/components/common-ui/Display"
import { Z_OVERLAY_ABOVE_TOASTS } from "@/theme"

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
  const setName = useSetBookmarkName()
  // Inline rename: the row swaps its text for a field, so the panel owns no second overlay and
  // nothing has to fight its z-index. Quick bookmarks have no name, so they never enter this.
  const [editing, setEditing] = useState<{ page: number; quick: boolean; draft: string } | null>(
    null,
  )

  function saveEdit() {
    if (!editing || !archiveId) return
    const trimmed = editing.draft.trim()
    setName.mutate(
      {
        archiveId,
        page: editing.page,
        name: trimmed.length > 0 ? trimmed : null,
        quick: editing.quick,
      },
      { onSuccess: () => setEditing(null) },
    )
  }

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
                {bookmarks.map((b) => {
                  const isEditing =
                    editing !== null && editing.page === b.page && editing.quick === b.quick
                  return (
                  <li key={`${b.page}:${b.quick}`} className="reader-marks-row">
                    <button
                      type="button"
                      className="reader-marks-page"
                      onClick={() => onJump(b.page)}
                      title={t("reader.marksJump", { page: b.page })}
                    >
                      {b.page}
                    </button>
                    {isEditing ? (
                      <span className="reader-marks-text">
                        <input
                          className="reader-marks-edit-input"
                          value={editing.draft}
                          autoFocus
                          maxLength={200}
                          placeholder={t("bookmarks.namePlaceholder", { max: 200 }) ?? undefined}
                          aria-label={t("reader.marksEdit") ?? undefined}
                          onChange={(e) =>
                            setEditing((prev) =>
                              prev ? { ...prev, draft: e.target.value } : prev,
                            )
                          }
                          onKeyDown={(e) => {
                            e.stopPropagation()
                            if (e.key === "Enter") {
                              e.preventDefault()
                              saveEdit()
                            } else if (e.key === "Escape") {
                              e.preventDefault()
                              setEditing(null)
                            }
                          }}
                        />
                        <button
                          type="button"
                          className="reader-marks-edit"
                          aria-label={t("Save")}
                          title={t("Save")}
                          onClick={saveEdit}
                        >
                          <i className="fa fa-check" aria-hidden="true" />
                        </button>
                        <button
                          type="button"
                          className="reader-marks-edit"
                          aria-label={t("common.cancel")}
                          title={t("common.cancel")}
                          onClick={() => setEditing(null)}
                        >
                          <i className="fa fa-xmark" aria-hidden="true" />
                        </button>
                      </span>
                    ) : (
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
                        {b.name ? (
                          // Long names are clipped by the row; the bubble sits above the OSD panel.
                          <Tooltip
                            label={b.name}
                            dark
                            maxWidth={420}
                            zIndex={Z_OVERLAY_ABOVE_TOASTS}
                            wrapperStyle={{ minWidth: 0, display: "inline-flex" }}
                          >
                            <span className="reader-marks-name">{b.name}</span>
                          </Tooltip>
                        ) : null}
                      </span>
                    )}
                    {isEditing ? null : b.quick ? null : (
                      <button
                        type="button"
                        className="reader-marks-edit"
                        aria-label={t("reader.marksEdit")}
                        title={t("reader.marksEdit")}
                        onClick={() =>
                          setEditing({ page: b.page, quick: b.quick, draft: b.name ?? "" })
                        }
                      >
                        <i className="fa fa-pen" aria-hidden="true" />
                      </button>
                    )}
                    {isEditing ? null : (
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
                    )}
                  </li>
                  )
                })}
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
                    <span className="reader-marks-text">
                      <Tooltip
                        label={s.content}
                        dark
                        maxWidth={420}
                        zIndex={Z_OVERLAY_ABOVE_TOASTS}
                        wrapperStyle={{ minWidth: 0, display: "inline-flex" }}
                      >
                        <span className="reader-marks-name">{s.content}</span>
                      </Tooltip>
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
