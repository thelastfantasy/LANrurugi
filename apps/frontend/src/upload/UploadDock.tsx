import { useEffect, useRef, useState } from "react"
import { useTranslation } from "react-i18next"
import { useLocation, useNavigate } from "react-router-dom"

import { formatBytes } from "@/components/Display"
import { useMenuPalette } from "@/hooks/useMenuPalette"
import { routes } from "@/lib/routes"
import { toast } from "@/toast"

import { useUploads } from "./uploadManager"

/** Files listed when the dock is expanded; the rest are counted. */
const LISTED = 5

/** Upload progress on every page but the upload page itself, so leaving it never hides what is
 *  still going up. Also the one place that asks before the tab closes or reloads mid-upload. */
export function UploadDock() {
  const { t } = useTranslation()
  const navigate = useNavigate()
  const { pathname } = useLocation()
  const pending = useUploads((s) => s.pending)
  // Select the stored array itself and filter here: a selector returning a fresh array every call
  // reads as a change on every render, and zustand re-renders forever.
  const folders = useUploads((s) => s.folders)
  const creating = folders.filter((f) => f.state === "creating")
  const [expanded, setExpanded] = useState(false)
  // The theme's own floating-surface colours, like a menu's: the dock floats over any page.
  const palette = useMenuPalette()
  const busy = pending.length > 0 || creating.length > 0
  const onUploadPage = pathname === routes.upload()

  // Closing, reloading or leaving the site would cut the transfers off; the browser only allows its
  // own prompt there.
  useEffect(() => {
    if (!busy) return
    const hold = (event: BeforeUnloadEvent) => event.preventDefault()
    window.addEventListener("beforeunload", hold)
    return () => window.removeEventListener("beforeunload", hold)
  }, [busy])

  // Finishing out of sight deserves a word; on the upload page the queue itself shows it.
  const wasBusy = useRef(false)
  useEffect(() => {
    if (wasBusy.current && !busy && !onUploadPage) {
      toast({ text: t("upload.dockAllDone") ?? undefined, icon: "success" })
    }
    wasBusy.current = busy
  }, [busy, onUploadPage, t])

  if (!busy || onUploadPage) return null
  const size = pending.reduce((sum, u) => sum + u.size, 0)
  const loaded = pending.reduce((sum, u) => sum + (u.loaded ?? 0), 0)
  const percent = size > 0 ? Math.floor((loaded / size) * 100) : 0
  const active = pending.filter((u) => u.loaded !== null)

  return (
    <div
      className="upload-dock"
      role="status"
      style={{ background: palette.bg, color: palette.text, borderColor: palette.border, boxShadow: palette.shadow }}
    >
      <button type="button" className="upload-dock-head" onClick={() => setExpanded((v) => !v)} aria-expanded={expanded}>
        <i className="fa fa-cloud-arrow-up" aria-hidden="true" />
        <span className="upload-dock-title">
          {pending.length > 0
            ? t("upload.dockUploading", { count: pending.length, percent })
            : t("upload.dockCreating", { count: creating.length })}
        </span>
        <i className={`fa ${expanded ? "fa-chevron-down" : "fa-chevron-up"}`} aria-hidden="true" />
      </button>
      <div className="upload-dock-bar" style={{ background: palette.separator }}>
        <div className="upload-dock-bar-fill" style={{ width: `${percent}%`, background: palette.hoverText }} />
      </div>
      {expanded && (
        <div className="upload-dock-body">
          <ul className="upload-dock-list">
            {active.slice(0, LISTED).map((u) => (
              <li key={u.key}>
                <span className="upload-dock-name" title={u.name}>
                  {u.name}
                </span>
                <span className="upload-dock-size">
                  {formatBytes(u.loaded ?? 0)} / {formatBytes(u.size)}
                </span>
              </li>
            ))}
            {creating.map((f) => (
              <li key={f.key}>
                <span className="upload-dock-name">
                  <i className="fa fa-cog fa-spin" aria-hidden="true" /> {t("upload.dockFolderCreating", { name: f.name })}
                </span>
              </li>
            ))}
          </ul>
          {pending.length > Math.min(active.length, LISTED) && (
            <p className="upload-dock-more">
              {t("upload.dockWaiting", { count: pending.length - Math.min(active.length, LISTED) })}
            </p>
          )}
          <button type="button" className="stdbtn upload-dock-open" onClick={() => navigate(routes.upload())}>
            {t("upload.dockOpenPage")}
          </button>
        </div>
      )}
    </div>
  )
}
