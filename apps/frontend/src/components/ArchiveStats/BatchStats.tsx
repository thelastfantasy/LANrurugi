import { useState } from "react"
import { useTranslation } from "react-i18next"

import { useBatchStats } from "@/api/hooks"
import type { StatsByKind, StatsWindow } from "@/api/types"
import { AccordionRow } from "@/components/common-ui/Display"
import { Tabs } from "@/components/common-ui/Tabs"
import { formatBytes } from "@/lib/formatBytes"

import { ArchiveInfoList, infoFields } from "./ArchiveInfo"
import { formatDwell } from "./format"
import { ExportButtons, StatsModal, useWindowTabs } from "./StatsModal"

function KindSplit({ byKind }: { byKind: StatsByKind }) {
  const { t } = useTranslation()
  const parts = (["session", "token", "guest"] as const)
    .filter((k) => (byKind[k] ?? 0) > 0)
    .map((k) => `${t(`readStats.kindShort.${k}`)} ${byKind[k]}`)
  return <span style={{ opacity: 0.75 }}>{parts.join(" · ")}</span>
}

const cell = { textAlign: "right", whiteSpace: "nowrap", padding: "2px 8px" } as const

/** Statistics over the selection, summed and per item, file facts included (035). */
export function BatchStats({ ids }: { ids: string[] }) {
  const { t } = useTranslation()
  const fields = infoFields(t)
  const [window, setWindow] = useState<StatsWindow>("30d")
  const [openId, setOpenId] = useState<string | null>(null)
  const stats = useBatchStats(ids, window)
  const tabs = useWindowTabs()
  const data = stats.data

  return (
    <div style={{ textAlign: "left" }}>
      <div style={{ display: "flex", flexWrap: "wrap", gap: 8, alignItems: "center", justifyContent: "space-between" }}>
        <Tabs items={tabs} activeKey={window} onChange={(k) => setWindow(k as StatsWindow)} ariaLabel={t("readStats.window")} />
        <ExportButtons ids={ids} window={window} />
      </div>
      {stats.isPending ? (
        <p>{t("common.loading")}</p>
      ) : !data ? (
        <p>{t("readStats.loadFailed")}</p>
      ) : (
        <>
          <div style={{ display: "flex", flexWrap: "wrap", gap: "4px 16px", margin: "10px 0" }}>
            <span>{t("readStats.items")}: <b>{data.total.count}</b></span>
            <span>{t("readStats.views")}: <b>{data.total.views}</b> <KindSplit byKind={data.total.by_kind} /></span>
            <span>{t("readStats.dwell")}: <b>{formatDwell(data.total.dwell_ms)}</b></span>
            <span>{t("readStats.size")}: <b>{formatBytes(data.total.size)}</b></span>
            <span>{t("readStats.pages")}: <b>{data.total.pagecount}</b></span>
            <span>{t("readStats.chapters")}: <b>{data.total.chapters}</b></span>
          </div>
          {/* Many columns: the table scrolls sideways on a narrow screen. */}
          <div data-accordion-scroll style={{ overflowX: "auto", scrollbarGutter: "stable", paddingBottom: 4 }}>
            <table style={{ width: "max-content", minWidth: "100%", borderCollapse: "collapse" }}>
              <thead>
                <tr>
                  <th style={{ padding: 0 }} />
                  <th style={cell}>#</th>
                  <th style={{ textAlign: "left", padding: "2px 8px" }}>{t("readStats.colTitle")}</th>
                  <th style={cell}>{t("readStats.views")}</th>
                  <th style={cell}>{t("readStats.dwell")}</th>
                  <th style={cell}>{t("readStats.pages")}</th>
                  <th style={cell}>{t("readStats.chapters")}</th>
                  {fields.map((f) => (
                    <th key={f.key} style={cell}>
                      {f.label}
                    </th>
                  ))}
                </tr>
              </thead>
              <tbody>
                {[...data.items]
                  .sort((a, b) => b.views - a.views || b.dwell_ms - a.dwell_ms)
                  .map((item, i) => (
                    <AccordionRow
                      key={item.id}
                      expandLabel={item.title}
                      cells={
                        <>
                          <td style={cell}>{i + 1}</td>
                          <td
                            style={{ maxWidth: 260, overflow: "hidden", textOverflow: "ellipsis", whiteSpace: "nowrap", padding: "2px 8px" }}
                            title={item.title}
                          >
                            {item.kind === "tankoubon" && <i className="fa fa-book" aria-hidden="true" style={{ marginRight: 4 }} />}
                            {item.title}
                          </td>
                          <td style={cell}>{item.views}</td>
                          <td style={cell}>{formatDwell(item.dwell_ms)}</td>
                          <td style={cell}>{item.pagecount}</td>
                          <td style={cell}>{item.chapters}</td>
                          {fields.map((f) => (
                            <td key={f.key} style={cell}>
                              {f.render(item.info)}
                            </td>
                          ))}
                        </>
                      }
                      details={() => (
                        <>
                          <ArchiveInfoList info={item.info} pagecount={item.pagecount} chapters={item.chapters} />
                          <div style={{ margin: "6px 0" }}>
                            {t("readStats.views")}: <b>{item.views}</b> <KindSplit byKind={item.by_kind} />
                          </div>
                          <button type="button" className="stdbtn" onClick={() => setOpenId(item.id)}>
                            <i className="fa fa-chart-column" aria-hidden="true" /> {t("readStats.openFull")}
                          </button>
                        </>
                      )}
                    />
                  ))}
              </tbody>
            </table>
          </div>
        </>
      )}
      {openId && <StatsModal id={openId} onClose={() => setOpenId(null)} />}
    </div>
  )
}
