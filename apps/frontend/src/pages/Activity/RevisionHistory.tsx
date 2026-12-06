import { useQuery } from "@tanstack/react-query"
import { useTranslation } from "react-i18next"
import { Link } from "react-router-dom"

import { fetchJson } from "@/api/client"
import type { ActivityEntry } from "@/api/types"
import { formatDate, formatDateTime, fromSeconds } from "@/lib/dateFormat"
import { routes } from "@/lib/routes"
import { FONT_SIZE_SM } from "@/theme"

import { ActivityChip } from "./ActivityChip"
import { outcomeColor } from "./activityColors"
import { replacedRevisions } from "./activityTarget"

export interface RevisionArchive {
  arcid: string
  title: string
  status: "in_library" | "recycled" | "deleted"
  added_at?: number | null
  removed_at?: number | null
  /** `recycled`, or the deletion journal's origin (`superseded`, `clean`, `single`, …). */
  removal?: string | null
  replaced_by?: { archive_id: string; title?: string | null } | null
}

export interface RevisionRow {
  source: string
  posted_at: string
  in_library: boolean
  archives: RevisionArchive[]
}

const REMOVALS = new Set(["recycled", "superseded", "clean", "single", "split"])

function formatTime(seconds: number | null | undefined): string {
  return seconds ? formatDateTime(fromSeconds(seconds)) : "—"
}

const ELLIPSIS: React.CSSProperties = { overflow: "hidden", textOverflow: "ellipsis", whiteSpace: "nowrap", minWidth: 0 }

/** One archive of a revision as label/value rows, like the record's own fields above. */
/** A chip beside one archive of a revision, e.g. "this ingest" or "current archive". */
export interface RevisionChip {
  label: string
  tone: "success" | "failure"
}

function ArchiveFacts({ archive, chip }: { archive: RevisionArchive; chip: RevisionChip | null }) {
  const { t } = useTranslation()
  const title = archive.title || archive.arcid
  const removal = REMOVALS.has(archive.removal ?? "") ? archive.removal : "other"
  return (
    <dl
      style={{
        display: "grid",
        gridTemplateColumns: "auto minmax(0, 1fr)",
        columnGap: 12,
        rowGap: 2,
        margin: "6px 0 0 12px",
        alignItems: "baseline",
      }}
    >
      <dt style={{ opacity: 0.65 }}>{t("activity.revisionArchive")}</dt>
      <dd style={{ margin: 0, display: "flex", alignItems: "baseline", gap: 6, minWidth: 0 }}>
        <span style={ELLIPSIS} title={title}>
          {archive.status === "in_library" ? <Link to={routes.reader(archive.arcid)}>{title}</Link> : title}
        </span>
        {chip && <ActivityChip color={outcomeColor(chip.tone)}>{chip.label}</ActivityChip>}
      </dd>
      <dt style={{ opacity: 0.65 }}>{t("activity.revisionAddedLabel")}</dt>
      <dd style={{ margin: 0 }}>{formatTime(archive.added_at)}</dd>
      {archive.status !== "in_library" && (
        <>
          <dt style={{ opacity: 0.65 }}>{t("activity.revisionRemovedLabel")}</dt>
          <dd style={{ margin: 0 }}>
            {t(`activity.revisionRemovalKind.${removal}`)} · {formatTime(archive.removed_at)}
          </dd>
        </>
      )}
      {archive.replaced_by && (
        <>
          <dt style={{ opacity: 0.65 }}>{t("activity.revisionReplacedByLabel")}</dt>
          <dd style={{ margin: 0, ...ELLIPSIS }} title={archive.replaced_by.title ?? archive.replaced_by.archive_id}>
            <Link to={routes.reader(archive.replaced_by.archive_id)}>
              {archive.replaced_by.title || archive.replaced_by.archive_id}
            </Link>
          </dd>
        </>
      )}
    </dl>
  )
}

/** Every revision of the work a "replaced older revision" record is about, as the library stood
 *  right after the record: in the library (green) or not (red), when it came in and how it left. */
export function RevisionHistory({ entry }: { entry: ActivityEntry }) {
  const { t } = useTranslation()
  const replaced = new Set(replacedRevisions(entry).map((r) => r.archive_id))
  const query = useQuery({
    queryKey: ["activity", entry.id, "revisions"],
    queryFn: () => fetchJson<{ revisions: RevisionRow[] }>(`/activity/${entry.id}/revisions`),
  })
  const rows = query.data?.revisions ?? []

  return (
    <div style={{ marginTop: 16 }}>
      <h3 style={{ fontSize: FONT_SIZE_SM, opacity: 0.65 }}>{t("activity.revisionHistory")}</h3>
      {query.isLoading ? (
        <div style={{ fontSize: FONT_SIZE_SM, opacity: 0.7 }}>{t("activity.revisionHistoryLoading")}</div>
      ) : rows.length === 0 ? (
        <div style={{ fontSize: FONT_SIZE_SM, opacity: 0.7 }}>{t("activity.revisionHistoryEmpty")}</div>
      ) : (
        <RevisionRows
          rows={rows}
          chipFor={(archive) =>
            archive.arcid === entry.target.id
              ? { label: t("activity.revisionThisIngest"), tone: "success" }
              : replaced.has(archive.arcid)
                ? { label: t("activity.revisionReplacedHere"), tone: "failure" }
                : null
          }
        />
      )}
    </div>
  )
}

/** Revisions newest first: in the library (green) or not (red), each with its archives. */
export function RevisionRows({
  rows,
  chipFor,
}: {
  rows: RevisionRow[]
  chipFor: (archive: RevisionArchive) => RevisionChip | null
}) {
  const { t } = useTranslation()
  return (
    <div style={{ display: "flex", flexDirection: "column", gap: 8, fontSize: FONT_SIZE_SM }}>
      {rows.map((row) => (
        <div key={row.source} style={{ borderTop: "1px solid rgba(128,128,128,0.25)", paddingTop: 6 }}>
          <div style={{ display: "flex", flexWrap: "wrap", alignItems: "center", gap: 8 }}>
            <ActivityChip color={outcomeColor(row.in_library ? "success" : "failure")}>
              {row.in_library ? t("activity.revisionInLibrary") : t("activity.revisionNotInLibrary")}
            </ActivityChip>
            <a href={`https://${row.source}`} target="_blank" rel="noreferrer">
              {row.source}
            </a>
            {row.posted_at && (
              // Right-aligned, so the dates of every revision line up in one column.
              <span style={{ opacity: 0.7, marginLeft: "auto", whiteSpace: "nowrap" }}>
                {t("activity.revisionPosted", { date: formatDate(row.posted_at) })}
              </span>
            )}
          </div>
          {row.archives.map((archive) => (
            <ArchiveFacts key={archive.arcid} archive={archive} chip={chipFor(archive)} />
          ))}
        </div>
      ))}
    </div>
  )
}
