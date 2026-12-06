import type { TFunction } from "i18next"
import { useTranslation } from "react-i18next"

import type { RecycleMergeSummary } from "@/api/types"
import { formatDateTime, fromSeconds } from "@/lib/dateFormat"

/** One line per thing folding a recycled record in brings back (or brought back). */
export function mergeSummaryLines(summary: RecycleMergeSummary, t: TFunction): string[] {
  const lines: string[] = []
  if (summary.tags_added.length > 0) lines.push(t("recycleMerge.tags", { count: summary.tags_added.length }))
  if (summary.title) lines.push(t("recycleMerge.title", { title: summary.title }))
  if (summary.bookmarks > 0) lines.push(t("recycleMerge.bookmarks", { count: summary.bookmarks }))
  if (summary.categories > 0) lines.push(t("recycleMerge.categories", { count: summary.categories }))
  if (summary.stamps > 0) lines.push(t("recycleMerge.stamps", { count: summary.stamps }))
  if (summary.progress) lines.push(t("recycleMerge.progress", { page: summary.progress }))
  if (summary.patch) lines.push(t("recycleMerge.patch"))
  if (summary.replaced_source) lines.push(t("recycleMerge.sourceKept", { source: summary.replaced_source }))
  return lines
}

/** The summary as a short list, headed by when the old record was deleted. */
export function RecycleMergeSummaryList({ summary }: { summary: RecycleMergeSummary }) {
  const { t } = useTranslation()
  const lines = mergeSummaryLines(summary, t)
  return (
    <div style={{ textAlign: "left" }}>
      <div>{t("recycleMerge.deletedAt", { at: formatDateTime(fromSeconds(summary.deleted_at)) })}</div>
      {lines.length > 0 ? (
        <ul style={{ margin: "6px 0 0", paddingLeft: "1.4em" }}>
          {lines.map((line) => (
            <li key={line}>{line}</li>
          ))}
        </ul>
      ) : (
        <div style={{ marginTop: 6, opacity: 0.8 }}>{t("recycleMerge.nothing")}</div>
      )}
    </div>
  )
}
