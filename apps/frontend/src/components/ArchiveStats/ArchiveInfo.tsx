import type { TFunction } from "i18next"
import { type ReactNode, useState } from "react"
import { useTranslation } from "react-i18next"

import type { ArchiveInfo } from "@/api/types"
import { Popover } from "@/components/common-ui/Display"
import { formatDateTime } from "@/lib/dateFormat"
import { formatBytes } from "@/lib/formatBytes"
import { displayTocName } from "@/lib/utils/tocValidation"
import { Z_OVERLAY_ABOVE_LEGACY_MODAL } from "@/theme"

/** One file fact: its label key and how its value reads. */
export interface InfoField {
  key: keyof ArchiveInfo
  label: string
  render: (info: ArchiveInfo) => string
}

/** Average uncompressed image size, when the sizes are known. */
export function averageImageSize(info: ArchiveInfo): number | null {
  if (info.image_bytes === null || !info.image_entries) return null
  return Math.round(info.image_bytes / info.image_entries)
}

/** `image/jpeg` → `JPEG`. */
export function typeName(mime: string, t: TFunction): string {
  return mime === "other" ? t("archiveInfo.otherType") : mime.replace("image/", "").toUpperCase()
}

const time = (secs: number | null | undefined) => (secs ? formatDateTime(secs * 1000) : "—")
const count = (n: number | null | undefined) => (n === null || n === undefined ? "—" : n.toLocaleString())

/** Every file fact, in display order. */
export function infoFields(t: TFunction): InfoField[] {
  return [
    { key: "format", label: t("archiveInfo.format"), render: (i) => i.format?.toUpperCase() || "—" },
    { key: "file_size", label: t("archiveInfo.fileSize"), render: (i) => (i.file_size === null ? "—" : formatBytes(i.file_size)) },
    { key: "entries", label: t("archiveInfo.entries"), render: (i) => count(i.entries) },
    { key: "image_entries", label: t("archiveInfo.imageEntries"), render: (i) => count(i.image_entries) },
    { key: "other_entries", label: t("archiveInfo.otherEntries"), render: (i) => count(i.other_entries) },
    { key: "folders", label: t("archiveInfo.folders"), render: (i) => count(i.folders) },
    {
      key: "image_bytes",
      label: t("archiveInfo.averageImageSize"),
      render: (i) => {
        const avg = averageImageSize(i)
        return avg === null ? "—" : formatBytes(avg)
      },
    },
    {
      key: "dimensions",
      label: t("archiveInfo.averageDimensions"),
      render: (i) =>
        i.dimensions?.avg_width ? `${i.dimensions.avg_width} × ${i.dimensions.avg_height}` : "—",
    },
    {
      key: "image_types",
      label: t("archiveInfo.imageTypes"),
      render: (i) => {
        const types = i.image_types ?? []
        const total = types.reduce((sum, x) => sum + x.count, 0)
        if (total === 0) return "—"
        return types.map((x) => `${typeName(x.mime, t)} ${Math.round((x.count * 100) / total)}%`).join(" · ")
      },
    },
    { key: "date_added", label: t("archiveInfo.dateAdded"), render: (i) => time(i.date_added) },
    { key: "published", label: t("archiveInfo.published"), render: (i) => time(i.published) },
    { key: "file_created", label: t("archiveInfo.fileCreated"), render: (i) => time(i.file_created) },
    { key: "file_modified", label: t("archiveInfo.fileModified"), render: (i) => time(i.file_modified) },
    { key: "replaced_at", label: t("archiveInfo.replacedAt"), render: (i) => time(i.replaced_at) },
    { key: "last_read", label: t("archiveInfo.lastRead"), render: (i) => time(i.last_read) },
  ]
}

/** One archive's (or tankoubon's summed) file facts as a two-column list, with the chapter count
 *  opening the chapter list and the page sizes spelled out. */
export function ArchiveInfoList({
  info,
  pagecount,
  chapters,
  toc,
}: {
  info: ArchiveInfo
  pagecount: number
  chapters: number
  toc?: { page: number; name: string }[]
}) {
  const { t } = useTranslation()
  const fields = infoFields(t).filter((f) => f.key in info && f.key !== "image_types" && f.key !== "dimensions")
  // Page and chapter counts read best right after the size.
  const at = fields.findIndex((f) => f.key === "file_size") + 1
  const row = (f: InfoField): [string, ReactNode] => [f.label, f.render(info)]
  const dims = info.dimensions
  const sizeRows: [string, ReactNode][] =
    dims && dims.measured > 0
      ? [
          [t("archiveInfo.averageDimensions"), `${dims.avg_width} × ${dims.avg_height}`],
          [t("archiveInfo.averageWidth"), `${dims.avg_width} px`],
          [t("archiveInfo.averageHeight"), `${dims.avg_height} px`],
          [
            t("archiveInfo.commonDimensions"),
            dims.common_width
              ? `${dims.common_width} × ${dims.common_height} (${t("archiveInfo.pagesN", { count: dims.common_count ?? 0 })})`
              : "—",
          ],
          ...(dims.measured < dims.pages
            ? [[t("archiveInfo.measured"), `${dims.measured} / ${dims.pages}`] as [string, ReactNode]]
            : []),
        ]
      : [[t("archiveInfo.averageDimensions"), "—"]]
  const rows: [string, ReactNode][] = [
    ...fields.slice(0, at).map(row),
    [t("readStats.pages"), pagecount.toLocaleString()],
    [t("readStats.chapters"), <ChapterCount key="chapters" count={chapters} toc={toc} />],
    ...fields.slice(at).map(row),
    ...sizeRows,
  ]
  return (
    <>
      <div style={{ display: "grid", gridTemplateColumns: "repeat(auto-fill, minmax(230px, 1fr))", gap: "2px 16px" }}>
        {rows.map(([label, value]) => (
          <div key={label} style={{ display: "flex", justifyContent: "space-between", alignItems: "center", gap: 8 }}>
            <span style={{ opacity: 0.75 }}>{label}</span>
            <span style={{ textAlign: "right" }}>{value}</span>
          </div>
        ))}
      </div>
      <ImageTypes info={info} />
    </>
  )
}

/** The chapter count; with a list, a caret opens it (as the overview's version history does). */
function ChapterCount({ count, toc }: { count: number; toc?: { page: number; name: string }[] }) {
  const { t } = useTranslation()
  const [open, setOpen] = useState(false)
  if (!toc || toc.length === 0) return <>{count.toLocaleString()}</>
  return (
    <Popover
      open={open}
      onOpenChange={setOpen}
      sideOffset={6}
      zIndex={Z_OVERLAY_ABOVE_LEGACY_MODAL}
      trigger={
        <button
          type="button"
          aria-label={t("readStats.chapters")}
          style={{ background: "none", border: 0, padding: 0, cursor: "pointer", color: "inherit", font: "inherit" }}
        >
          {count.toLocaleString()}
          <i
            className="fa fa-fw fa-caret-down"
            aria-hidden="true"
            style={{ transform: open ? "rotate(180deg)" : undefined, transition: "transform 0.2s ease" }}
          ></i>
        </button>
      }
    >
      {/* As wide as the entries need, not the 200px minimum it used to reserve: two short rows
          left most of that bubble empty. Long names wrap instead of widening it past the cap. */}
      <div style={{ maxHeight: 320, overflowY: "auto", padding: "6px 10px", maxWidth: "min(72vw, 360px)" }}>
        <table>
          <tbody>
            {toc.map((entry) => (
              <tr key={`${entry.page}-${entry.name}`}>
                <td style={{ textAlign: "right", paddingRight: 10, opacity: 0.75, whiteSpace: "nowrap" }}>
                  {t("readStats.pageN", { n: entry.page })}
                </td>
                <td style={{ overflowWrap: "anywhere" }}>{displayTocName(entry.name, t)}</td>
              </tr>
            ))}
          </tbody>
        </table>
      </div>
    </Popover>
  )
}

/** The images by type: count, share (as a bar), total and average size. */
function ImageTypes({ info }: { info: ArchiveInfo }) {
  const { t } = useTranslation()
  const types = info.image_types ?? []
  const total = types.reduce((sum, x) => sum + x.count, 0)
  if (total === 0) return null
  const right = { textAlign: "right", whiteSpace: "nowrap", padding: "1px 6px" } as const
  return (
    <table style={{ width: "100%", marginTop: 8 }}>
      <thead>
        <tr>
          <th style={{ textAlign: "left" }}>{t("archiveInfo.imageType")}</th>
          <th style={right}>{t("archiveInfo.count")}</th>
          <th style={{ width: "35%" }}>{t("archiveInfo.share")}</th>
          <th style={right}>{t("archiveInfo.totalSize")}</th>
          <th style={right}>{t("archiveInfo.averageSize")}</th>
        </tr>
      </thead>
      <tbody>
        {types.map((x) => {
          const share = (x.count * 100) / total
          return (
            <tr key={x.mime}>
              <td>{typeName(x.mime, t)}</td>
              <td style={right}>{x.count.toLocaleString()}</td>
              <td>
                <div style={{ position: "relative", height: "1.2em" }}>
                  <div className="read-stats-bar" style={{ position: "absolute", inset: 0, width: `${share}%`, borderRadius: 3 }} />
                  <span style={{ position: "relative", paddingLeft: 4 }}>{share.toFixed(1)}%</span>
                </div>
              </td>
              <td style={right}>{x.bytes === null ? "—" : formatBytes(x.bytes)}</td>
              <td style={right}>{x.bytes === null ? "—" : formatBytes(Math.round(x.bytes / x.count))}</td>
            </tr>
          )
        })}
      </tbody>
    </table>
  )
}
