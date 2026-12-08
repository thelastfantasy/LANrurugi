import type { TFunction } from "i18next"

import type { StatsIdentity } from "@/api/types"
import tocCodes from "@/lib/toc-codes.json"

/** Dwell as `1:04:07` / `2:13`. */
export function formatDwell(ms: number): string {
  const total = Math.max(0, Math.round(ms / 1000))
  const seconds = total % 60
  const minutes = Math.floor(total / 60) % 60
  const hours = Math.floor(total / 3600)
  const pad = (n: number) => String(n).padStart(2, "0")
  return hours > 0 ? `${hours}:${pad(minutes)}:${pad(seconds)}` : `${minutes}:${pad(seconds)}`
}

/** A reader as the viewer reads it: kind, then the device, token or guest name. */
export function identityLabel(identity: StatsIdentity, t: TFunction): string {
  switch (identity.kind) {
    case "session": {
      const device = identity.label ?? t("readStats.unknownDevice")
      return identity.status === "gone"
        ? `${t("readStats.kindSession")} · ${device} (${t("readStats.signedOut")})`
        : `${t("readStats.kindSession")} · ${device}`
    }
    case "token":
      return identity.status === "revoked"
        ? `${t("readStats.kindToken")} · ${identity.label ?? ""} (${t("readStats.tokenRevoked")})`
        : `${t("readStats.kindToken")} · ${identity.label ?? ""}`
    case "guest":
      return `${t("readStats.kindGuest")} #${identity.label ?? ""}`
    case "guest_other":
      return t("readStats.otherGuests")
  }
}

/** Every word an export needs, in the viewer's language: sheet and column names, reader and
 *  origin kinds, and chapter codes (`toc:<code>`, numbered ones as `tocn:<prefix>` with `{n}`). */
export function exportLabels(t: TFunction): Record<string, string> {
  const labels: Record<string, string> = {
    sheet_about: t("statsExport.sheetAbout"),
    sheet_overview: t("statsExport.sheetOverview"),
    sheet_totals: t("statsExport.sheetTotals"),
    sheet_archives: t("statsExport.sheetArchives"),
    sheet_tankoubons: t("statsExport.sheetTankoubons"),
    col_volumes: t("statsExport.volumes"),
    sheet_volumes: t("statsExport.sheetVolumes"),
    sheet_readers: t("readStats.sheetReaders"),
    sheet_pages: t("readStats.sheetPages"),
    sheet_chapters: t("statsExport.sheetChapters"),
    sheet_image_types: t("archiveInfo.imageTypes"),
    about_window: t("readStats.window"),
    about_exported: t("statsExport.exportedAt"),
    about_timezone: t("statsExport.timezone"),
    about_items: t("readStats.items"),
    window_7d: t("readStats.window7d"),
    window_30d: t("readStats.window30d"),
    window_all: t("readStats.windowAll"),
    col_item: t("statsExport.item"),
    col_value: t("statsExport.value"),
    col_id: t("readStats.colId"),
    col_title: t("readStats.colTitle"),
    col_kind: t("statsExport.kind"),
    col_items: t("readStats.items"),
    col_archives: t("statsExport.archives"),
    col_tankoubons: t("statsExport.tankoubons"),
    col_views: t("readStats.colViews"),
    col_views_session: `${t("readStats.colViews")} (${t("readStats.kindSession")})`,
    col_views_token: `${t("readStats.colViews")} (${t("readStats.kindToken")})`,
    col_views_guest: `${t("readStats.colViews")} (${t("readStats.kindGuest")})`,
    col_readers: t("statsExport.readerCount"),
    col_dwell: t("readStats.colDwell"),
    col_dwell_per_view: t("statsExport.dwellPerView"),
    col_view_share: t("statsExport.viewShare"),
    col_pages: t("readStats.colPages"),
    col_chapters: t("readStats.colChapters"),
    col_page: t("readStats.colPage"),
    col_chapter: t("statsExport.chapter"),
    col_page_from: t("statsExport.pageFrom"),
    col_page_to: t("statsExport.pageTo"),
    col_volume_no: "#",
    col_volume_id: t("statsExport.volumeId"),
    col_volume_title: t("statsExport.volume"),
    col_reader_kind: t("statsExport.readerKind"),
    col_reader: t("readStats.colReader"),
    col_reader_status: t("statsExport.status"),
    col_format: t("archiveInfo.format"),
    col_file_size: t("archiveInfo.fileSizeBytes"),
    col_entries: t("archiveInfo.entries"),
    col_image_entries: t("archiveInfo.imageEntries"),
    col_other_entries: t("archiveInfo.otherEntries"),
    col_folders: t("archiveInfo.folders"),
    col_image_bytes: t("archiveInfo.imageBytes"),
    col_average_image_size: t("archiveInfo.averageImageSizeBytes"),
    col_image_types: t("archiveInfo.imageTypes"),
    col_average_dimensions: t("archiveInfo.averageDimensions"),
    col_common_dimensions: t("archiveInfo.commonDimensions"),
    col_date_added: t("archiveInfo.dateAdded"),
    col_published: t("archiveInfo.published"),
    col_file_created: t("archiveInfo.fileCreated"),
    col_file_modified: t("archiveInfo.fileModified"),
    col_replaced_at: t("archiveInfo.replacedAt"),
    col_last_read: t("archiveInfo.lastRead"),
    col_origin: t("origin.title"),
    col_origin_at: t("origin.ingestedAt"),
    col_origin_url: t("origin.url"),
    col_origin_plugin: t("origin.plugin"),
    col_origin_subscription: t("origin.subscription"),
    col_origin_filename: t("origin.filename"),
    col_origin_split_from: t("origin.splitFrom"),
    col_image_type: t("archiveInfo.imageType"),
    col_count: t("archiveInfo.count"),
    col_share: t("archiveInfo.share"),
    col_total_size: t("statsExport.totalBytes"),
    col_average_size: t("statsExport.averageBytes"),
    kind_archive: t("statsExport.archive"),
    kind_tankoubon: t("statsExport.tankoubon"),
    kind_session: t("readStats.kindSession"),
    kind_token: t("readStats.kindToken"),
    kind_guest: t("readStats.kindGuest"),
    kind_guest_other: t("readStats.otherGuests"),
    status_active: t("statsExport.active"),
    status_revoked: t("readStats.tokenRevoked"),
    status_gone: t("readStats.signedOut"),
    origin_unrecorded: t("origin.unrecordedShort"),
    type_other: t("archiveInfo.otherType"),
  }
  for (const kind of ["upload", "download", "subscription", "share_import", "scan", "split"]) {
    labels[`origin_${kind}`] = t(`origin.kind.${kind}`)
  }
  for (const { code, key } of tocCodes.plain) labels[`toc:${code}`] = t(key)
  for (const { prefix, key } of tocCodes.numbered) labels[`tocn:${prefix}`] = t(key, { n: "{n}" })
  return labels
}

/** Saves a blob the server sent as a download. */
export function saveBlob(blob: Blob, filename: string) {
  const url = URL.createObjectURL(blob)
  const a = document.createElement("a")
  a.href = url
  a.download = filename
  a.click()
  URL.revokeObjectURL(url)
}
