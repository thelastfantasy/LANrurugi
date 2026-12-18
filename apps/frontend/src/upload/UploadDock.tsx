import { memo, useEffect, useState } from "react"
import { useTranslation } from "react-i18next"
import { useLocation, useNavigate } from "react-router-dom"

import { formatBytes } from "@/components/Display"
import { useMenuPalette } from "@/hooks/useMenuPalette"
import { routes } from "@/lib/routes"

import { clearFinished, type PendingUpload, useUploads } from "./uploadManager"
import { useUploadFolders } from "./useUploadFolders"

/** This tab's uploads on every page but the upload page itself: each file with its own progress
 *  and outcome, and each dropped folder's tankoubon. Finished files stay listed until cleared.
 *  Also the one place that asks before the tab closes or reloads mid-upload. */
export function UploadDock() {
  const { pathname } = useLocation()
  // Hidden on the upload page, which renders its own list: return before subscribing so upload
  // progress does not re-render the dock (or this route) on a page that shows nothing.
  if (pathname === routes.upload()) return null
  return <UploadDockContent />
}

function UploadDockContent() {
  const { t } = useTranslation()
  const navigate = useNavigate()
  const pending = useUploads((s) => s.pending)
  const finished = useUploads((s) => s.finished)
  const localFolders = useUploads((s) => s.folders)
  const folders = useUploadFolders(localFolders.map((f) => f.id).filter((id): id is string => id !== null)).data ?? []
  const [expanded, setExpanded] = useState(true)
  // The theme's own floating-surface colours, like a menu's: the dock floats over any page.
  const palette = useMenuPalette()
  const creating = folders.filter((f) => f.state === "uploading" || f.state === "creating")
  const busy = pending.length > 0 || creating.length > 0

  // Closing, reloading or leaving the site would cut the transfers off; the browser only allows its
  // own prompt there.
  useEffect(() => {
    if (!busy) return
    const hold = (event: BeforeUnloadEvent) => event.preventDefault()
    window.addEventListener("beforeunload", hold)
    return () => window.removeEventListener("beforeunload", hold)
  }, [busy])

  if (pending.length === 0 && finished.length === 0 && folders.length === 0) {
    return null
  }
  const size = pending.reduce((sum, u) => sum + u.size, 0) + finished.reduce((sum, u) => sum + u.size, 0)
  const loaded = pending.reduce((sum, u) => sum + (u.loaded ?? 0), 0) + finished.reduce((sum, u) => sum + u.size, 0)
  const percent = size > 0 ? Math.floor((loaded / size) * 100) : 100
  const failed = finished.filter((f) => !f.ok).length
  const title = busy
    ? pending.length > 0
      ? t("upload.dockUploading", { count: pending.length, percent })
      : t("upload.dockCreating", { count: creating.length })
    : t("upload.dockDone", { ok: finished.length - failed, failed })

  return (
    <div
      className="upload-dock"
      role="status"
      style={{ background: palette.bg, color: palette.text, borderColor: palette.border, boxShadow: palette.shadow }}
    >
      <button type="button" className="upload-dock-head" onClick={() => setExpanded((v) => !v)} aria-expanded={expanded}>
        <i className={`fa ${busy ? "fa-cloud-arrow-up" : "fa-circle-check"}`} aria-hidden="true" />
        <span className="upload-dock-title">{title}</span>
        <i className={`fa ${expanded ? "fa-chevron-down" : "fa-chevron-up"}`} aria-hidden="true" />
      </button>
      <Bar fraction={percent / 100} track={palette.separator} fill={palette.hoverText} />
      {expanded && (
        <div className="upload-dock-body">
          <ul className="upload-dock-list">
            {folders.map((f) => (
              <li key={f.id} className="upload-dock-folder">
                <i className="fa fa-folder" aria-hidden="true" />
                <span className="upload-dock-name" title={f.name}>
                  {f.name}
                </span>
                <span className="upload-dock-state">
                  {f.state === "uploading"
                    ? t("upload.folderProgress", { done: f.done, total: f.total })
                    : f.state === "creating"
                      ? t("upload.folderCreating")
                      : f.state === "created"
                        ? t("upload.dockFolderCreated")
                        : f.state === "failed"
                          ? t("upload.dockFolderFailed")
                          : t("upload.dockFolderNoTankoubon")}
                </span>
              </li>
            ))}
            {pending.map((u) => (
              <DockPendingRow key={u.key} upload={u} track={palette.separator} fill={palette.hoverText} />
            ))}
            {finished.map((f) => (
              <li key={f.key}>
                <div className="upload-dock-row">
                  <i className={`fa ${f.ok ? "fa-check" : "fa-xmark"}`} aria-hidden="true" />
                  <span className="upload-dock-name" title={f.message ? `${f.name}\n${f.message}` : f.name}>
                    {f.name}
                  </span>
                  <span className="upload-dock-state">{f.ok ? formatBytes(f.size) : (f.message ?? t("upload.uploadFailed"))}</span>
                </div>
              </li>
            ))}
          </ul>
          <div className="upload-dock-actions">
            {finished.length > 0 && (
              <button type="button" className="stdbtn" onClick={clearFinished}>
                {t("upload.dockClear")}
              </button>
            )}
            <button type="button" className="stdbtn" onClick={() => navigate(routes.upload())}>
              {t("upload.dockOpenPage")}
            </button>
          </div>
        </div>
      )}
    </div>
  )
}

function Bar({ fraction, track, fill }: { fraction: number; track: string; fill: string }) {
  return (
    <div className="upload-dock-bar" style={{ background: track }}>
      <div className="upload-dock-bar-fill" style={{ width: `${Math.min(100, Math.max(0, fraction * 100))}%`, background: fill }} />
    </div>
  )
}

/** One pending file in the dock; memoized so a progress flush only repaints the row that moved. */
const DockPendingRow = memo(function DockPendingRow({
  upload: u,
  track,
  fill,
}: {
  upload: PendingUpload
  track: string
  fill: string
}) {
  const { t } = useTranslation()
  return (
    <li>
      <div className="upload-dock-row">
        <span className="upload-dock-name" title={u.name}>
          {u.name}
        </span>
        <span className="upload-dock-state">
          {u.loaded === null
            ? t("upload.dockQueued")
            : `${formatBytes(u.loaded)} / ${formatBytes(u.size)}`}
        </span>
      </div>
      <Bar
        fraction={u.size > 0 && u.loaded !== null ? u.loaded / u.size : 0}
        track={track}
        fill={fill}
      />
    </li>
  )
})
