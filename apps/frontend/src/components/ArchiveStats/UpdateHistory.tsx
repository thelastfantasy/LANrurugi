import { useMemo } from "react"
import { useTranslation } from "react-i18next"

import { useActivity, useArchivesMetadata } from "@/api/hooks"
import type { ActivityEntry } from "@/api/types"
import { formatDateTime, fromSeconds } from "@/lib/dateFormat"
import { actionTypeLabel } from "@/pages/Activity/activityTarget"
import { OperationDescription } from "@/pages/Activity/OperationDescription"

/** Entry types that describe an archive's own history (stats modal timeline). */
const ARCHIVE_HISTORY_TYPES = [
  "archive.metadata_update",
  "archive.duplicate_pages_delete",
  "archive.rename",
  "archive.rating_update",
  "archive.toc_add",
  "archive.toc_update",
  "archive.toc_remove",
  "archive.ingest",
  "archive.replace",
  "archive.upload",
  "archive.patch_create",
  "archive.patch_delete",
  "archive.patch_unreadable",
  "metadata_plugin.autorun",
]

const TANKOUBON_HISTORY_TYPES = [
  "tankoubon.create",
  "tankoubon.metadata_update",
  "tankoubon.rename",
  "tankoubon.rating_update",
  "tankoubon.member_add",
  "tankoubon.member_remove",
  "tankoubon.member_replace",
  "tankoubon.member_split",
]

/** Archive ids mentioned by a Tankoubon history entry, so member names can be shown instead of
 *  raw ids (old entries only stored ids; newer ones carry a title snapshot in the payload too). */
function collectMemberIds(entries: ActivityEntry[]): string[] {
  const ids = new Set<string>()
  for (const entry of entries) {
    const payload =
      entry.action_type === "tankoubon.member_add"
        ? entry.after
        : entry.action_type === "tankoubon.member_remove"
          ? entry.before
          : entry.action_type === "tankoubon.metadata_update" ||
              entry.action_type === "tankoubon.member_replace" ||
              entry.action_type === "tankoubon.member_split" ||
              entry.action_type === "tankoubon.create"
            ? entry.after
            : null
    if (!payload || typeof payload !== "object") continue
    const record = payload as Record<string, unknown>
    if (typeof record.archive === "string") ids.add(record.archive)
    for (const key of ["members_added", "members_removed"] as const) {
      for (const id of Array.isArray(record[key]) ? record[key] : []) {
        if (typeof id === "string") ids.add(id)
      }
    }
    if (Array.isArray(record.chapter_names_changed)) {
      for (const change of record.chapter_names_changed) {
        if (change && typeof change === "object" && "id" in change) {
          const id = (change as { id: unknown }).id
          if (typeof id === "string") ids.add(id)
        }
      }
    }
  }
  return [...ids]
}

/** Update timeline for an archive or Tankoubon: manual/automatic tag edits, scrapes with their
 * arguments, member/chapter changes, title and summary edits. */
export function UpdateHistory({ id }: { id: string }) {
  const { t } = useTranslation()
  const isTank = id.startsWith("TANK_")
  const history = useActivity({
    targetKind: isTank ? "tankoubon" : "archive",
    targetId: id,
    actionTypes: isTank ? TANKOUBON_HISTORY_TYPES : ARCHIVE_HISTORY_TYPES,
    limit: 100,
  })
  const entries = history.data?.entries
  const memberIds = useMemo(
    () => (isTank && entries ? collectMemberIds(entries) : []),
    [isTank, entries],
  )
  const memberMetadata = useArchivesMetadata(memberIds)
  const archiveTitles = useMemo(() => {
    const titles = new Map<string, string>()
    memberIds.forEach((id, index) => {
      const title = memberMetadata[index]?.data?.title
      if (title) titles.set(id, title)
    })
    return titles
  }, [memberIds, memberMetadata])

  return (
    <>
      <h3 style={{ margin: "12px 0 4px", fontSize: "1em" }}>{t("activity.historyTitle")}</h3>
      {history.isPending ? (
        <p>{t("common.loading")}</p>
      ) : history.isError ? (
        <p className="update-history-empty">{t("activity.historyLoadFailed")}</p>
      ) : (entries?.length ?? 0) === 0 ? (
        <p className="update-history-empty">{t("activity.historyEmpty")}</p>
      ) : (
        <ol className="update-history">
          {(entries ?? []).map((entry) => (
            <li key={entry.id} className="update-history-item">
              <time className="update-history-time" dateTime={new Date(entry.timestamp * 1000).toISOString()}>
                {formatDateTime(fromSeconds(entry.timestamp))}
              </time>
              <div className="update-history-body">
                <div className="update-history-action">
                  <span>{actionTypeLabel(t, entry.action_type)}</span>
                  {entry.auto_or_manual === "automatic" && (
                    <span className="update-history-tag">{t("activity.historyAutomatic")}</span>
                  )}
                  {entry.outcome.status === "failure" && (
                    <span className="update-history-tag update-history-failed">
                      {t("activity.outcomeFailure")}
                    </span>
                  )}
                </div>
                <div className="update-history-desc">
                  <OperationDescription entry={entry} archiveTitles={archiveTitles} />
                </div>
              </div>
            </li>
          ))}
        </ol>
      )}
    </>
  )
}
