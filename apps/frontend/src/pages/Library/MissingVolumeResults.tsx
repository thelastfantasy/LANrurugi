import type { TFunction } from "i18next"
import { useTranslation } from "react-i18next"

import type {
  MissingVolumeArchive,
  MissingVolumeRange,
  MissingVolumeRelated,
  MissingVolumeReport,
  MissingVolumeSeries,
  SearchSite,
} from "@/api/types"
import { Link } from "@/components/common-ui/Link"
import { routes } from "@/lib/routes"
import { volumeQuery, volumesIn } from "@/lib/utils/volumeSearch"

import { useSearchSites, VolumeSearchMenu } from "./MissingVolumeSearch"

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

/** A URL as people read it: percent-escapes decoded (`/wiki/ナナとカオル`), the link itself unchanged. */
function readableUrl(url: string): string {
  try {
    return decodeURI(url)
  } catch {
    return url
  }
}

/** Every whole volume the series' entries cover, an omnibus counting each of its volumes. */
function ownedCount(series: MissingVolumeSeries): number {
  const owned = new Set<number>()
  for (const v of series.volumes) {
    if (!Number.isInteger(v.volume)) continue
    for (let n = v.volume; n <= (v.volume_to ?? v.volume); n++) owned.add(n)
  }
  return owned.size
}

/** Missing volumes listed one by one up to this many per series; beyond, as ranges. */
const MAX_VOLUME_BUTTONS = 40

/** The missing volumes of one kind: a search button per volume, or ranges when there are too many. */
function MissingVolumes({
  series,
  ranges,
  sites,
}: {
  series: MissingVolumeSeries
  ranges: MissingVolumeRange[]
  sites: SearchSite[]
}) {
  const { t } = useTranslation()
  const total = series.missing.reduce((sum, r) => sum + r.to - r.from + 1, 0)
  if (total > MAX_VOLUME_BUTTONS) {
    return <strong>{ranges.map(formatRange).join(t("batch.missingListSeparator"))}</strong>
  }
  const labels = series.volumes.map((v) => v.label)
  return (
    <span className="missing-volume-chips">
      {volumesIn(ranges).map((n) => (
        <VolumeSearchMenu
          key={n}
          query={volumeQuery(series.name, labels, n)}
          sites={sites}
          trigger={
            <button type="button" className="stdbtn missing-volume-chip" title={t("batch.missingSearchVolume") ?? undefined}>
              {n}
            </button>
          }
        />
      ))}
    </span>
  )
}

function SeriesCard({ series, sites }: { series: MissingVolumeSeries; sites: SearchSite[] }) {
  const { t } = useTranslation()
  const pick = (kind: "gap" | "tail", certain: boolean) =>
    series.missing.filter((r) => r.kind === kind && (kind === "gap" || r.certain === certain))
  const gaps = pick("gap", true)
  const certainTail = pick("tail", true)
  const guessedTail = pick("tail", false)
  const latest = latestText(t, series)
  const owned = ownedCount(series)
  return (
    <section className="missing-volume-card">
      <header className="missing-volume-card-head">
        <span className="missing-volume-card-name">
          {series.name}{" "}
          <VolumeSearchMenu
            query={series.name}
            sites={sites}
            trigger={
              <button
                type="button"
                className="stdbtn missing-volume-chip"
                aria-label={t("batch.missingSearchSeries") ?? undefined}
                title={t("batch.missingSearchSeries") ?? undefined}
              >
                <i className="fa fa-magnifying-glass" aria-hidden="true" />
              </button>
            }
          />
        </span>
        <span className="missing-volume-confidence">
          {series.latest
            ? t("batch.missingProgress", { owned, total: series.latest.volume })
            : t("batch.missingOwnedOnly", { owned })}
          {" · "}
          {t(`batch.missingConfidence.${series.confidence}`)}
        </span>
      </header>
      {series.missing.length === 0 ? (
        <p className="missing-volume-line">
          <span className="missing-volume-label">{t("batch.missingLacking")}</span>
          <span>{t("batch.missingNone")}</span>
        </p>
      ) : (
        <>
          {gaps.length > 0 && (
            <div className="missing-volume-line">
              <span className="missing-volume-label">{t("batch.missingLacking")}</span>
              <MissingVolumes series={series} ranges={gaps} sites={sites} />
            </div>
          )}
          {certainTail.length > 0 && (
            <div className="missing-volume-line">
              <span className="missing-volume-label">{t("batch.missingAfterLatestOwned")}</span>
              <MissingVolumes series={series} ranges={certainTail} sites={sites} />
            </div>
          )}
          {guessedTail.length > 0 && (
            <div className="missing-volume-line">
              <span className="missing-volume-label">{t("batch.missingMaybeAfter")}</span>
              <span>
                <MissingVolumes series={series} ranges={guessedTail} sites={sites} />{" "}
                <span className="missing-volume-aside">{t("batch.missingGuessed")}</span>
              </span>
            </div>
          )}
        </>
      )}
      {latest && (
        <p className="missing-volume-line">
          <span className="missing-volume-label">{t("batch.missingLatestLabel")}</span>
          <span>
            {latest}
            {series.latest?.url && (
              <>
                {" "}
                <a href={series.latest.url} target="_blank" rel="noopener noreferrer" className="missing-volume-url">
                  {readableUrl(series.latest.url)}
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
            {/* The title's own spelling says it best (第01巻, 下); the number is the fallback. */}
            <span className="missing-volume-number">
              {v.label ||
                t("batch.missingVolumeN", {
                  n: v.volume_to ? `${formatVolume(v.volume)}–${formatVolume(v.volume_to)}` : formatVolume(v.volume),
                })}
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

/** Other series of the same works that the selection has nothing of, each with a search button. */
function RelatedCard({ related, sites }: { related: MissingVolumeRelated[]; sites: SearchSite[] }) {
  const { t } = useTranslation()
  return (
    <section className="missing-volume-card">
      <header className="missing-volume-card-head">
        <span className="missing-volume-card-name">{t("batch.missingRelated")}</span>
        <span className="missing-volume-confidence">{related.length}</span>
      </header>
      <ul className="missing-volume-list missing-volume-related">
        {related.map((work) => (
          <li key={work.name}>
            <span className="missing-volume-card-name">
              {work.name}{" "}
              <VolumeSearchMenu
                query={work.name}
                sites={sites}
                trigger={
                  <button
                    type="button"
                    className="stdbtn missing-volume-chip"
                    aria-label={t("batch.missingSearchSeries") ?? undefined}
                    title={t("batch.missingSearchSeries") ?? undefined}
                  >
                    <i className="fa fa-magnifying-glass" aria-hidden="true" />
                  </button>
                }
              />
            </span>
            <span className="missing-volume-aside">
              {work.volumes !== null && t("batch.missingRelatedVolumes", { n: work.volumes })}
              {work.volumes !== null && " · "}
              {t(`batch.missingConfidence.${work.confidence}`)}
              {work.source === "guess" && ` ${t("batch.missingGuessed")}`}
            </span>
            {(work.reason || work.url) && (
              <span className="missing-volume-reason">
                {work.reason}
                {work.url && (
                  <>
                    {" "}
                    <a href={work.url} target="_blank" rel="noopener noreferrer" className="missing-volume-url">
                      {readableUrl(work.url)}
                    </a>
                  </>
                )}
              </span>
            )}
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
  const sites = useSearchSites()
  return (
    <div className="missing-volumes">
      {report.series.map((series) => (
        <SeriesCard key={series.name} series={series} sites={sites} />
      ))}
      {(report.related ?? []).length > 0 && <RelatedCard related={report.related ?? []} sites={sites} />}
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
      <Sources report={report} />
    </div>
  )
}

/** A failed page's reason in a few words: the HTTP status when there is one, else a known code. */
function pageProblem(t: TFunction, detail: string | undefined): string {
  if (!detail) return t("batch.missingPageProblem.unknown")
  if (detail === "not_linked") return t("batch.missingPageProblem.notLinked")
  if (detail === "private_address" || detail.endsWith("_not_permitted")) return t("batch.missingPageProblem.refused")
  const status = /\b([45]\d\d)\b/.exec(detail)?.[1]
  if (status) return t("batch.missingPageProblem.status", { status })
  return detail.length > 40 ? `${detail.slice(0, 40)}…` : detail
}

function hostOf(url: string): string {
  try {
    return new URL(url).host
  } catch {
    return url
  }
}

/** What the analysis searched and read, folded at the end. When every series came out with high
 *  confidence the pages that failed are left out — they did not matter to the result. */
function Sources({ report }: { report: MissingVolumeReport }) {
  const { t } = useTranslation()
  const searches = report.searches ?? []
  const read = report.pages.filter((p) => p.status === "ok" || p.status === "truncated")
  const reliable = report.series.length > 0 && report.series.every((s) => s.confidence === "high")
  const failed = reliable ? [] : report.pages.filter((p) => p.status === "failed" || p.status === "refused")
  if (searches.length + read.length + failed.length === 0) return null
  const summary = [
    searches.length > 0 && t("batch.missingSourcesSearches", { n: searches.length }),
    read.length > 0 && t("batch.missingSourcesPages", { n: read.length }),
    failed.length > 0 && t("batch.missingSourcesFailed", { n: failed.length }),
  ]
    .filter(Boolean)
    .join(" · ")
  return (
    <details className="missing-volume-sources">
      <summary>
        {t("batch.missingSources")}
        {summary}
      </summary>
      <ul className="missing-volume-pages">
        {searches.map((s, i) => (
          <li key={`s${i}`}>
            <span className="missing-volume-aside">{t("batch.missingSearched")}</span> {s.query}{" "}
            <span className="missing-volume-aside">
              ({s.error ? t("batch.missingPageProblem.unknown") : t("batch.missingSearchResults", { n: s.results })})
            </span>
          </li>
        ))}
        {read.map((page) => (
          <li key={page.url}>
            <span className="missing-volume-aside">{t(`batch.missingPage.${page.status}`)}</span>{" "}
            <a href={page.url} target="_blank" rel="noopener noreferrer" className="missing-volume-url">
              {readableUrl(page.url)}
            </a>
          </li>
        ))}
        {failed.map((page) => (
          <li key={page.url} className="missing-volume-failed">
            <a href={page.url} target="_blank" rel="noopener noreferrer" className="missing-volume-url">
              {hostOf(page.url)}
            </a>{" "}
            <span className="missing-volume-aside">{pageProblem(t, page.detail)}</span>
          </li>
        ))}
      </ul>
    </details>
  )
}
