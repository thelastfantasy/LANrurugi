import type { MouseEvent as ReactMouseEvent, ReactNode } from "react"
import { useCallback, useEffect, useRef, useState } from "react"
import { useTranslation } from "react-i18next"

import { useDeleteDuplicatePages, useDuplicatePages } from "@/api/hooks"
import type {
  ArchiveDuplicatePagesReport,
  DuplicatePageInfo,
} from "@/api/types"
import { Disclosure, Modal } from "@/components/common-ui/Display"
import { Checkbox } from "@/components/common-ui/Form"
import { confirmDialog } from "@/dialog"
import { formatBytes } from "@/lib/formatBytes"
import { routes } from "@/lib/routes"
import { isTankoubonId } from "@/lib/utils/isTankoubonId"
import { toast } from "@/toast"

function pageThumbnailSrc(archiveId: string, page: number): string {
  return `/api/archives/${encodeURIComponent(archiveId)}/thumbnail?page=${page}`
}

function DuplicatePageCard({
  archiveId,
  page,
  kind,
  selected,
  onToggle,
}: {
  archiveId: string
  page: DuplicatePageInfo
  kind: "keep" | "remove"
  selected?: boolean
  onToggle?: () => void
}) {
  const { t } = useTranslation()
  const selectable = kind === "remove" && onToggle !== undefined
  function handleCardClick(event: ReactMouseEvent<HTMLElement>) {
    // The checkbox has its own click/keyboard handling; don't toggle twice for the same click.
    if ((event.target as HTMLElement).closest('[role="checkbox"], input')) return
    onToggle?.()
  }

  return (
    <figure
      className={`duplicate-pages-card duplicate-pages-card--${kind}${
        selected ? " duplicate-pages-card--selected" : ""
      }${selectable ? " duplicate-pages-card--selectable" : ""}`}
      onClick={selectable ? handleCardClick : undefined}
    >
      <img
        loading="lazy"
        alt=""
        src={pageThumbnailSrc(archiveId, page.page)}
        className="duplicate-pages-thumb"
      />
      <figcaption>
        <span className="duplicate-pages-tagrow">
          {selectable && (
            <Checkbox
              checked={selected === true}
              onCheckedChange={() => onToggle()}
              aria-label={t("common.pageN", { n: page.page })}
            />
          )}
          <span className={`duplicate-pages-tag duplicate-pages-tag--${kind}`}>
            {kind === "keep" ? t("reader.duplicatePagesKeep") : t("reader.duplicatePagesRemove")}
          </span>
        </span>
        <span className="duplicate-pages-page">
          {t("common.pageN", { n: page.page })} · {formatBytes(page.size)}
        </span>
        <span className="duplicate-pages-name" title={page.name}>
          {page.name}
        </span>
      </figcaption>
    </figure>
  )
}

/** Mobile groups scroll sideways; this slim theme-coloured bar appears only while the row really
 * overflows (a two-card group gets none). Clicking or dragging the track moves the row. */
function ScrollingRow({ children }: { children: ReactNode }) {
  const rowRef = useRef<HTMLDivElement>(null)
  const [bar, setBar] = useState<{ width: number; left: number } | null>(null)

  const update = useCallback(() => {
    const row = rowRef.current
    if (!row) return
    if (row.scrollWidth <= row.clientWidth + 1) {
      setBar(null)
      return
    }
    const track = row.clientWidth
    const thumb = Math.max(24, Math.round((track / row.scrollWidth) * track))
    const maxScroll = row.scrollWidth - track
    const maxLeft = track - thumb
    const left = maxScroll > 0 ? Math.round((row.scrollLeft / maxScroll) * maxLeft) : 0
    setBar({ width: thumb, left })
  }, [])

  useEffect(() => {
    const row = rowRef.current
    if (!row) return
    update()
    const observer = new ResizeObserver(update)
    observer.observe(row)
    window.addEventListener("resize", update)
    return () => {
      observer.disconnect()
      window.removeEventListener("resize", update)
    }
  }, [update])

  function scrollFromPointer(event: ReactMouseEvent<HTMLDivElement>) {
    const row = rowRef.current
    if (!row) return
    const rect = event.currentTarget.getBoundingClientRect()
    const ratio = Math.min(1, Math.max(0, (event.clientX - rect.left) / rect.width))
    row.scrollLeft = ratio * (row.scrollWidth - row.clientWidth)
    update()
  }

  return (
    <>
      <div className="duplicate-pages-row" ref={rowRef} onScroll={update}>
        {children}
      </div>
      {bar && (
        <div
          className="duplicate-pages-scrollbar"
          aria-hidden="true"
          onMouseDown={scrollFromPointer}
          onMouseMove={(event) => {
            if (event.buttons === 1) scrollFromPointer(event)
          }}
        >
          <span style={{ width: bar.width, transform: `translateX(${bar.left}px)` }} />
        </div>
      )}
    </>
  )
}

function ReportSection({
  report,
  modalId,
}: {
  report: ArchiveDuplicatePagesReport
  modalId: string
}) {
  const { t } = useTranslation()
  const deletePages = useDeleteDuplicatePages()
  const [selecting, setSelecting] = useState(false)
  const [selected, setSelected] = useState<Set<number>>(new Set())

  const duplicates = report.groups.flatMap((group) => group.duplicates)
  const chosen = duplicates.filter((page) => selected.has(page.page))
  const chosenBytes = chosen.reduce((total, page) => total + page.size, 0)
  const remainingPages = Math.max(0, report.page_count - chosen.length)
  const remainingBytes = Math.max(0, report.total_bytes - chosenBytes)
  const busy = deletePages.isPending

  function togglePage(page: number) {
    setSelected((previous) => {
      const next = new Set(previous)
      if (next.has(page)) next.delete(page)
      else next.add(page)
      return next
    })
  }

  function selectAll() {
    setSelected(new Set(duplicates.map((page) => page.page)))
  }

  function clearSelection() {
    setSelected(new Set())
  }

  async function deleteSelected() {
    if (chosen.length === 0) return
    const confirmed = await confirmDialog(
      t("reader.duplicatePagesConfirmDelete", {
        pages: chosen.length,
        size: formatBytes(chosenBytes),
      }),
      true,
    )
    if (!confirmed) return
    try {
      const result = await deletePages.mutateAsync({
        archiveId: report.archive_id,
        pages: chosen.map((page) => page.page),
      })
      toast({ text: t("reader.duplicatePagesDone", { pages: result.removed_page_count }) })
      if (isTankoubonId(modalId)) window.location.reload()
      else window.location.assign(routes.reader(result.archive_id))
    } catch (error) {
      toast({
        text: `${t("reader.duplicatePagesDeleteFailed")}: ${
          error instanceof Error ? error.message : String(error)
        }`,
        icon: "error",
      })
    }
  }

  return (
    <section className="duplicate-pages-report">
      <Disclosure
        defaultOpen
        summary={<span className="ih duplicate-pages-report-title">{report.title}</span>}
      >
        <p className="duplicate-pages-report-summary">
          {report.duplicate_group_count === 0
            ? t("reader.duplicatePagesNone")
            : t("reader.duplicatePagesSummary", {
                groups: report.duplicate_group_count,
                pages: report.extra_page_count,
                size: formatBytes(report.extra_bytes),
              })}
        </p>
        {report.duplicate_group_count > 0 && (
          <div className="duplicate-pages-actions">
          <button
            type="button"
            className={`stdbtn${selecting ? " toggled" : ""}`}
            aria-pressed={selecting}
            disabled={busy}
            onClick={() => setSelecting((value) => !value)}
          >
            {t("reader.duplicatePagesQuickSelect")}
          </button>
          {selecting && (
            <>
              <button type="button" className="stdbtn" disabled={busy} onClick={selectAll}>
                {t("reader.duplicatePagesSelectAll")}
              </button>
              <button type="button" className="stdbtn" disabled={busy} onClick={clearSelection}>
                {t("reader.duplicatePagesClearSelection")}
              </button>
            </>
          )}
          <button
            type="button"
            className="stdbtn"
            disabled={busy || chosen.length === 0}
            onClick={() => void deleteSelected()}
          >
            <i className="fas fa-trash-can" aria-hidden="true" />{" "}
            {busy
              ? t("reader.duplicatePagesDeleting")
              : t("reader.duplicatePagesDeleteOverwrite")}
          </button>
          {chosen.length > 0 && (
            <span className="duplicate-pages-selected">
              {t("reader.duplicatePagesSelected", {
                pages: chosen.length,
                size: formatBytes(chosenBytes),
              })}
            </span>
          )}
          <span className="duplicate-pages-preview">
            {t("reader.duplicatePagesResultPreview", {
              pages: remainingPages,
              size: formatBytes(remainingBytes),
            })}
          </span>
        </div>
      )}
      {report.groups.map((group, index) => (
        <div className="duplicate-pages-group" key={`${group.keep.page}:${group.keep.name}:${index}`}>
          <ScrollingRow>
            <DuplicatePageCard archiveId={report.archive_id} page={group.keep} kind="keep" />
            <span className="duplicate-pages-arrow" aria-hidden="true">
              →
            </span>
            {group.duplicates.map((dup) => (
              <DuplicatePageCard
                key={`${dup.page}:${dup.name}`}
                archiveId={report.archive_id}
                page={dup}
                kind="remove"
                selected={selected.has(dup.page)}
                onToggle={selecting ? () => togglePage(dup.page) : undefined}
              />
            ))}
          </ScrollingRow>
        </div>
        ))}
      </Disclosure>
    </section>
  )
}

/** Admin-only check for pages that are byte-for-byte identical inside one archive. A TANK_ id
 * checks each member archive on its own. Quick selection (ticking pages to remove) and deleting
 * those pages to overwrite the archive are two separate actions; nothing is removed until the
 * delete button is confirmed. */
export function DuplicatePagesModal({ id, onClose }: { id: string; onClose: () => void }) {
  const { t } = useTranslation()
  const { data, isPending, isError, error } = useDuplicatePages(id, true)
  const failureText = error instanceof Error ? error.message : String(error ?? "")

  return (
    <Modal onClose={onClose} width={720} textAlign="left">
      <h2 className="ih" style={{ margin: 0 }}>
        {t("reader.duplicatePagesTitle")}
      </h2>
      <p className="duplicate-pages-hint">{t("reader.duplicatePagesHint")}</p>
      {isPending && (
        <p className="duplicate-pages-status">
          <i className="fas fa-spinner fa-spin" aria-hidden="true" /> {t("reader.duplicatePagesLoading")}
        </p>
      )}
      {isError && (
        <p className="duplicate-pages-status duplicate-pages-error">
          {t("reader.duplicatePagesFailed")}: {failureText}
        </p>
      )}
      {data && (
        <>
          {data.archives.length === 0 || data.total_groups === 0 ? (
            <p className="duplicate-pages-status">{t("reader.duplicatePagesNone")}</p>
          ) : (
            <p className="duplicate-pages-status">
              {t("reader.duplicatePagesSummary", {
                groups: data.total_groups,
                pages: data.total_extra_pages,
                size: formatBytes(data.total_extra_bytes),
              })}
            </p>
          )}
          {data.archives.map((report) => (
            <ReportSection key={report.archive_id} report={report} modalId={id} />
          ))}
        </>
      )}
    </Modal>
  )
}
