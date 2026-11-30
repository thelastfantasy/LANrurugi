import { useQuery } from "@tanstack/react-query"
import { useTranslation } from "react-i18next"
import { Link } from "react-router-dom"

import { fetchJson } from "@/api/client"
import type { ActivityEntry } from "@/api/types"
import { routes } from "@/lib/routes"
import { FONT_SIZE_SM } from "@/theme"

import { ActivityChip } from "./ActivityChip"
import { outcomeColor } from "./activityColors"
import { replacedRevisions } from "./activityTarget"

interface RevisionArchive {
  arcid: string
  title: string
  status: "in_library" | "recycled" | "deleted"
  added_at?: number | null
  removed_at?: number | null
  /** `recycled`, or the deletion journal's origin (`superseded`, `clean`, `single`, …). */
  removal?: string | null
  replaced_by?: { archive_id: string; title?: string | null } | null
}

interface RevisionRow {
  source: string
  posted_at: string
  in_library: boolean
  archives: RevisionArchive[]
}

const REMOVALS = new Set(["recycled", "superseded", "clean", "single", "split"])

function formatTime(seconds: number | null | undefined, language: string): string {
  return seconds ? new Date(seconds * 1000).toLocaleString(language) : "—"
}

/** Every revision of the work a "replaced older revision" record is about, as the library stood
 *  right after the record: in the library (green) or not (red), when it came in and how it left. */
export function RevisionHistory({ entry }: { entry: ActivityEntry }) {
  const { t, i18n } = useTranslation()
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
                <span style={{ opacity: 0.7 }}>
                  {t("activity.revisionPosted", { date: row.posted_at.slice(0, 10) })}
                </span>
              </div>
              {row.archives.map((archive) => (
                <div key={archive.arcid} style={{ marginTop: 4, paddingLeft: 12, opacity: archive.status === "in_library" ? 1 : 0.8 }}>
                  {archive.status === "in_library" ? (
                    <Link to={routes.reader(archive.arcid)}>{archive.title || archive.arcid}</Link>
                  ) : (
                    <span>{archive.title || archive.arcid}</span>
                  )}
                  {archive.arcid === entry.target.id && (
                    <span style={{ opacity: 0.7 }}> · {t("activity.revisionThisIngest")}</span>
                  )}
                  {replaced.has(archive.arcid) && (
                    <span style={{ opacity: 0.7 }}> · {t("activity.revisionReplacedHere")}</span>
                  )}
                  <div style={{ opacity: 0.75 }}>
                    {t("activity.revisionAdded", { time: formatTime(archive.added_at, i18n.language) })}
                    {archive.status !== "in_library" && (
                      <>
                        {" · "}
                        {t(
                          `activity.revisionRemoval.${REMOVALS.has(archive.removal ?? "") ? archive.removal : "other"}`,
                          { time: formatTime(archive.removed_at, i18n.language) },
                        )}
                        {archive.replaced_by && (
                          <>
                            {" "}
                            {t("activity.revisionReplacedBy")}{" "}
                            <Link to={routes.reader(archive.replaced_by.archive_id)}>
                              {archive.replaced_by.title || archive.replaced_by.archive_id}
                            </Link>
                          </>
                        )}
                      </>
                    )}
                  </div>
                </div>
              ))}
            </div>
          ))}
        </div>
      )}
    </div>
  )
}
