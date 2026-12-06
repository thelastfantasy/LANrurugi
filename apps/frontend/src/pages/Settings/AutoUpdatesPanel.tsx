import { useState } from "react"
import { useTranslation } from "react-i18next"

import { useAutoUpdates, useDeleteAutoUpdate } from "@/api/hooks"
import type { AutoUpdate } from "@/api/types"
import { Tooltip } from "@/components/common-ui/Display"
import { Link } from "@/components/common-ui/Link"
import { AutoUpdateScheduleModal, useFormatInstant, useScheduleLabel } from "@/components/Display"
import { QueueErrorText } from "@/components/Layout"
import { confirmDialog } from "@/dialog"
import { routes } from "@/lib/routes"
import { ICON_BUTTON_STYLE } from "@/pages/Upload/shared"

/** Every column is only as wide as its content, so the cells carry their own gap. */
const CELL: React.CSSProperties = { padding: "4px 8px", textAlign: "left" }

/** Archives with an automatic update, under the subscriptions section: not a subscription, but the
 *  same "fetch new works on a schedule" idea, so this is where one looks for it. */
export function AutoUpdatesPanel() {
  const { t } = useTranslation()
  const list = useAutoUpdates()
  const remove = useDeleteAutoUpdate()
  const label = useScheduleLabel()
  const when = useFormatInstant()
  const [editing, setEditing] = useState<AutoUpdate | null>(null)
  const entries = list.data ?? []

  return (
    <div style={{ marginTop: 24 }}>
      <h3 className="ih" style={{ fontSize: "1.1em", margin: "0 0 10px" }}>
        {t("autoUpdate.sectionTitle")}
      </h3>
      {list.isPending ? null : entries.length === 0 ? (
        <p style={{ opacity: 0.8 }}>{t("autoUpdate.none")}</p>
      ) : (
        // Same shell as the subscription list above: its own horizontal scrollbar on a narrow screen.
        <div className="settings-table-scroll">
          {/* `table.itg` is `table-layout: fixed`, which splits the width evenly whatever the cells
              hold. Sized by content instead: short columns stay short, the title takes the rest. */}
          <table className="itg" style={{ minWidth: 640, tableLayout: "auto" }}>
            <thead>
              <tr className="jtr0">
                <th style={CELL}>{t("autoUpdate.colTitle")}</th>
                <th style={CELL}>{t("autoUpdate.colSchedule")}</th>
                <th style={CELL}>{t("autoUpdate.colNext")}</th>
                <th style={CELL}>{t("autoUpdate.colLast")}</th>
                <th style={CELL} />
              </tr>
            </thead>
            <tbody>
              {entries.map((entry) => (
                <tr key={entry.archive_id} className="gtr1">
                  <td style={{ ...CELL, wordBreak: "break-word" }}>
                    <Link to={routes.reader(entry.archive_id)}>{entry.title ?? entry.archive_id}</Link>
                  </td>
                  <td style={{ ...CELL, width: "1%", whiteSpace: "nowrap" }}>{label(entry)}</td>
                  <td style={{ ...CELL, width: "1%", whiteSpace: "nowrap" }}>{when(entry.next_run)}</td>
                  {/* Content-wide like the columns beside it, so all spare width goes to the title. */}
                  <td style={{ ...CELL, width: "1%", whiteSpace: "nowrap" }}>
                    <LastResult entry={entry} when={when} />
                  </td>
                  <td style={{ ...CELL, width: "1%", whiteSpace: "nowrap" }}>
                    <Tooltip label={t("autoUpdate.edit")}>
                      <button
                        type="button"
                        className="stdbtn"
                        style={ICON_BUTTON_STYLE}
                        aria-label={t("autoUpdate.edit")}
                        onClick={() => setEditing(entry)}
                      >
                        <i className="fa fa-pen" aria-hidden="true"></i>
                      </button>
                    </Tooltip>{" "}
                    <Tooltip label={t("autoUpdate.remove")}>
                      <button
                        type="button"
                        className="stdbtn"
                        style={ICON_BUTTON_STYLE}
                        aria-label={t("autoUpdate.remove")}
                        disabled={remove.isPending}
                        onClick={async () => {
                          const title = entry.title ?? entry.archive_id
                          if (await confirmDialog(t("autoUpdate.confirmRemove", { title }), true)) {
                            remove.mutate(entry.archive_id)
                          }
                        }}
                      >
                        <i className="fa fa-times" aria-hidden="true"></i>
                      </button>
                    </Tooltip>
                  </td>
                </tr>
              ))}
            </tbody>
          </table>
        </div>
      )}
      {editing && (
        <AutoUpdateScheduleModal archiveId={editing.archive_id} initial={editing} onClose={() => setEditing(null)} />
      )}
    </div>
  )
}

function LastResult({ entry, when }: { entry: AutoUpdate; when: (secs: number | null) => string }) {
  const { t } = useTranslation()
  if (!entry.last_checked_at || !entry.last_state) return <span style={{ opacity: 0.7 }}>{t("autoUpdate.notYet")}</span>
  return (
    <>
      <div>
        {t(`autoUpdate.state.${entry.last_state ?? "unknown"}`)}
        <span style={{ opacity: 0.7 }}> · {when(entry.last_checked_at)}</span>
      </div>
      {entry.last_queued_at && (
        // A failure's reason can be long: it wraps, at a readable width.
        <div style={{ opacity: 0.8, whiteSpace: "normal", minWidth: 200 }}>
          {entry.last_error
            ? t("autoUpdate.queueFailed", { reason: entry.last_error })
            : t(entry.pending ? "autoUpdate.downloading" : "autoUpdate.queued", { time: when(entry.last_queued_at) })}
        </div>
      )}
      {!entry.pending && entry.last_result && (entry.last_result_at ?? 0) >= (entry.last_queued_at ?? 0) && (
        <div style={{ opacity: 0.8, whiteSpace: "normal", minWidth: 200 }}>
          {entry.last_result === "done" && t("autoUpdate.resultDone", { time: when(entry.last_result_at) })}
          {entry.last_result === "cancelled" && t("autoUpdate.resultCancelled", { time: when(entry.last_result_at) })}
          {entry.last_result === "failed" && (
            <>
              {t("autoUpdate.resultFailed", { time: when(entry.last_result_at) })}
              {entry.last_result_error && (
                <>
                  {" "}
                  <QueueErrorText error={entry.last_result_error} />
                </>
              )}
            </>
          )}
        </div>
      )}
    </>
  )
}
