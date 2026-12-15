import { useTranslation } from "react-i18next"

import { useDuplicatePages } from "@/api/hooks"
import type { ArchiveDuplicatePagesReport, DuplicatePageInfo } from "@/api/types"
import { Modal } from "@/components/common-ui/Display"
import { formatBytes } from "@/lib/formatBytes"

function pageThumbnailSrc(archiveId: string, page: number): string {
  return `/api/archives/${encodeURIComponent(archiveId)}/thumbnail?page=${page}`
}

function DuplicatePageCard({
  archiveId,
  page,
  kind,
}: {
  archiveId: string
  page: DuplicatePageInfo
  kind: "keep" | "remove"
}) {
  const { t } = useTranslation()
  return (
    <figure className={`duplicate-pages-card duplicate-pages-card--${kind}`}>
      <img
        loading="lazy"
        alt=""
        src={pageThumbnailSrc(archiveId, page.page)}
        className="duplicate-pages-thumb"
      />
      <figcaption>
        <span className={`duplicate-pages-tag duplicate-pages-tag--${kind}`}>
          {kind === "keep" ? t("reader.duplicatePagesKeep") : t("reader.duplicatePagesRemove")}
        </span>
        <span className="duplicate-pages-page">
          {t("common.pageN", { n: page.page })} · {formatBytes(page.size)}
        </span>
        <span className="duplicate-pages-name" title={page.name}>
          {page.name}
        </span>
      </figcaption>
    </figure>
  )
}

function ReportSection({ report }: { report: ArchiveDuplicatePagesReport }) {
  const { t } = useTranslation()
  return (
    <section className="duplicate-pages-report">
      <h3 className="ih duplicate-pages-report-title">{report.title}</h3>
      <p className="duplicate-pages-report-summary">
        {report.duplicate_group_count === 0
          ? t("reader.duplicatePagesNone")
          : t("reader.duplicatePagesSummary", {
              groups: report.duplicate_group_count,
              pages: report.extra_page_count,
              size: formatBytes(report.extra_bytes),
            })}
      </p>
      {report.groups.map((group, index) => (
        <div className="duplicate-pages-group" key={`${group.keep.page}:${group.keep.name}:${index}`}>
          <div className="duplicate-pages-row">
            <DuplicatePageCard archiveId={report.archive_id} page={group.keep} kind="keep" />
            <span className="duplicate-pages-arrow" aria-hidden="true">
              →
            </span>
            {group.duplicates.map((dup) => (
              <DuplicatePageCard
                key={`${dup.page}:${dup.name}`}
                archiveId={report.archive_id}
                page={dup}
                kind="remove"
              />
            ))}
          </div>
        </div>
      ))}
    </section>
  )
}

/** Admin-only check for pages that are byte-for-byte identical inside one archive. A TANK_ id
 * checks each member archive on its own; nothing is deleted here — the modal only shows the
 * suggested keep/remove groups. */
export function DuplicatePagesModal({ id, onClose }: { id: string; onClose: () => void }) {
  const { t } = useTranslation()
  const { data, isPending, isError, error } = useDuplicatePages(id, true)
  const failureText = error instanceof Error ? error.message : String(error ?? "")

  return (
    <Modal onClose={onClose} width={720} textAlign="left">
      <h2 className="ih" style={{ margin: 0 }}>
        {t("reader.duplicatePagesTitle")}
      </h2>
      <p className="duplicate-pages-hint">{t("reader.duplicatePagesHint")}</p>
      {isPending && (
        <p className="duplicate-pages-status">
          <i className="fas fa-spinner fa-spin" aria-hidden="true" /> {t("reader.duplicatePagesLoading")}
        </p>
      )}
      {isError && (
        <p className="duplicate-pages-status duplicate-pages-error">
          {t("reader.duplicatePagesFailed")}: {failureText}
        </p>
      )}
      {data && (
        <>
          {data.archives.length === 0 || data.total_groups === 0 ? (
            <p className="duplicate-pages-status">{t("reader.duplicatePagesNone")}</p>
          ) : (
            <p className="duplicate-pages-status">
              {t("reader.duplicatePagesSummary", {
                groups: data.total_groups,
                pages: data.total_extra_pages,
                size: formatBytes(data.total_extra_bytes),
              })}
            </p>
          )}
          {data.archives.map((report) => (
            <ReportSection key={report.archive_id} report={report} />
          ))}
        </>
      )}
    </Modal>
  )
}
