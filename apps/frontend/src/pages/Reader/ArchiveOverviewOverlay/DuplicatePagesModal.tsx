import { useQueryClient } from "@tanstack/react-query"
import type { TFunction } from "i18next"
import type { MouseEvent as ReactMouseEvent, ReactNode } from "react"
import { useCallback, useEffect, useRef, useState } from "react"
import { useTranslation } from "react-i18next"

import { fetchJson } from "@/api/client"
import {
  useClearDuplicatePages,
  useDeleteDuplicatePages,
  useDeleteDuplicatePagesBatch,
  useDuplicatePages,
} from "@/api/hooks"
import type {
  ArchiveDuplicatePagesReport,
  DeleteDuplicatePagesBatchEvent,
  DeleteDuplicatePagesResponse,
  DuplicatePageGroup,
  DuplicatePageInfo,
} from "@/api/types"
import { Disclosure, Modal, ProgressBar } from "@/components/common-ui/Display"
import { Button, Checkbox, CheckboxField } from "@/components/common-ui/Form"
import { confirmDialog } from "@/dialog"
import { formatBytes } from "@/lib/formatBytes"
import { routes } from "@/lib/routes"
import { isTankoubonId } from "@/lib/utils/isTankoubonId"
import { toast } from "@/toast"

function colorSpaceLabel(t: TFunction, colorSpace: string): string {
  switch (colorSpace) {
    case "rgb":
      return "RGB"
    case "rgba":
      return "RGBA"
    case "grayscale":
      return t("reader.duplicatePagesColorGrayscale")
    case "grayscale_alpha":
      return t("reader.duplicatePagesColorGrayscaleAlpha")
    case "cmyk":
      return "CMYK"
    default:
      return colorSpace
  }
}

function MetaLine({ items, title }: { items: Array<string | null | false | undefined>; title?: string }) {
  const parts = items.filter((item): item is string => Boolean(item))
  if (parts.length === 0) return null
  return (
    <span className="duplicate-pages-meta" title={title}>
      {parts.map((part, index) => (
        <span key={index} className="duplicate-pages-meta-item">
          {part}
        </span>
      ))}
    </span>
  )
}

function pageThumbnailSrc(archiveId: string, page: number): string {
  return `/api/archives/${encodeURIComponent(archiveId)}/thumbnail?page=${page}`
}

function DuplicatePageCard({
  archiveId,
  page,
  kind,
  selected,
  disabled = false,
  onToggle,
}: {
  archiveId: string
  page: DuplicatePageInfo
  kind: "keep" | "remove"
  selected?: boolean
  disabled?: boolean
  onToggle?: () => void
}) {
  const { t } = useTranslation()
  const selectable = onToggle !== undefined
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
              disabled={disabled}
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
        <MetaLine
          title={page.name}
          items={[
            page.width !== undefined && page.height !== undefined
              ? `${page.width}×${page.height}`
              : null,
            page.format ?? null,
          ]}
        />
        <MetaLine
          title={t("reader.duplicatePagesQualityHint")}
          items={[
            page.color_space
              ? `${colorSpaceLabel(t, page.color_space)}${
                  page.bit_depth !== undefined
                    ? ` ${t("reader.duplicatePagesBits", { bits: page.bit_depth })}`
                    : ""
                }`
              : null,
            page.sharpness !== undefined
              ? `${t("reader.duplicatePagesQuality")} ${page.sharpness}`
              : null,
          ]}
        />
        <MetaLine
          title={t("reader.duplicatePagesQualityHint")}
          items={[
            page.dpi_x !== undefined
              ? `${t("reader.duplicatePagesDpi")} ${
                  page.dpi_y !== undefined && page.dpi_y !== page.dpi_x
                    ? `${page.dpi_x}×${page.dpi_y}`
                    : page.dpi_x
                }`
              : null,
            page.noise !== undefined
              ? `${t("reader.duplicatePagesNoise")} ${page.noise}`
              : null,
            page.contrast !== undefined
              ? `${t("reader.duplicatePagesContrast")} ${page.contrast}`
              : null,
            page.scan_like ? t("reader.duplicatePagesScanLike") : null,
          ]}
        />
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

/** What the reader needs after a successful rewrite to switch to the replacement without a full
 * page reload: the server response plus the report and the removed page numbers it came from. */
export interface DuplicatePagesReplacement {
  response: DeleteDuplicatePagesResponse
  report: ArchiveDuplicatePagesReport
  removedPages: number[]
}

export type DuplicatePagesReplaced = (
  replacement: DuplicatePagesReplacement | DuplicatePagesReplacement[],
) => Promise<void> | void

function groupHasSelectedPages(group: DuplicatePageGroup, selected: Set<number>): boolean {
  return (
    selected.has(group.keep.page) ||
    group.duplicates.some((page) => selected.has(page.page))
  )
}

function groupAllSelected(group: DuplicatePageGroup, selected: Set<number>): boolean {
  return (
    selected.has(group.keep.page) &&
    group.duplicates.every((page) => selected.has(page.page))
  )
}

function ReportSection({
  report,
  modalId,
  selected,
  onSelectionChange,
  batchRunning,
  onReplaced,
  onDone,
}: {
  report: ArchiveDuplicatePagesReport
  modalId: string
  selected: Set<number>
  onSelectionChange: (next: Set<number>) => void
  batchRunning: boolean
  onReplaced?: DuplicatePagesReplaced
  onDone?: () => void
}) {
  const { t } = useTranslation()
  const deletePages = useDeleteDuplicatePages()
  const [replacing, setReplacing] = useState(false)

  const duplicates = report.groups.flatMap((group) => group.duplicates)
  const allPages = report.groups.flatMap((group) => [group.keep, ...group.duplicates])
  const chosen = allPages.filter((page) => selected.has(page.page))
  const chosenBytes = chosen.reduce((total, page) => total + page.size, 0)
  const remainingPages = Math.max(0, report.page_count - chosen.length)
  const remainingBytes = Math.max(0, report.total_bytes - chosenBytes)
  const busy = deletePages.isPending || replacing || batchRunning
  const invalidGroup = report.groups.some((group) => groupAllSelected(group, selected))

  function togglePage(page: number) {
    if (busy) return
    const next = new Set(selected)
    if (next.has(page)) next.delete(page)
    else next.add(page)
    onSelectionChange(next)
  }

  function selectAll() {
    const next = new Set(selected)
    for (const page of duplicates) next.add(page.page)
    onSelectionChange(next)
  }

  function clearSelection() {
    onSelectionChange(new Set())
  }

  async function deleteSelected() {
    if (chosen.length === 0) return
    const confirmed = await confirmDialog(
      t("reader.duplicatePagesConfirmDelete", {
        pages: chosen.length,
        size: formatBytes(chosenBytes),
        remainingPages,
        remainingSize: formatBytes(remainingBytes),
      }),
      true,
    )
    if (!confirmed) return
    try {
      const result = await deletePages.mutateAsync({
        archiveId: report.archive_id,
        pages: chosen.map((page) => page.page),
      })
      if (onReplaced) {
        toast({
          text: t("reader.duplicatePagesDoneInPlace", {
            pages: result.removed_page_count,
          }),
        })
        setReplacing(true)
        try {
          await onReplaced({
            response: result,
            report,
            removedPages: result.removed_pages,
          })
          onDone?.()
        } finally {
          setReplacing(false)
        }
      } else {
        toast({ text: t("reader.duplicatePagesDone", { pages: result.removed_page_count }) })
        if (isTankoubonId(modalId)) window.location.reload()
        else window.location.assign(routes.reader(result.archive_id))
      }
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
          <button type="button" className="stdbtn" disabled={busy} onClick={selectAll}>
            {t("reader.duplicatePagesSelectAll")}
          </button>
          <button type="button" className="stdbtn" disabled={busy} onClick={clearSelection}>
            {t("reader.duplicatePagesClearSelection")}
          </button>
          <button
            type="button"
            className="stdbtn"
            disabled={busy || chosen.length === 0 || invalidGroup}
            title={invalidGroup ? t("reader.duplicatePagesKeepOne") : undefined}
            onClick={() => void deleteSelected()}
          >
            <i className="fas fa-trash-can" aria-hidden="true" />{" "}
            {busy
              ? t("reader.duplicatePagesDeleting")
              : t("reader.duplicatePagesDeleteOverwrite")}
          </button>
          {chosen.length > 0 ? (
            <span className="duplicate-pages-preview">
              {t("reader.duplicatePagesSelectionPreview", {
                pages: chosen.length,
                size: formatBytes(chosenBytes),
                remainingPages,
                remainingSize: formatBytes(remainingBytes),
              })}
            </span>
          ) : (
            <span className="duplicate-pages-preview">
              {t("reader.duplicatePagesCurrentPreview", {
                pages: report.page_count,
                size: formatBytes(report.total_bytes),
              })}
            </span>
          )}
        </div>
      )}
      {invalidGroup && (
        <p className="duplicate-pages-status duplicate-pages-error" role="status">
          {t("reader.duplicatePagesKeepOne")}
        </p>
      )}
      {replacing && (
        <p className="duplicate-pages-status duplicate-pages-replacing" role="status">
          <span className="skeleton-bar duplicate-pages-replacing-bar" aria-hidden="true" />
          {t("reader.duplicatePagesLoading")}
        </p>
      )}
      {report.groups.map((group, index) => {
        return (
          <div className="duplicate-pages-group" key={`${group.keep.page}:${group.keep.name}:${index}`}>
            <div className="duplicate-pages-group-head">
              <span className="duplicate-pages-group-label">
                {t("reader.duplicatePagesGroupN", { n: index + 1 })}
              </span>
              <span className="duplicate-pages-reason">
                {group.reason === "identical_bytes"
                  ? t("reader.duplicatePagesReasonIdenticalBytes")
                  : t("reader.duplicatePagesReasonSamePicture")}
              </span>
            </div>
            <ScrollingRow>
              <DuplicatePageCard
                archiveId={report.archive_id}
                page={group.keep}
                kind="keep"
                selected={selected.has(group.keep.page)}
                disabled={busy}
                onToggle={() => togglePage(group.keep.page)}
              />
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
                  disabled={busy}
                  onToggle={() => togglePage(dup.page)}
                />
              ))}
            </ScrollingRow>
          </div>
        )
      })}
      </Disclosure>
    </section>
  )
}

/** Admin-only check for pages that are byte-for-byte identical inside one archive. A TANK_ id
 * checks each member archive on its own. Quick selection (ticking pages to remove) and deleting
 * those pages to overwrite the archive are two separate actions; nothing is removed until the
 * delete button is confirmed. */
export function DuplicatePagesModal({
  id,
  onClose,
  onReplaced,
}: {
  id: string
  onClose: () => void
  onReplaced?: DuplicatePagesReplaced
}) {
  const { t } = useTranslation()
  const queryClient = useQueryClient()
  // Opening shows the last scan's results only; scanning is the user's call.
  const [scan, setScan] = useState(false)
  const { data, isPending, isFetching, isError, error } = useDuplicatePages(id, true, scan)
  const clear = useClearDuplicatePages()
  const scanning = scan && isFetching
  const unchecked = data?.unchecked ?? []
  const deleteBatch = useDeleteDuplicatePagesBatch()
  const failureText = error instanceof Error ? error.message : String(error ?? "")
  const [selectedByArchive, setSelectedByArchive] = useState<Record<string, Set<number>>>({})
  const [checkedArchives, setCheckedArchives] = useState<Set<string>>(new Set())
  const [batchRunning, setBatchRunning] = useState(false)
  const [batchProgress, setBatchProgress] = useState(0)
  const [batchStep, setBatchStep] = useState<{ done: number; total: number } | null>(null)
  const [batchPhase, setBatchPhase] = useState<string | null>(null)
  const [batchTitle, setBatchTitle] = useState<string | null>(null)
  const [batchError, setBatchError] = useState<string | null>(null)
  const sourceRef = useRef<EventSource | null>(null)
  const reportsRef = useRef<ArchiveDuplicatePagesReport[]>([])
  const finalizedRef = useRef(false)
  const reports = data?.archives ?? []
  reportsRef.current = reports

  useEffect(() => {
    return () => {
      sourceRef.current?.close()
      sourceRef.current = null
    }
  }, [])

  function selectionFor(archiveId: string): Set<number> {
    return selectedByArchive[archiveId] ?? new Set<number>()
  }

  function changeSelection(archiveId: string, next: Set<number>) {
    setSelectedByArchive((previous) => ({ ...previous, [archiveId]: next }))
    const report = reportsRef.current.find((item) => item.archive_id === archiveId)
    setCheckedArchives((previous) => {
      const stillHasSelected = report?.groups.some((group) => groupHasSelectedPages(group, next))
      if (stillHasSelected || !previous.has(archiveId)) return previous
      const nextChecked = new Set(previous)
      nextChecked.delete(archiveId)
      return nextChecked
    })
  }

  function toggleArchive(archiveId: string, checked: boolean) {
    setCheckedArchives((previous) => {
      const next = new Set(previous)
      if (checked) next.add(archiveId)
      else next.delete(archiveId)
      return next
    })
  }

  function archiveHasSelected(report: ArchiveDuplicatePagesReport): boolean {
    const selected = selectionFor(report.archive_id)
    return report.groups.some((group) => groupHasSelectedPages(group, selected))
  }

  const archiveReports = reports.filter((report) => report.groups.length > 0)
  const batchInvalid = reports.some((report) => {
    if (!checkedArchives.has(report.archive_id)) return false
    const selected = selectionFor(report.archive_id)
    return report.groups.some((group) => groupAllSelected(group, selected))
  })
  const batchTargets = reports.flatMap((report) => {
    if (!checkedArchives.has(report.archive_id)) return []
    const selected = selectionFor(report.archive_id)
    const pages: number[] = []
    let bytes = 0
    for (const group of report.groups) {
      for (const page of [group.keep, ...group.duplicates]) {
        if (!selected.has(page.page)) continue
        pages.push(page.page)
        bytes += page.size
      }
    }
    if (pages.length === 0) return []
    return [
      {
        archive_id: report.archive_id,
        pages,
        bytes,
        remainingPages: Math.max(0, report.page_count - pages.length),
        remainingBytes: Math.max(0, report.total_bytes - bytes),
      },
    ]
  })
  const batchPages = batchTargets.reduce((total, target) => total + target.pages.length, 0)
  const batchBytes = batchTargets.reduce((total, target) => total + target.bytes, 0)
  const batchRemainingPages = batchTargets.reduce(
    (total, target) => total + target.remainingPages,
    0,
  )
  const batchRemainingBytes = batchTargets.reduce(
    (total, target) => total + target.remainingBytes,
    0,
  )

  async function finishBatch(event: DeleteDuplicatePagesBatchEvent) {
    if (finalizedRef.current) return
    finalizedRef.current = true
    sourceRef.current?.close()
    sourceRef.current = null
    setBatchRunning(false)
    setBatchProgress(1)
    setBatchPhase("finished")
    if (event.total !== undefined) {
      setBatchStep({ done: event.total, total: event.total })
    }
    const results = event.results ?? []
    const errors = event.errors ?? []
    const replacements: DuplicatePagesReplacement[] = []
    for (const result of results) {
      const report = reportsRef.current.find(
        (item) => item.archive_id === result.previous_archive_id,
      )
      if (report) {
        replacements.push({ response: result, report, removedPages: result.removed_pages })
      }
    }
    const removedTotal = results.reduce((total, result) => total + result.removed_page_count, 0)
    try {
      if (replacements.length > 0) {
        if (onReplaced) {
          toast({
            text: t("reader.duplicatePagesDoneInPlace", { pages: removedTotal }),
          })
          await onReplaced(replacements.length === 1 ? replacements[0] : replacements)
        } else {
          toast({ text: t("reader.duplicatePagesDone", { pages: removedTotal }) })
          if (results.length === 1 && !isTankoubonId(id)) {
            window.location.assign(routes.reader(results[0].archive_id))
            return
          }
          window.location.reload()
          return
        }
      }
      if (errors.length > 0) {
        const firstError = errors[0]?.error ?? ""
        setBatchError(firstError)
        toast({
          text: t("reader.duplicatePagesBatchFailed", { failed: errors.length }),
          icon: "error",
        })
        // Keep the dialog open for the failed archives; refresh reports and drop selection for
        // archives that succeeded so retrying only re-submits what is left.
        const succeeded = new Set(results.map((result) => result.previous_archive_id))
        setSelectedByArchive((previous) => {
          const next = { ...previous }
          for (const archiveId of succeeded) delete next[archiveId]
          return next
        })
        setCheckedArchives((previous) => {
          const next = new Set(previous)
          for (const archiveId of succeeded) next.delete(archiveId)
          return next
        })
        await queryClient.invalidateQueries({ queryKey: ["archive-duplicate-pages", id] })
        return
      }
      if (replacements.length === 0) {
        setBatchError(event.success === false ? t("reader.duplicatePagesFailed") : null)
        return
      }
      setSelectedByArchive({})
      setCheckedArchives(new Set())
      onClose()
    } catch (failure) {
      toast({
        text: `${t("reader.duplicatePagesDeleteFailed")}: ${
          failure instanceof Error ? failure.message : String(failure)
        }`,
        icon: "error",
      })
    }
  }

  async function pollJob(jobId: string) {
    try {
      for (let attempt = 0; attempt < 2000; attempt += 1) {
        const job = await fetchJson<{
          state: string
          progress?: number
          error?: string | null
          notes?: {
            success?: boolean
            results?: DeleteDuplicatePagesResponse[]
            errors?: { archive_id: string; error: string }[]
          } | null
        }>(`/jobs/${encodeURIComponent(jobId)}`)
        if (typeof job.progress === "number") setBatchProgress(job.progress)
        if (job.state === "finished") {
          const notes = job.notes ?? {}
          const results = notes.results ?? []
          const errors = notes.errors ?? []
          await finishBatch({
            progress: 1,
            stage: "finished",
            done: results.length + errors.length,
            total: results.length + errors.length,
            success: notes.success === true,
            results,
            errors,
          })
          return
        }
        if (job.state === "failed") {
          setBatchRunning(false)
          setBatchError(job.error ?? t("reader.duplicatePagesFailed"))
          return
        }
        await new Promise((resolve) => setTimeout(resolve, 300))
      }
      setBatchRunning(false)
      setBatchError(t("reader.duplicatePagesFailed"))
    } catch (pollError) {
      setBatchRunning(false)
      setBatchError(pollError instanceof Error ? pollError.message : String(pollError))
    }
  }

  function connectStream(jobId: string) {
    sourceRef.current?.close()
    const source = new EventSource(
      `/api/archives/${encodeURIComponent(id)}/duplicate-pages/delete-batch/stream`,
    )
    sourceRef.current = source
    let gotFinished = false
    source.onmessage = (message) => {
      try {
        const event = JSON.parse(message.data) as DeleteDuplicatePagesBatchEvent
        setBatchProgress(event.progress ?? 0)
        setBatchStep({ done: event.done ?? 0, total: event.total ?? 0 })
        setBatchPhase(event.stage ?? null)
        if (event.title !== undefined) setBatchTitle(event.title)
        if (event.stage === "finished") {
          gotFinished = true
          source.close()
          if (sourceRef.current === source) sourceRef.current = null
          void finishBatch(event)
        }
      } catch {
        // ignore malformed frame
      }
    }
    source.onerror = () => {
      source.close()
      if (sourceRef.current === source) sourceRef.current = null
      if (!gotFinished) void pollJob(jobId)
    }
  }

  // A batch may have been started before this page was opened or reloaded: pick its job id from
  // the report and follow it (falling back to polling the job if the stream already ended).
  useEffect(() => {
    const jobId = data?.running_job_id
    if (!data?.running || !jobId || batchRunning) return
    const timer = window.setTimeout(() => {
      finalizedRef.current = false
      setBatchRunning(true)
      setBatchError(null)
      setBatchProgress(0)
      setBatchPhase("started")
      setBatchTitle(null)
      connectStream(jobId)
    }, 0)
    return () => window.clearTimeout(timer)
    // Only when the server says a batch is running and we are not following one already.
    // eslint-disable-next-line react-hooks/exhaustive-deps
  }, [data?.running, data?.running_job_id])

  async function startBatch() {
    if (batchTargets.length === 0 || batchInvalid) return
    const confirmed = await confirmDialog(
      t("reader.duplicatePagesConfirmBatchDelete", {
        archives: batchTargets.length,
        pages: batchPages,
        size: formatBytes(batchBytes),
        remainingPages: batchRemainingPages,
        remainingSize: formatBytes(batchRemainingBytes),
      }),
      true,
    )
    if (!confirmed) return
    finalizedRef.current = false
    setBatchRunning(true)
    setBatchError(null)
    setBatchProgress(0)
    setBatchPhase("started")
    setBatchTitle(null)
    setBatchStep({ done: 0, total: batchTargets.length })
    try {
      const ack = await deleteBatch.mutateAsync({
        id,
        archives: batchTargets.map(({ archive_id, pages }) => ({ archive_id, pages })),
      })
      connectStream(ack.job_id)
    } catch (failure) {
      setBatchRunning(false)
      const message = failure instanceof Error ? failure.message : String(failure)
      setBatchError(message)
      toast({
        text: `${t("reader.duplicatePagesDeleteFailed")}: ${message}`,
        icon: "error",
      })
    }
  }

  const batchLabel = batchRunning
    ? t("reader.duplicatePagesBatchRunning", {
        done: batchStep?.done ?? 0,
        total: (batchStep?.total ?? batchTargets.length) || 1,
      })
    : t("reader.duplicatePagesBatchAction")
  const batchRatio = Math.max(0, Math.min(1, batchProgress))
  const batchStageLabel = batchPhase ? t(`reader.duplicateBatchStage.${batchPhase}`) : ""
  const batchProgressLabel = [
    batchStageLabel,
    batchTitle || "",
    batchStep && batchStep.total > 0 ? `${batchStep.done} / ${batchStep.total}` : "",
    `${Math.round(batchRatio * 100)}%`,
  ]
    .filter(Boolean)
    .join(" · ")

  return (
    <Modal onClose={onClose} width={720} textAlign="left">
      <h2 className="ih" style={{ margin: 0 }}>
        {t("reader.duplicatePagesTitle")}
      </h2>
      <p className="duplicate-pages-hint">{t("reader.duplicatePagesHint")}</p>
      <div className="duplicate-pages-actions">
        <Button
          variant="stdbtn"
          disabled={scanning || batchRunning || clear.isPending}
          onClick={() => {
            if (scan) void queryClient.invalidateQueries({ queryKey: ["archive-duplicate-pages", id, true] })
            else setScan(true)
          }}
        >
          <i className={`fas ${scanning ? "fa-spinner fa-spin" : "fa-magnifying-glass"}`} aria-hidden="true" />{" "}
          {t(scanning ? "reader.duplicatePagesScanning" : "reader.duplicatePagesScan")}
        </Button>
        <Button
          variant="stdbtn"
          title={t("reader.duplicatePagesClearHint") ?? undefined}
          disabled={scanning || batchRunning || clear.isPending || !data || (data.archives.length === 0 && !scan)}
          onClick={() =>
            clear.mutate(id, {
              onSuccess: () => {
                setScan(false)
                setSelectedByArchive({})
                setCheckedArchives(new Set())
              },
            })
          }
        >
          <i className="fas fa-eraser" aria-hidden="true" /> {t("reader.duplicatePagesClear")}
        </Button>
      </div>
      {unchecked.length > 0 && !scanning && (
        <p className="duplicate-pages-status">
          {t(data?.archives.length ? "reader.duplicatePagesSomeUnscanned" : "reader.duplicatePagesUnscanned", {
            count: unchecked.length,
          })}
        </p>
      )}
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
          {data.archives.length === 0 && unchecked.length > 0 ? null : data.archives.length === 0 ||
            data.total_groups === 0 ? (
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
          {data.total_groups > 0 && (
            <div className="duplicate-pages-actions duplicate-pages-batch-actions">
              <div className="duplicate-pages-archive-checks">
                {archiveReports.map((report) => {
                  const hasSelected = archiveHasSelected(report)
                  return (
                    <CheckboxField
                      key={report.archive_id}
                      checked={hasSelected && checkedArchives.has(report.archive_id)}
                      disabled={batchRunning || !hasSelected}
                      onCheckedChange={(checked) => toggleArchive(report.archive_id, checked === true)}
                    >
                      <span
                        className="duplicate-pages-archive-check-label"
                        title={report.title || report.archive_id}
                      >
                        {report.title || report.archive_id}
                      </span>
                    </CheckboxField>
                  )
                })}
              </div>
              {batchRunning && (
                <div className="duplicate-pages-batch-progress">
                  <ProgressBar ratio={batchRatio} label={batchProgressLabel} flowing />
                </div>
              )}
              <div className="duplicate-pages-batch-controls">
                <button
                  type="button"
                  className="stdbtn"
                  disabled={batchRunning || batchTargets.length === 0 || batchInvalid}
                  title={batchInvalid ? t("reader.duplicatePagesKeepOne") : undefined}
                  onClick={() => void startBatch()}
                >
                  <i className="fas fa-trash-can" aria-hidden="true" /> {batchLabel}
                </button>
                {batchTargets.length > 0 && !batchRunning && (
                  <span className="duplicate-pages-preview">
                    {t("reader.duplicatePagesBatchPreview", {
                      archives: batchTargets.length,
                      pages: batchPages,
                      size: formatBytes(batchBytes),
                      remainingPages: batchRemainingPages,
                      remainingSize: formatBytes(batchRemainingBytes),
                    })}
                  </span>
                )}
                {batchError && <span className="duplicate-pages-error">{batchError}</span>}
              </div>
              {batchInvalid && (
                <p className="duplicate-pages-status duplicate-pages-error" role="status">
                  {t("reader.duplicatePagesKeepOne")}
                </p>
              )}
            </div>
          )}
          {data.archives.map((report) => (
            <ReportSection
              key={report.archive_id}
              report={report}
              modalId={id}
              selected={selectionFor(report.archive_id)}
              onSelectionChange={(next) => changeSelection(report.archive_id, next)}
              batchRunning={batchRunning}
              onReplaced={onReplaced}
              onDone={onClose}
            />
          ))}
        </>
      )}
    </Modal>
  )
}
