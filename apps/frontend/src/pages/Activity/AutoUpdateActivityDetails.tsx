import type { CSSProperties, ReactNode } from "react"
import { useTranslation } from "react-i18next"
import { Link } from "react-router-dom"

import type { ActivityEntry, QueueError, RecycleMergeSummary } from "@/api/types"
import { formatDuration, useScheduleLabel } from "@/components/Display"
import { RecycleMergeSummaryList } from "@/components/Display/RecycleMergeSummary"
import { QueueErrorText } from "@/components/Layout"
import { formatDate, formatDateTime } from "@/lib/dateFormat"
import { routes } from "@/lib/routes"
import { FONT_SIZE_SM } from "@/theme"

export const AUTO_UPDATE_ACTION_TYPES = new Set([
  "auto_update.start",
  "auto_update.finish",
  "auto_update.set",
  "auto_update.off",
])

function scheduleOf(value: unknown): { at: string; every_hours: number } | null {
  if (!isRecord(value)) return null
  const at = str(value.at)
  const every = num(value.every_hours)
  return at && every ? { at, every_hours: every } : null
}

function isRecord(value: unknown): value is Record<string, unknown> {
  return typeof value === "object" && value !== null && !Array.isArray(value)
}

function str(value: unknown): string | undefined {
  return typeof value === "string" && value.length > 0 ? value : undefined
}

function num(value: unknown): number | undefined {
  return typeof value === "number" ? value : undefined
}

/** A queue error carried in an entry's `after.error`, when it has one. */
export function entryQueueError(entry: ActivityEntry): QueueError | undefined {
  const error = isRecord(entry.after) ? entry.after.error : undefined
  return isRecord(error) && typeof error.kind === "string" ? (error as unknown as QueueError) : undefined
}

const DL_STYLE: CSSProperties = {
  display: "grid",
  gridTemplateColumns: "auto 1fr",
  alignItems: "baseline",
  columnGap: 12,
  rowGap: 6,
  fontSize: FONT_SIZE_SM,
  margin: "16px 0 0",
}

function Rows({ rows }: { rows: [string, ReactNode][] }) {
  return (
    <dl style={DL_STYLE}>
      {rows.map(([label, value]) => (
        <div key={label} style={{ display: "contents" }}>
          <dt style={{ opacity: 0.65, whiteSpace: "nowrap" }}>{label}</dt>
          <dd style={{ margin: 0, wordBreak: "break-word" }}>{value}</dd>
        </div>
      ))}
    </dl>
  )
}

/** An archive's scheduled update: which archive, which revision, when, and how it ended. */
export function AutoUpdateActivityDetails({ entry }: { entry: ActivityEntry }) {
  const { t } = useTranslation()
  const scheduleLabel = useScheduleLabel()
  const after = isRecord(entry.after) ? entry.after : {}
  const rows: [string, ReactNode][] = []
  const add = (label: string, value: ReactNode) => {
    if (value !== undefined && value !== null && value !== "") rows.push([label, value])
  }

  // Turning it on, changing it or turning it off: the schedule before and after.
  if (entry.action_type === "auto_update.set" || entry.action_type === "auto_update.off") {
    const before = scheduleOf(entry.before)
    const now = scheduleOf(entry.after)
    if (before) add(t("activity.autoUpdate.previousSchedule"), scheduleLabel(before))
    if (now) add(t("activity.autoUpdate.schedule"), scheduleLabel(now))
    return <Rows rows={rows} />
  }

  const archiveId = str(after.auto_update)
  const fromTitle = str(after.from_title)
  const finished = entry.action_type === "auto_update.finish"
  // Once the update succeeded the old archive is gone; the link is to the one that replaced it.
  if (fromTitle) {
    add(
      t("activity.autoUpdate.archive"),
      !finished && archiveId ? <Link to={routes.reader(archiveId)}>{fromTitle}</Link> : fromTitle,
    )
  }
  const newest = isRecord(after.newest) ? after.newest : null
  if (newest) {
    const title = str(newest.title) ?? str(newest.source)
    const posted = str(newest.posted_at)
    add(
      t("activity.autoUpdate.newest"),
      title && (
        <>
          {title}
          {posted && <span style={{ opacity: 0.7 }}> · {t("activity.autoUpdate.posted", { date: formatDate(posted) })}</span>}
        </>
      ),
    )
  }
  const schedule = isRecord(after.schedule) ? after.schedule : null
  if (schedule && str(schedule.at) && num(schedule.every_hours)) {
    add(t("activity.autoUpdate.schedule"), scheduleLabel({ at: schedule.at as string, every_hours: schedule.every_hours as number }))
  }
  const checkedAt = num(after.checked_at)
  if (checkedAt) add(t("activity.autoUpdate.checkedAt"), formatDateTime(checkedAt * 1000))
  const url = str(after.url)
  if (url) {
    add(
      t("activity.downloadSource"),
      <a href={url} target="_blank" rel="noreferrer" style={{ wordBreak: "break-all" }}>
        {url}
      </a>,
    )
  }
  add(t("activity.downloadPlugin"), str(after.plugin_namespace))
  const startedAt = num(after.started_at)
  const finishedAt = num(after.finished_at)
  if (startedAt) add(t("activity.autoUpdate.startedAt"), formatDateTime(startedAt))
  if (finishedAt) add(t("activity.autoUpdate.finishedAt"), formatDateTime(finishedAt))
  if (startedAt && finishedAt && finishedAt >= startedAt) {
    add(t("activity.autoUpdate.duration"), formatDuration(finishedAt - startedAt))
  }
  const ids = Array.isArray(after.archive_ids) ? after.archive_ids.filter((id): id is string => typeof id === "string") : []
  if (finished && entry.outcome.status === "success" && ids.length > 0) {
    add(
      t("activity.autoUpdate.newArchive"),
      ids.map((id) => (
        <Link key={id} to={routes.reader(id)} style={{ display: "block" }}>
          {id === entry.target.id && entry.target.label ? entry.target.label : id}
        </Link>
      )),
    )
  }
  return <Rows rows={rows} />
}

/** A recycle-bin record folded into the library's copy of the same file. */
export function RecycleMergeActivityDetails({ entry }: { entry: ActivityEntry }) {
  const after = isRecord(entry.after) ? entry.after : {}
  const summary = after.merged_into_library as RecycleMergeSummary
  return (
    <div style={{ marginTop: 16, fontSize: FONT_SIZE_SM }}>
      <RecycleMergeSummaryList summary={summary} />
    </div>
  )
}

export function isRecycleMerge(entry: ActivityEntry): boolean {
  return isRecord(entry.after) && isRecord(entry.after.merged_into_library)
}

/** The failure reason, translated when the entry carries the queue's own error. */
export function FailureReason({ entry }: { entry: ActivityEntry }) {
  const { t } = useTranslation()
  const error = entryQueueError(entry)
  if (error) return <QueueErrorText error={error} />
  if (entry.outcome.status === "failure" && entry.outcome.reason === "cancelled" && AUTO_UPDATE_ACTION_TYPES.has(entry.action_type)) {
    return <>{t("activity.autoUpdate.cancelled")}</>
  }
  return <>{entry.outcome.status === "failure" ? entry.outcome.reason : null}</>
}
