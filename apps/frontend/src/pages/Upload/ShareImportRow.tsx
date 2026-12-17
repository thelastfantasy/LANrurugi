import "@/share/share.css"

import { useQuery } from "@tanstack/react-query"
import type { TFunction } from "i18next"
import { useEffect, useState } from "react"
import { useTranslation } from "react-i18next"

import { fetchJson, sendJson } from "@/api/client"
import { useDeleteQueueItem, useStartQueueItem, useStopQueueItem } from "@/api/hooks"
import type { DownloadQueueItem, JobRecord } from "@/api/types"
import { IconButton } from "@/components/common-ui/Form"
import { formatBytes, JobProgressBar, STATE_COLOR } from "@/components/Display/JobProgress"
import { QueueErrorText } from "@/components/Layout"
import { copyWithToast } from "@/lib/clipboard"
import { formatDateTime, fromSeconds } from "@/lib/dateFormat"
import { routes } from "@/lib/routes"
import { ShareQr } from "@/share/ShareQr"
import { FONT_SIZE_SM, FONT_SIZE_XS } from "@/theme"

import { type RowAction, RowActionButtons, RowContextMenu } from "./RowActions"

interface ImportArchive {
  sharer_archive_id: string
  title: string
  size: number
  state: "pending" | "transferring" | "ingesting" | "done" | "reused" | "skipped" | "failed"
  bytes_done: number
  error: string | null
  /** Non-fatal: today, that a filename collision landed this archive under another name. */
  note?: string | null
  local_archive_id?: string | null
}

interface ImportDetail {
  id: string
  title: string
  items_done: number
  items_failed: number
  items_total: number
  bytes_done: number
  bytes_total: number
  /** Unix seconds the sharer said to come back, or 0 for an open-ended pause. */
  paused_until?: number | null
  warnings?: string[]
  archives?: ImportArchive[]
  /** The share code this import came from; only `GET /shares/imports/{id}` carries it. */
  code?: string | null
}

/** Live updates arrive over the download-queue stream (`useDownloadQueue`); this poll is only a
 * fallback for a dropped stream. */
const FALLBACK_POLL_MS = 15000

/** Same as the AI tankoubon drawer's: a book icon that opens the reader in a new tab. */
function OpenButton({ archiveId }: { archiveId: string }) {
  const { t } = useTranslation()
  return (
    <IconButton
      variant="ghost-btn"
      icon={<i className="fa fa-book-open" />}
      size={22}
      title={t("share.importRow.open")}
      onClick={() => window.open(routes.reader(archiveId), "_blank", "noreferrer")}
    />
  )
}

/// Per-archive failures arrive as `code: detail` for local write problems (disk full, read-only,
/// quota) and as plain text otherwise. The code is localized; the original stays in the tooltip.
function archiveErrorText(
  t: TFunction,
  error: string | null | undefined,
): string {
  if (!error) return ""
  const [code, detail] = error.split(/:\s*/, 2)
  return t(`share.importRow.failure.${code}`, { defaultValue: error, detail })
}

function ArchiveProgress({ archive }: { archive: ImportArchive }) {
  const ratio = archive.state === "done" || archive.state === "reused" ? 1 : archive.bytes_done / Math.max(archive.size, 1)
  return (
    <span className="share-import-archive-bar" aria-hidden="true">
      <span
        style={{
          width: `${Math.min(1, ratio) * 100}%`,
          background: STATE_COLOR.active,
        }}
      />
    </span>
  )
}

const IN_FLIGHT = new Set(["starting", "downloading", "waiting"])

/** A freshly rendered row is open while its import runs, since per-archive progress is what one
 * is watching then (#289). */
export function shareImportExpandedByDefault(item: Pick<DownloadQueueItem, "state">): boolean {
  return IN_FLIGHT.has(item.state)
}

/** One share import as a single queue row (017 FR-019): collapsed it is as tall as a download's
 * row; expanded it lists every archive in a bounded, scrolling area. */
export function ShareImportRow({
  item,
  job,
  expanded: expandedProp,
  onExpandedChange,
}: {
  item: DownloadQueueItem
  job: JobRecord | undefined
  /** Controlled by the queue panel so the state can follow the browser history entry. */
  expanded?: boolean
  onExpandedChange?: (expanded: boolean) => void
}) {
  const { t } = useTranslation()
  const [localExpanded, setLocalExpanded] = useState(() => IN_FLIGHT.has(item.state))
  const expanded = expandedProp ?? localExpanded
  const setExpanded = (next: boolean) => {
    if (onExpandedChange) onExpandedChange(next)
    else setLocalExpanded(next)
  }
  const start = useStartQueueItem()
  const stop = useStopQueueItem()
  const del = useDeleteQueueItem()
  const importId = item.share_import_id
  const running = IN_FLIGHT.has(item.state)
  const detail = useQuery({
    queryKey: ["share-import", importId],
    queryFn: () => fetchJson<ImportDetail>(`/shares/imports/${encodeURIComponent(importId ?? "")}`),
    enabled: Boolean(importId),
    refetchInterval: running ? FALLBACK_POLL_MS : false,
  })
  const [showCode, setShowCode] = useState(false)
  const { refetch } = detail
  // Starting, finishing or failing changes the record as a whole: read it once more then.
  useEffect(() => {
    if (importId) void refetch()
  }, [item.state, importId, refetch])
  const d = detail.data
  const counts = d
    ? t("share.importRow.archives", {
        done: d.items_done,
        total: d.items_total,
      })
    : ""
  const openable = d?.archives?.filter((a) => a.local_archive_id) ?? []
  const single = d?.archives?.length === 1 ? openable[0] : undefined
  const singleId = single?.local_archive_id
  const code = d?.code

  const actions: RowAction[] = []
  if (running) {
    actions.push({
      key: "pause",
      group: "state",
      label: t("share.importRow.pause"),
      icon: "fa-pause",
      run: () => stop.mutate(item.id),
    })
  } else if (item.state !== "done") {
    actions.push({
      key: "resume",
      group: "state",
      label: t("share.importRow.resume"),
      icon: "fa-play",
      run: () => start.mutate(item.id),
    })
  }
  if (singleId) {
    actions.push({
      key: "open",
      group: "view",
      label: t("share.importRow.open"),
      icon: "fa-book-open",
      run: () => window.open(routes.reader(singleId), "_blank", "noreferrer"),
    })
  }
  if (code) {
    actions.push(
      {
        key: "code",
        group: "view",
        label: t("share.importRow.showCode"),
        icon: "fa-qrcode",
        run: () => setShowCode((v) => !v),
      },
      {
        key: "copy-code",
        group: "view",
        label: t("share.importRow.copyCode"),
        icon: "fa-copy",
        contextOnly: true,
        run: () => void copyWithToast(code, t("share.result.copied"), t("share.result.copyFailed")),
      },
    )
  }
  actions.push({
    key: "remove",
    group: "remove",
    label: t("share.importRow.remove"),
    icon: "fa-trash",
    danger: true,
    // Removing a running import would leave its transfer with no row to stop it from.
    disabled: running,
    run: () => del.mutate(item.id),
  })
  const primary = running ? ["pause", "code"] : item.state === "done" ? ["open", "code", "remove"] : ["resume", "remove"]

  return (
    <>
      <RowContextMenu actions={actions} title={item.title ?? item.url} className="share-import-row">
        <button
          type="button"
          className="favtag-btn"
          aria-expanded={expanded}
          title={t("share.importRow.toggle")}
          onClick={() => setExpanded(!expanded)}
        >
          <i className={`fa fa-caret-${expanded ? "down" : "right"}`} aria-hidden="true"></i>
        </button>
        <div className="share-import-row-main">
          <span style={{ fontSize: FONT_SIZE_SM }} title={item.title ?? item.url}>
            <i className="fa fa-share-nodes" aria-hidden="true"></i> {item.title ?? item.url}
            {counts && <span className="share-import-row-counts"> · {counts}</span>}
          </span>
          {running && d?.paused_until != null ? (
            <div style={{ fontSize: FONT_SIZE_XS }}>
              {d.paused_until > 0
                ? t("share.importRow.pausedUntil", {
                    time: formatDateTime(fromSeconds(d.paused_until)),
                  })
                : t("share.importRow.paused")}
            </div>
          ) : running && job ? (
            <JobProgressBar job={job} />
          ) : item.state === "error" && item.error ? (
            <div style={{ fontSize: FONT_SIZE_XS }}>
              <QueueErrorText error={item.error} />
            </div>
          ) : d ? (
            <div style={{ fontSize: FONT_SIZE_XS }}>
              {/* A finished import has nothing left to show a ratio for: the total is the size. */}
              {item.state === "done"
                ? formatBytes(d.bytes_total)
                : `${formatBytes(d.bytes_done)} / ${formatBytes(d.bytes_total)}`}
              {d.items_failed > 0 && ` · ${t("share.importRow.failed", { count: d.items_failed })}`}
            </div>
          ) : null}
        </div>
        <span className="share-import-row-actions">
          <RowActionButtons actions={actions} primary={primary} title={item.title ?? item.url} />
        </span>
      </RowContextMenu>
      {showCode && d?.code && (
        <div className="share-import-code">
          <ShareQr text={d.code} className="share-import-qr" />
          <code className="share-import-code-text">{d.code}</code>
          <button
            type="button"
            className="stdbtn"
            onClick={() => void copyWithToast(d.code ?? "", t("share.result.copied"), t("share.result.copyFailed"))}
          >
            {t("share.result.copy")}
          </button>
        </div>
      )}
      {expanded && d?.warnings && d.warnings.length > 0 && (
        <ul className="share-import-warnings">
          {d.warnings.map((w) => (
            <li key={w} className="share-import-archive-note">
              {w}
            </li>
          ))}
        </ul>
      )}
      {expanded && d?.archives && (
        <ul className="share-import-archives">
          {d.archives.map((a) => (
            <li key={a.sharer_archive_id}>
              <span className="share-import-archive-title" title={a.title}>
                {a.title}
              </span>
              <ArchiveProgress archive={a} />
              <span className="share-import-archive-state">
                {a.state === "transferring" ? (
                  <span className="share-import-archive-size">
                    {formatBytes(a.bytes_done)} / {formatBytes(a.size)}
                  </span>
                ) : (
                  <>
                    <span>{t(`share.importRow.state.${a.state}`)}</span>
                    {/* A finished archive's size, right-aligned so every row's number lines up. */}
                    {a.size > 0 && (
                      <span className="share-import-archive-size">{formatBytes(a.size)}</span>
                    )}
                  </>
                )}
              </span>
              {/* Always present, empty or not, so every row's bar and state line up (#288). */}
              <span className="share-import-archive-action">
                {a.local_archive_id && <OpenButton archiveId={a.local_archive_id} />}
              </span>
              {(a.note || a.state === "failed") && (
                <div className="share-import-archive-extra">
                  {a.note && (
                    <span className="share-import-archive-note" title={a.note}>
                      {a.note}
                    </span>
                  )}
                  {a.state === "failed" && (
                    <>
                      <span className="share-import-archive-error" title={a.error ?? ""}>
                        {archiveErrorText(t, a.error)}
                      </span>
                      <button
                        type="button"
                        className="favtag-btn"
                        onClick={() =>
                          void sendJson(
                            "POST",
                            `/shares/imports/${encodeURIComponent(d.id)}/archives/${encodeURIComponent(a.sharer_archive_id)}/retry`,
                          ).then(() => detail.refetch())
                        }
                      >
                        {t("share.importRow.retry")}
                      </button>
                    </>
                  )}
                </div>
              )}
            </li>
          ))}
        </ul>
      )}
    </>
  )
}
