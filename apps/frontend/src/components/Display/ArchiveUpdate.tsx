import { useQuery } from "@tanstack/react-query"
import { createContext, type ReactNode, useContext, useState } from "react"
import { useTranslation } from "react-i18next"
import { FaCircleUp } from "react-icons/fa6"

import { fetchJson } from "@/api/client"
import { useArchiveAutoUpdate, useArchiveMetadata, useArchiveUpdates, useDownloadNewerRevision, useSettings, useTankoubonFull } from "@/api/hooks"
import type { ArchiveUpdate } from "@/api/types"
import { Disclosure, Popover, Tooltip } from "@/components/common-ui/Display"
import { Link } from "@/components/common-ui/Link"
import { confirmDialog } from "@/dialog"
import { formatDate } from "@/lib/dateFormat"
import { routes } from "@/lib/routes"
import { type RevisionRow,RevisionRows } from "@/pages/Activity/RevisionHistory"
import { FONT_SIZE_SM, Z_OVERLAY_ABOVE_LEGACY_MODAL, Z_TOOLTIP_ABOVE_OVERLAYS } from "@/theme"
import { toast } from "@/toast"

import { AutoUpdateControl, useScheduleLabel } from "./AutoUpdate"

const ArchiveUpdatesContext = createContext<Record<string, ArchiveUpdate> | undefined>(undefined)

/** The revision state of one archive, for a caller that renders the mark itself. */
export function useArchiveUpdate(id: string): ArchiveUpdate | undefined {
  return useContext(ArchiveUpdatesContext)?.[id]
}

/** Asks once for every archive in `ids` (one page of library results) and hands each card its
 *  answer through {@link UpdateBadge}. */
export function ArchiveUpdatesProvider({
  ids,
  enabled,
  children,
}: {
  ids: string[]
  enabled: boolean
  children: ReactNode
}) {
  const updates = useArchiveUpdates(ids, enabled)
  return <ArchiveUpdatesContext.Provider value={updates.data}>{children}</ArchiveUpdatesContext.Provider>
}

/** "Name (posted 2026-11-27)", the date in the settings' timezone. */
function useNewestLabel(update: ArchiveUpdate): string {
  const { t } = useTranslation()
  // Read so the label redraws in the Settings zone once it has loaded.
  useSettings()
  const newest = update.newest
  if (!newest) return ""
  const name = newest.title || newest.source
  const date = newest.posted_at ? formatDate(newest.posted_at) : null
  return date ? t("revision.titleWithDate", { title: name, date }) : name
}

/** Asks, then queues and starts the newest revision. */
function useOfferDownload(update: ArchiveUpdate, label: string) {
  const { t } = useTranslation()
  const download = useDownloadNewerRevision()
  const offer = async () => {
    const message = (
      <>
        {t("revision.newerAvailable", { title: label })}
        <br />
        <br />
        {t("revision.confirmDownload")}
      </>
    )
    if (!(await confirmDialog(message))) return
    download.mutate(update, {
      onSuccess: () => toast({ text: t("revision.queued") ?? undefined, icon: "success" }),
      onError: (e) =>
        toast({ text: t("revision.queueFailed", { reason: e instanceof Error ? e.message : String(e) }) ?? undefined, icon: "error" }),
    })
  }
  return { offer, pending: download.isPending }
}

/** A small "newer version on the site" button beside a library title. Nothing for any other state:
 *  `unknown` is never shown as up to date, and nothing is shown for it either. */
export function UpdateBadge({ id }: { id: string }) {
  const update = useContext(ArchiveUpdatesContext)?.[id]
  if (update?.members) return <TankOutdatedBadge update={update} />
  if (update?.state !== "outdated" || !update.newest) return null
  return <OutdatedBadge update={update} />
}

/** A tankoubon card says how many of its members have a newer revision. The per-member buttons
 *  live in the tank's overview, which is where the member list is. */
function TankOutdatedBadge({ update }: { update: ArchiveUpdate }) {
  const { t } = useTranslation()
  const outdated = update.members?.filter((m) => m.state === "outdated") ?? []
  const count = update.outdated_count ?? outdated.length
  if (count === 0) return null
  const listed = outdated
    .map((m) => m.newest?.title ?? m.id)
    .slice(0, 2)
    .join(t("revision.memberSeparator") ?? ", ")
  const names = outdated.length > 2 ? `${listed}…` : listed
  const text = t("revision.tankMembersOutdatedMore", { count, names })
  return (
    <Tooltip label={text} wrapperStyle={{ display: "inline-block", verticalAlign: "middle", whiteSpace: "nowrap", lineHeight: 1 }}>
      <span
        className="revision-update-badge archive-mark"
        role="img"
        aria-label={text}
        style={{ gap: 2, paddingInline: 1 }}
      >
        <FaCircleUp size="1em" aria-hidden="true" />
        <span style={{ marginLeft: 2, fontSize: 11, lineHeight: 1 }}>{count}</span>
      </span>
    </Tooltip>
  )
}

/** The tank overview's member updates: one line per volume with revisions (see
 *  {@link TankMemberRevision}), headed by how many have a newer one. Nothing when none has
 *  revisions at all. */
export function TankMemberUpdates({ tankId }: { tankId: string }) {
  const { t } = useTranslation()
  const full = useTankoubonFull(tankId)
  const members = full.data?.result.full_data ?? []
  const updates = useArchiveUpdates(members.map((m) => m.arcid), true, true)
  const shown = members.flatMap((member) => {
    const update = updates.data?.[member.arcid]
    return update && (update.state === "outdated" || update.versioned) ? [{ member, update }] : []
  })
  if (shown.length === 0) return null
  const outdated = shown.filter(({ update }) => update.state === "outdated" && update.newest).length
  return (
    <div className="revision-update-notice" style={{ fontSize: FONT_SIZE_SM }}>
      {outdated > 0 && (
        <div className="revision-update-notice-head">
          <FaCircleUp className="revision-update-notice-icon" size="1em" aria-hidden="true" />
          <span>{t("revision.tankMembersOutdated", { count: outdated })}</span>
        </div>
      )}
      <div style={{ display: "flex", flexDirection: "column", gap: 4 }}>
        {shown.map(({ member, update }) => (
          <TankMemberRevision key={member.arcid} archiveId={member.arcid} title={member.title} update={update} />
        ))}
      </div>
    </div>
  )
}

function OutdatedBadge({ update }: { update: ArchiveUpdate }) {
  const { t } = useTranslation()
  const label = useNewestLabel(update)
  const { offer, pending } = useOfferDownload(update, label)
  const text = t("revision.newerAvailable", { title: label })
  return (
    <Tooltip label={text} wrapperStyle={{ display: "inline-block", verticalAlign: "middle", whiteSpace: "nowrap", lineHeight: 1 }}>
      <button
        type="button"
        className="revision-update-badge archive-mark"
        style={{ paddingInline: 1 }}
        aria-label={text}
        disabled={pending}
        onClick={(e) => {
          // Inside the card's link: the badge is its own action, not "open the archive".
          e.preventDefault()
          e.stopPropagation()
          void offer()
        }}
      >
        <FaCircleUp size="1em" aria-hidden="true" />
      </button>
    </Tooltip>
  )
}

/** The overview's line about the site's newer revision, with the button that downloads it. */
export function RevisionUpdateNotice({ archiveId }: { archiveId: string }) {
  const update = useArchiveUpdates([archiveId], true, true).data?.[archiveId]
  if (!update) return null
  // An older revision kept beside a newer one: never "update me", only where the newer one is.
  if (update.state === "newer_in_library") {
    return update.newer_archive ? <NewerInLibraryNotice archiveId={update.newer_archive} /> : null
  }
  return <RevisionUpdateBody archiveId={archiveId} update={update} />
}

/** One volume of a tank's notice on one line — title, a mark for a newer revision, its automatic
 *  update's schedule, history and download — with the revision line and the automatic-update
 *  setting folded under it. */
function TankMemberRevision({ archiveId, title, update }: { archiveId: string; title: string; update: ArchiveUpdate }) {
  const { t } = useTranslation()
  const autoUpdate = useArchiveAutoUpdate(archiveId)
  const scheduleLabel = useScheduleLabel()
  const outdated = update.state === "outdated" && update.newest ? update : null
  const newerText = t("revision.newerAvailable", { title: useNewestLabel(update) })
  return (
    <Disclosure
      summary={
        <>
          <span className="revision-update-member-title" title={title}>
            {title}
          </span>
          {outdated && (
            <span className="flex-none" role="img" title={newerText} aria-label={newerText}>
              <FaCircleUp size="1em" aria-hidden="true" style={{ verticalAlign: "-0.125em" }} />
            </span>
          )}
          {autoUpdate.data && (
            <span className="flex-none" style={{ opacity: 0.75 }}>
              <i className="fa fa-clock" aria-hidden="true"></i> {scheduleLabel(autoUpdate.data)}
            </span>
          )}
        </>
      }
      actions={
        <span className={outdated ? "revision-update-notice-buttons is-joined" : "revision-update-notice-buttons"}>
          <RevisionHistoryButton archiveId={archiveId} update={update} labelled={!outdated} />
          {outdated && <DownloadNewerButton update={outdated} />}
        </span>
      }
    >
      <div style={{ display: "flex", flexDirection: "column", gap: 6 }}>
        {outdated ? (
          <OutdatedHead update={outdated} />
        ) : (
          <div className="revision-update-notice-head" style={{ opacity: 0.8 }}>
            <i className="fa fa-circle-check" aria-hidden="true"></i>
            <span>{t(update.state === "current" ? "autoUpdate.current" : "autoUpdate.unknown")}</span>
          </div>
        )}
        <AutoUpdateControl archiveId={archiveId} />
      </div>
    </Disclosure>
  )
}

/** One archive's revision state, automatic-update setting, history and download button. */
function RevisionUpdateBody({ archiveId, update }: { archiveId: string; update: ArchiveUpdate }) {
  const { t } = useTranslation()
  const autoUpdate = useArchiveAutoUpdate(archiveId)
  // A gallery that never had another revision is a one-off: nothing to show until the site posts a
  // newer one. An automatic update already set stays visible, or there would be no way to turn it off.
  if (update.state !== "outdated" && !update.versioned && !update.history_pending && !autoUpdate.data) return null
  if (update.state === "newer_in_library") return null
  const outdated = update.state === "outdated" && update.newest ? update : null
  return (
    <div className="revision-update-notice" style={{ fontSize: FONT_SIZE_SM }}>
      {outdated ? (
        <OutdatedHead update={outdated} />
      ) : (
        <div className="revision-update-notice-head" style={{ opacity: 0.8 }}>
          <i className="fa fa-circle-check" aria-hidden="true"></i>
          <span>{t(update.state === "current" ? "autoUpdate.current" : "autoUpdate.unknown")}</span>
        </div>
      )}
      <div className="revision-update-notice-actions">
        <AutoUpdateControl archiveId={archiveId} />
        {/* With a download button the history is its caret, joined on its left; otherwise a
            labelled button. */}
        <span className={outdated ? "revision-update-notice-buttons is-joined" : "revision-update-notice-buttons"}>
          <RevisionHistoryButton archiveId={archiveId} update={update} labelled={!outdated} />
          {outdated && <DownloadNewerButton update={outdated} />}
        </span>
      </div>
    </div>
  )
}

/** The archive's revision history in a popover: a caret joined to a download button's left, or a
 *  labelled button when there is nothing to download. A popover, so opening it never pushes the
 *  overview down. */
function RevisionHistoryButton({ archiveId, update, labelled }: { archiveId: string; update: ArchiveUpdate; labelled: boolean }) {
  const { t } = useTranslation()
  const [open, setOpen] = useState(false)
  return (
    <Popover
      open={open}
      onOpenChange={setOpen}
      sideOffset={8}
      // The reader overview is a legacy overlay at z-index 9000.
      zIndex={Z_OVERLAY_ABOVE_LEGACY_MODAL}
      trigger={
        <button
          type="button"
          className="stdbtn revision-history-caret"
          aria-label={t("revision.history")}
          title={t("revision.history")}
        >
          {labelled && <>{t("revision.history")} </>}
          <i
            className="fa fa-fw fa-caret-down"
            aria-hidden="true"
            // One caret turned over, as the home page's carousel header does.
            style={{ transform: open ? "rotate(180deg)" : undefined, transition: "transform 0.2s ease" }}
          ></i>
        </button>
      }
    >
      <div className="revision-history-popup">
        <ArchiveRevisionHistory archiveId={archiveId} update={update} />
      </div>
    </Popover>
  )
}

/** The archive's version chain as the library holds it now, with the site's newest revision on top
 *  when the chain (recorded at download time) does not know it yet. */
function ArchiveRevisionHistory({ archiveId, update }: { archiveId: string; update: ArchiveUpdate }) {
  const { t } = useTranslation()
  const query = useQuery({
    queryKey: ["archive-revisions", archiveId],
    queryFn: () => fetchJson<{ revisions: RevisionRow[] }>(`/archives/${encodeURIComponent(archiveId)}/revisions`),
    refetchInterval: (q) => (update.history_pending && (q.state.data?.revisions.length ?? 0) === 0 ? 2000 : false),
  })
  const rows = [...(query.data?.revisions ?? [])]
  if (query.isPending || (rows.length === 0 && update.history_pending)) {
    return <div style={{ opacity: 0.7 }}>{t("activity.revisionHistoryLoading")}</div>
  }
  const newest = update.newest
  if (newest && !rows.some((row) => row.source === newest.source)) {
    rows.unshift({ source: newest.source, posted_at: newest.posted_at ?? "", in_library: false, archives: [] })
  }
  if (rows.length === 0) return <div style={{ opacity: 0.7 }}>{t("revision.historyEmpty")}</div>
  return (
    <RevisionRows
      rows={rows}
      chipFor={(archive) => (archive.arcid === archiveId ? { label: t("revision.thisArchive"), tone: "success" } : null)}
    />
  )
}

function OutdatedHead({ update }: { update: ArchiveUpdate }) {
  const { t } = useTranslation()
  const label = useNewestLabel(update)
  return (
    <div className="revision-update-notice-head">
      <FaCircleUp className="revision-update-notice-icon" size="1em" aria-hidden="true" />
      <span>{t("revision.newerAvailable", { title: label })}</span>
    </div>
  )
}

function DownloadNewerButton({ update }: { update: ArchiveUpdate }) {
  const { t } = useTranslation()
  const label = useNewestLabel(update)
  const { offer, pending } = useOfferDownload(update, label)
  return (
    <Tooltip label={t("revision.download")} zIndex={Z_TOOLTIP_ABOVE_OVERLAYS}>
      <button
        type="button"
        className="stdbtn revision-download-button"
        aria-label={t("revision.download")}
        disabled={pending}
        onClick={() => void offer()}
      >
        <i className="fa fa-download" aria-hidden="true"></i>
      </button>
    </Tooltip>
  )
}

/** An older revision kept beside a newer one: it is not checked for updates; the newest revision in
 *  the library is where updating happens. */
function NewerInLibraryNotice({ archiveId }: { archiveId: string }) {
  const { t } = useTranslation()
  const newer = useArchiveMetadata(archiveId)
  return (
    <div className="revision-update-notice" style={{ fontSize: FONT_SIZE_SM }}>
      <div className="revision-update-notice-head">
        <i className="fa fa-code-branch" aria-hidden="true"></i>
        <span>
          {t("revision.keptOlder")} <Link to={routes.reader(archiveId)}>{newer.data?.title ?? archiveId}</Link>
        </span>
      </div>
    </div>
  )
}

/** For the statistics modal: how many revisions the work has, which one this archive is, whether
 *  it is the newest, and the version list behind a caret. Nothing for a work with one revision. */
export function VersionSummary({ archiveId }: { archiveId: string }) {
  const { t } = useTranslation()
  const [open, setOpen] = useState(false)
  const update = useArchiveUpdates([archiveId], true, true).data?.[archiveId]
  const query = useQuery({
    queryKey: ["archive-revisions", archiveId],
    queryFn: () => fetchJson<{ revisions: RevisionRow[] }>(`/archives/${encodeURIComponent(archiveId)}/revisions`),
    refetchInterval: (q) =>
      update?.history_pending && (q.state.data?.revisions.length ?? 0) < 2 ? 2000 : false,
  })
  const rows = [...(query.data?.revisions ?? [])]
  const newest = update?.newest
  if (newest && !rows.some((row) => row.source === newest.source)) {
    rows.unshift({ source: newest.source, posted_at: newest.posted_at ?? "", in_library: false, archives: [] })
  }
  if (query.isPending || (update?.history_pending && rows.length < 2)) {
    return <p style={{ opacity: 0.7 }}>{t("common.loading")}</p>
  }
  if (rows.length < 2) return <p style={{ opacity: 0.7 }}>{t("versionSummary.single")}</p>
  const position = rows.findIndex((row) => row.archives.some((a) => a.arcid === archiveId)) + 1
  const status =
    update?.state === "outdated" || update?.state === "newer_in_library" || position > 1
      ? t("versionSummary.older")
      : update?.state === "unknown"
        ? t("autoUpdate.unknown")
        : t("versionSummary.newest")
  return (
    <div style={{ display: "flex", flexWrap: "wrap", alignItems: "center", gap: 8 }}>
      <span>
        {t("versionSummary.count", { count: rows.length })}
        {position > 0 && <> · {t("versionSummary.position", { n: position })}</>} · <b>{status}</b>
      </span>
      <Popover
        open={open}
        onOpenChange={setOpen}
        sideOffset={8}
        zIndex={Z_OVERLAY_ABOVE_LEGACY_MODAL}
        trigger={
          <button type="button" className="stdbtn revision-history-caret" aria-label={t("revision.history")}>
            {t("revision.history")}{" "}
            <i
              className="fa fa-fw fa-caret-down"
              aria-hidden="true"
              style={{ transform: open ? "rotate(180deg)" : undefined, transition: "transform 0.2s ease" }}
            ></i>
          </button>
        }
      >
        <div className="revision-history-popup">
          <RevisionRows
            rows={rows}
            chipFor={(archive) => (archive.arcid === archiveId ? { label: t("revision.thisArchive"), tone: "success" } : null)}
          />
        </div>
      </Popover>
    </div>
  )
}
