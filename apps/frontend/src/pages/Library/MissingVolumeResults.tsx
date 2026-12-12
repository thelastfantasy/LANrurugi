import type { TFunction } from "i18next"
import { useTranslation } from "react-i18next"

import type {
  MissingVolumeArchive,
  MissingVolumeRange,
  MissingVolumeReport,
  MissingVolumeSeries,
} from "@/api/types"
import { Link } from "@/components/common-ui/Link"
import { routes } from "@/lib/routes"

function formatVolume(v: number): string {
  return Number.isInteger(v) ? String(v) : String(Math.round(v * 100) / 100)
}

function formatRange(r: MissingVolumeRange): string {
  return r.from === r.to ? String(r.from) : `${r.from}–${r.to}`
}

/** Opens in a new tab: the report lives only in this drawer and would be lost by navigating away. */
function ArchiveLink({ archive }: { archive: MissingVolumeArchive }) {
  return (
    <Link to={routes.reader(archive.id)} target="_blank" rel="noopener" className="missing-volume-archive">
      {archive.title || archive.id}
    </Link>
  )
}

function latestText(t: TFunction, series: MissingVolumeSeries): string | null {
  const latest = series.latest
  if (!latest) return null
  const source = t(`batch.missingSource.${latest.source}`)
  return t("batch.missingLatest", { n: latest.volume, source })
}

function SeriesCard({ series }: { series: MissingVolumeSeries }) {
  const { t } = useTranslation()
  const gaps = series.missing.filter((r) => r.kind === "gap")
  const certainTail = series.missing.filter((r) => r.kind === "tail" && r.certain)
  const guessedTail = series.missing.filter((r) => r.kind === "tail" && !r.certain)
  const latest = latestText(t, series)
  const nothingMissing = series.missing.length === 0
  return (
    <section className="missing-volume-card">
      <header className="missing-volume-card-head">
        <span className="missing-volume-card-name">{series.name}</span>
        <span className="missing-volume-confidence">{t(`batch.missingConfidence.${series.confidence}`)}</span>
      </header>
      <p className="missing-volume-line">
        <span className="missing-volume-label">{t("batch.missingLacking")}</span>
        {nothingMissing ? (
          <span>{t("batch.missingNone")}</span>
        ) : (
          <span>
            {gaps.length > 0 && <strong>{gaps.map(formatRange).join(t("batch.missingListSeparator"))}</strong>}
            {certainTail.length > 0 && (
              <>
                {gaps.length > 0 && t("batch.missingListSeparator")}
                <strong>{certainTail.map(formatRange).join(t("batch.missingListSeparator"))}</strong>{" "}
                <span className="missing-volume-aside">{t("batch.missingAfterLatestOwned")}</span>
              </>
            )}
            {guessedTail.length > 0 && (
              <>
                {gaps.length + certainTail.length > 0 && t("batch.missingListSeparator")}
                {guessedTail.map(formatRange).join(t("batch.missingListSeparator"))}{" "}
                <span className="missing-volume-aside">{t("batch.missingGuessed")}</span>
              </>
            )}
          </span>
        )}
      </p>
      {latest && (
        <p className="missing-volume-line">
          <span className="missing-volume-label">{t("batch.missingLatestLabel")}</span>
          <span>
            {latest}
            {series.latest?.url && (
              <>
                {" "}
                <a href={series.latest.url} target="_blank" rel="noopener noreferrer" className="missing-volume-url">
                  {series.latest.url}
                </a>
              </>
            )}
          </span>
        </p>
      )}
      {series.reason && <p className="missing-volume-reason">{series.reason}</p>}
      <ul className="missing-volume-list">
        {series.volumes.map((v) => (
          <li key={v.volume}>
            <span className="missing-volume-number">
              {t("batch.missingVolumeN", { n: formatVolume(v.volume) })}
              {v.label && v.label !== formatVolume(v.volume) && (
                <span className="missing-volume-aside"> ({v.label})</span>
              )}
            </span>
            <span className="missing-volume-archives">
              {v.archives.map((a) => (
                <ArchiveLink key={a.id} archive={a} />
              ))}
            </span>
          </li>
        ))}
        {series.extras.map((a) => (
          <li key={a.id}>
            <span className="missing-volume-number">{t("batch.missingExtra")}</span>
            <span className="missing-volume-archives">
              <ArchiveLink archive={a} />
            </span>
          </li>
        ))}
      </ul>
    </section>
  )
}

/** The missing-volume report: a card per series, one for works outside any series, and what came
 *  of the pages named in the hint. Read-only. */
export function MissingVolumeResults({ report }: { report: MissingVolumeReport }) {
  const { t } = useTranslation()
  return (
    <div className="missing-volumes">
      {report.pages.length > 0 && (
        <ul className="missing-volume-pages">
          {report.pages.map((page) => (
            <li key={page.url}>
              <span className="missing-volume-aside">{t(`batch.missingPage.${page.status}`)}</span>{" "}
              <a href={page.url} target="_blank" rel="noopener noreferrer" className="missing-volume-url">
                {page.url}
              </a>
              {page.detail && <span className="missing-volume-aside"> ({page.detail})</span>}
            </li>
          ))}
        </ul>
      )}
      {report.series.map((series) => (
        <SeriesCard key={series.name} series={series} />
      ))}
      {report.standalone.length > 0 && (
        <section className="missing-volume-card">
          <header className="missing-volume-card-head">
            <span className="missing-volume-card-name">{t("batch.missingStandalone")}</span>
            <span className="missing-volume-confidence">{report.standalone.length}</span>
          </header>
          <ul className="missing-volume-list">
            {report.standalone.map((a) => (
              <li key={a.id}>
                <span className="missing-volume-archives">
                  <ArchiveLink archive={a} />
                  {a.unclassified && <span className="missing-volume-aside"> {t("batch.missingUnclassified")}</span>}
                </span>
              </li>
            ))}
          </ul>
        </section>
      )}
      {report.skipped.length > 0 && (
        <p className="batch-ops-hint">{t("batch.missingSkipped", { n: report.skipped.length })}</p>
      )}
    </div>
  )
}
