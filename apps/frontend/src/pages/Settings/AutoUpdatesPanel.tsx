import type { TFunction } from "i18next"
import { type ReactNode, useState } from "react"
import { useTranslation } from "react-i18next"

import { useAutoUpdates, useDeleteAutoUpdate } from "@/api/hooks"
import type { AutoUpdate, AutoUpdateHistoryItem } from "@/api/types"
import { Popover, Tooltip } from "@/components/common-ui/Display"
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
                    <History entry={entry} when={when} />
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

/** What one history item says, in a few words or in full. */
function historyText(item: AutoUpdateHistoryItem, t: TFunction, full: boolean): ReactNode {
  switch (item.kind) {
    case "checked":
    case "missing":
      return t(`autoUpdate.state.${item.kind === "missing" ? "missing" : (item.detail ?? "unknown")}`)
    case "queued":
      return full && item.detail ? t("autoUpdate.history.queued", { title: item.detail }) : t("autoUpdate.short.downloading")
    case "queue_failed":
      return full && item.detail ? t("autoUpdate.queueFailed", { reason: item.detail }) : t("autoUpdate.short.queueFailed")
    case "failed":
      return full && item.error ? (
        <>
          {t("autoUpdate.short.failed")}: <QueueErrorText error={item.error} />
        </>
      ) : (
        t("autoUpdate.short.failed")
      )
    default:
      return t(`autoUpdate.short.${item.kind}`)
  }
}

/** The latest run in a few words, with the last ten behind a caret — the same popover the reader
 *  overview uses for revision history, so the row stays one line tall. */
function History({ entry, when }: { entry: AutoUpdate; when: (secs: number | null) => string }) {
  const { t } = useTranslation()
  const [open, setOpen] = useState(false)
  const latest = entry.history[0]
  if (!latest) return <span style={{ opacity: 0.7 }}>{t("autoUpdate.notYet")}</span>
  const summary = entry.pending ? t("autoUpdate.short.downloading") : historyText(latest, t, false)
  return (
    <span style={{ display: "inline-flex", alignItems: "center", gap: 6 }}>
      <span>{summary}</span>
      <Popover
        open={open}
        onOpenChange={setOpen}
        sideOffset={6}
        trigger={
          <button
            type="button"
            className="stdbtn"
            style={ICON_BUTTON_STYLE}
            aria-label={t("autoUpdate.details")}
            title={t("autoUpdate.details")}
          >
            <i
              className="fa fa-fw fa-caret-down"
              aria-hidden="true"
              style={{ transform: open ? "rotate(180deg)" : undefined, transition: "transform 0.2s ease" }}
            ></i>
          </button>
        }
      >
        <ol style={{ margin: 0, padding: "10px 12px", listStyle: "none", textAlign: "left", maxWidth: "min(380px, calc(100vw - 24px))", lineHeight: 1.6 }}>
          {entry.history.map((item, index) => (
            <li key={`${item.at}-${index}`} style={{ display: "flex", gap: 10 }}>
              <span style={{ opacity: 0.7, whiteSpace: "nowrap" }}>{when(item.at)}</span>
              <span style={{ whiteSpace: "normal" }}>
                {historyText(item, t, true)}
                {item.count > 1 && <span style={{ opacity: 0.7 }}> {t("autoUpdate.history.times", { count: item.count })}</span>}
              </span>
            </li>
          ))}
        </ol>
      </Popover>
    </span>
  )
}
