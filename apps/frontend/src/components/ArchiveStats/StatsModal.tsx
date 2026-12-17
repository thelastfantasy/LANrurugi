import { useState } from "react"
import { useTranslation } from "react-i18next"
import { Link } from "react-router-dom"

import { useArchiveStats, useExportStats, useRelatedArchives } from "@/api/hooks"
import type { ArchiveStats, StatsPage, StatsWindow } from "@/api/types"
import { AccordionRow, Modal } from "@/components/common-ui/Display"
import { Tabs } from "@/components/common-ui/Tabs"
import { VersionSummary } from "@/components/Display/ArchiveUpdate"
import { routes } from "@/lib/routes"
import { isTankoubonId } from "@/lib/utils/isTankoubonId"
import { toast } from "@/toast"

import { ArchiveInfoList, infoFields } from "./ArchiveInfo"
import { exportLabels, formatDwell, identityLabel, saveBlob } from "./format"
import { OriginSection } from "./OriginSection"
import { UpdateHistory } from "./UpdateHistory"

/** Pages listed in each "most" list. */
const TOP_PAGES = 10

export function useWindowTabs() {
  const { t } = useTranslation()
  return [
    { key: "7d", label: t("readStats.window7d") },
    { key: "30d", label: t("readStats.window30d") },
    { key: "all", label: t("readStats.windowAll") },
  ]
}

/** CSV and XLSX buttons for `ids` over `window`. */
/** CSV and XLSX of `ids` over `window`. The CSV comes as a zip of one file per table only when
 *  archives and tankoubons are mixed (their columns differ); the server decides. */
export function ExportButtons({ ids, window }: { ids: string[]; window: StatsWindow }) {
  const { t } = useTranslation()
  const exportStats = useExportStats()
  async function run(format: "csv" | "xlsx") {
    try {
      const { blob, filename } = await exportStats.mutateAsync({ ids, window, format, labels: exportLabels(t) })
      saveBlob(blob, filename ?? `stats.${format}`)
    } catch (e) {
      toast({ icon: "error", heading: t("readStats.exportFailed"), text: e instanceof Error ? e.message : String(e) })
    }
  }
  return (
    <span style={{ display: "inline-flex", gap: 6 }}>
      <button type="button" className="stdbtn" disabled={exportStats.isPending} onClick={() => void run("csv")}>
        <i className="fa fa-file-csv" aria-hidden="true" /> CSV
      </button>
      <button type="button" className="stdbtn" disabled={exportStats.isPending} onClick={() => void run("xlsx")}>
        <i className="fa fa-file-excel" aria-hidden="true" /> XLSX
      </button>
    </span>
  )
}

/** One "most viewed" / "longest" list, with a bar scaled to the first row. */
function PageList({ title, pages, value }: { title: string; pages: StatsPage[]; value: (p: StatsPage) => string; }) {
  const { t } = useTranslation()
  return (
    <div style={{ flex: "1 1 220px", minWidth: 0 }}>
      <h3 style={{ margin: "8px 0 4px", fontSize: "1em" }}>{title}</h3>
      {pages.length === 0 ? (
        <p style={{ opacity: 0.7 }}>{t("readStats.noData")}</p>
      ) : (
        pages.map((p, i) => (
          <div key={p.page} style={{ position: "relative", padding: "1px 6px", marginBottom: 2 }}>
            <div
              className="read-stats-bar"
              style={{ position: "absolute", inset: 0, width: `${100 - i * (60 / TOP_PAGES)}%`, borderRadius: 3 }}
            />
            <span style={{ position: "relative" }}>
              {t("readStats.pageN", { n: p.page })} · {value(p)}
            </span>
          </div>
        ))
      )}
    </div>
  )
}

/** A tankoubon's volumes: number, where each sits in the continuous numbering, and its own file
 *  facts; a row opens to the volume's full facts and origin. */
function MemberTable({ tankId, members }: { tankId: string; members: NonNullable<ArchiveStats["members"]> }) {
  const { t } = useTranslation()
  const fields = infoFields(t).filter((f) => !["published", "file_created", "last_read"].includes(f.key))
  const cell = { textAlign: "right", whiteSpace: "nowrap", padding: "2px 8px" } as const
  return (
    <>
      <h3 style={{ margin: "12px 0 4px", fontSize: "1em" }}>{t("readStats.membersN", { count: members.length })}</h3>
      <div data-accordion-scroll style={{ overflowX: "auto", paddingBottom: 4 }}>
        <table style={{ width: "max-content", minWidth: "100%", borderCollapse: "collapse" }}>
          <thead>
            <tr>
              <th style={{ padding: 0 }} />
              <th style={cell}>#</th>
              <th style={{ textAlign: "left", padding: "2px 8px" }}>{t("readStats.colTitle")}</th>
              <th style={cell}>{t("readStats.pages")}</th>
              {fields.map((f) => (
                <th key={f.key} style={cell}>
                  {f.label}
                </th>
              ))}
            </tr>
          </thead>
          <tbody>
            {members.map((m, i) => (
              <AccordionRow
                key={m.id}
                expandLabel={m.title}
                cells={
                  <>
                    <td style={cell}>{i + 1}</td>
                    <td
                      style={{ maxWidth: 240, overflow: "hidden", textOverflow: "ellipsis", whiteSpace: "nowrap", padding: "2px 8px" }}
                      title={m.title}
                    >
                      {/* Opens the tankoubon reader at this volume's first page. */}
                      <Link to={`${routes.reader(tankId)}?p=${m.page_offset + 1}`}>{m.title}</Link>
                    </td>
                    <td style={cell}>
                      {t("readStats.pageRange", { from: m.page_offset + 1, to: m.page_offset + m.pagecount })}
                    </td>
                    {fields.map((f) => (
                      <td key={f.key} style={cell}>
                        {f.render(m.info)}
                      </td>
                    ))}
                  </>
                }
                details={() => (
                  <>
                    <ArchiveInfoList info={m.info} pagecount={m.pagecount} chapters={m.chapters} />
                    <h4 style={{ margin: "8px 0 2px" }}>{t("origin.title")}</h4>
                    <OriginSection id={m.id} />
                  </>
                )}
              />
            ))}
          </tbody>
        </table>
      </div>
    </>
  )
}

function Related({ id }: { id: string }) {
  const { t } = useTranslation()
  const related = useRelatedArchives(id)
  if (related.isPending) return <p>{t("common.loading")}</p>
  const groups = related.data?.groups ?? []
  if (groups.length === 0) return <p style={{ opacity: 0.7 }}>{t("readStats.noRelated")}</p>
  return (
    <div>
      {groups.map((g) => (
        <div key={`${g.kind}-${g.value}`} style={{ marginBottom: 6 }}>
          <div>
            <b>{t(`readStats.related.${g.kind}`)}</b> {g.value} ({g.total})
            {g.query && (
              <Link to={`${routes.library()}?q=${encodeURIComponent(g.query)}`} style={{ marginLeft: 6 }}>
                {t("readStats.showAllInLibrary")}
              </Link>
            )}
          </div>
          <ul style={{ margin: "2px 0 0 18px" }}>
            {g.archives.map((a) => (
              <li key={a.id}>
                <Link to={routes.readerOverview(a.id)}>{a.title}</Link>
              </li>
            ))}
          </ul>
        </div>
      ))}
    </div>
  )
}

/** One archive's or tankoubon's reading statistics, origin and related works (035). */
export function StatsModal({ id, onClose }: { id: string; onClose: () => void }) {
  const { t } = useTranslation()
  const [window, setWindow] = useState<StatsWindow>("30d")
  const stats = useArchiveStats(id, window)
  const tabs = useWindowTabs()
  const data = stats.data
  const byViews = [...(data?.pages ?? [])].filter((p) => p.views > 0).sort((a, b) => b.views - a.views).slice(0, TOP_PAGES)
  const byDwell = [...(data?.pages ?? [])]
    .filter((p) => p.dwell_ms > 0)
    .sort((a, b) => b.dwell_ms - a.dwell_ms)
    .slice(0, TOP_PAGES)

  return (
    <Modal onClose={onClose} width={720} textAlign="left">
      <div style={{ display: "flex", flexWrap: "wrap", gap: 8, alignItems: "center", justifyContent: "space-between" }}>
        <h2 className="ih" style={{ margin: 0 }}>
          {t("readStats.title")}
          {data && <span style={{ fontWeight: "normal" }}> · {data.title}</span>}
        </h2>
        {/* The download holds the archive's facts and the reading over the period chosen below. */}
        <ExportButtons ids={[id]} window={window} />
      </div>
      {/* One fixed height from the first frame: the sections scroll inside it, so the box neither
          jumps as they load nor grows past the screen. */}
      <div
        style={{
          height: "min(65vh, 720px)",
          overflowY: "auto",
          overscrollBehavior: "contain",
          marginTop: 8,
          // Room kept for the scrollbar, so it never sits on the right-aligned figures.
          scrollbarGutter: "stable",
          paddingRight: 12,
        }}
      >
      {stats.isPending ? (
        <p>{t("common.loading")}</p>
      ) : !data ? (
        <p>{t("readStats.loadFailed")}</p>
      ) : (
        <>
          <h3 style={{ margin: "12px 0 4px", fontSize: "1em" }}>{t("archiveInfo.title")}</h3>
          <ArchiveInfoList info={data.info} pagecount={data.pagecount} chapters={data.chapters} toc={data.toc} />
          {data.kind === "archive" && (
            <>
              <h3 style={{ margin: "12px 0 4px", fontSize: "1em" }}>{t("versionSummary.title")}</h3>
              <VersionSummary archiveId={data.id} />
            </>
          )}

          {/* The period applies to the reading figures only; the archive's facts above do not change. */}
          <div style={{ display: "flex", flexWrap: "wrap", gap: 8, alignItems: "center", margin: "16px 0 6px" }}>
            <h3 style={{ margin: 0, fontSize: "1em" }}>{t("readStats.readingTitle")}</h3>
            <Tabs items={tabs} activeKey={window} onChange={(k) => setWindow(k as StatsWindow)} ariaLabel={t("readStats.window")} />
          </div>
          <div style={{ display: "flex", flexWrap: "wrap", gap: "4px 16px", marginBottom: 8 }}>
            <span>{t("readStats.views")}: <b>{data.views}</b></span>
            <span>{t("readStats.dwell")}: <b>{formatDwell(data.dwell_ms)}</b></span>
          </div>

          <h3 style={{ margin: "8px 0 4px", fontSize: "1em" }}>{t("readStats.readers")}</h3>
          {data.identities.length === 0 ? (
            <p style={{ opacity: 0.7 }}>{t("readStats.noData")}</p>
          ) : (
            <table style={{ width: "100%" }}>
              <thead>
                <tr>
                  <th style={{ textAlign: "left" }}>{t("readStats.reader")}</th>
                  <th style={{ textAlign: "right" }}>{t("readStats.views")}</th>
                  <th style={{ textAlign: "right" }}>{t("readStats.dwell")}</th>
                </tr>
              </thead>
              <tbody>
                {data.identities.map((i) => (
                  <tr key={i.key}>
                    <td>{identityLabel(i, t)}</td>
                    <td style={{ textAlign: "right" }}>{i.views}</td>
                    <td style={{ textAlign: "right" }}>{formatDwell(i.dwell_ms)}</td>
                  </tr>
                ))}
              </tbody>
            </table>
          )}

          <div style={{ display: "flex", flexWrap: "wrap", gap: 16 }}>
            <PageList title={t("readStats.mostViewed")} pages={byViews} value={(p) => t("readStats.timesN", { n: p.views })} />
            <PageList title={t("readStats.longestDwell")} pages={byDwell} value={(p) => formatDwell(p.dwell_ms)} />
          </div>

          {data.members && <MemberTable tankId={data.id} members={data.members} />}
        </>
      )}

      <h3 style={{ margin: "12px 0 4px", fontSize: "1em" }}>{t("origin.title")}</h3>
      <OriginSection id={id} />

      <UpdateHistory id={id} />

      {!isTankoubonId(id) && (
        <>
          <h3 style={{ margin: "12px 0 4px", fontSize: "1em" }}>{t("readStats.relatedTitle")}</h3>
          <Related id={id} />
        </>
      )}
      </div>
    </Modal>
  )
}
