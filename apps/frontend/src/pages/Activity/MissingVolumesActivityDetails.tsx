import type { CSSProperties, ReactNode } from "react"
import { useTranslation } from "react-i18next"

import type { ActivityEntry } from "@/api/types"
import { FONT_SIZE_SM } from "@/theme"

/** `library.missing_volumes`'s `after`: what one analysis found per series, and every search it ran
 *  and page it read — the one record that analysis writes. */

function isRecord(value: unknown): value is Record<string, unknown> {
  return typeof value === "object" && value !== null && !Array.isArray(value)
}

function records(value: unknown): Record<string, unknown>[] {
  return Array.isArray(value) ? value.filter(isRecord) : []
}

/** "2–5、7–9" from `{from, to}` ranges; a range the analysis only guessed at is marked. */
export function missingRangesText(missing: unknown, separator: string, guessed: string): string {
  return records(missing)
    .map((r) => {
      const range = r.from === r.to ? String(r.from) : `${String(r.from)}–${String(r.to)}`
      return r.certain === false ? `${range}${guessed}` : range
    })
    .join(separator)
}

const LABEL_STYLE: CSSProperties = { opacity: 0.65, whiteSpace: "nowrap" }
const VALUE_STYLE: CSSProperties = { margin: 0, wordBreak: "break-word" }

function Row({ label, children }: { label: string; children: ReactNode }) {
  return (
    <>
      <dt style={LABEL_STYLE}>{label}</dt>
      <dd style={VALUE_STYLE}>{children}</dd>
    </>
  )
}

export function MissingVolumesActivityDetails({ entry }: { entry: ActivityEntry }) {
  const { t } = useTranslation()
  const after = isRecord(entry.after) ? entry.after : {}
  const series = records(after.series)
  const searches = records(after.searches)
  const pages = records(after.pages)
  const separator = t("batch.missingListSeparator")
  const guessed = t("activity.missingVolumesGuessed")
  return (
    <div style={{ marginTop: 16 }}>
      <h3 style={{ fontSize: FONT_SIZE_SM, opacity: 0.65 }}>{t("activity.missingVolumesDetails")}</h3>
      <dl style={{ display: "grid", gridTemplateColumns: "auto 1fr", gap: "4px 12px", margin: 0 }}>
        {typeof after.hint === "string" && <Row label={t("activity.missingVolumesHint")}>{after.hint}</Row>}
        <Row label={t("activity.missingVolumesSearch")}>{after.search === true ? t("common.yes") : t("common.no")}</Row>
        {series.map((s, i) => {
          const missing = missingRangesText(s.missing, separator, guessed)
          return (
            <Row key={i} label={typeof s.name === "string" ? s.name : "—"}>
              {missing ? t("activity.missingVolumesLacking", { ranges: missing }) : t("batch.missingNone")}
            </Row>
          )
        })}
        {typeof after.standalone === "number" && after.standalone > 0 && (
          <Row label={t("batch.missingStandalone")}>{after.standalone}</Row>
        )}
        {searches.map((s, i) => (
          <Row key={`s${i}`} label={t("batch.missingSearched")}>
            {String(s.query ?? "")}{" "}
            <span style={{ opacity: 0.65 }}>
              ({typeof s.error === "string" ? s.error : t("batch.missingSearchResults", { n: Number(s.results ?? 0) })})
            </span>
          </Row>
        ))}
        {pages.map((p, i) => (
          <Row key={`p${i}`} label={t(`batch.missingPage.${String(p.status)}`)}>
            <a href={String(p.url)} target="_blank" rel="noopener noreferrer">
              {String(p.url)}
            </a>
          </Row>
        ))}
      </dl>
    </div>
  )
}
