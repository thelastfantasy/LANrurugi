import { Fragment, type ReactNode, useState } from "react"
import { useTranslation } from "react-i18next"
import { Link } from "react-router-dom"

import { useArchiveOrigin, useTankoubonOrigins } from "@/api/hooks"
import type { ArchiveOrigin, OriginKind } from "@/api/types"
import { formatDateTime } from "@/lib/dateFormat"
import { routes } from "@/lib/routes"
import { isTankoubonId } from "@/lib/utils/isTankoubonId"
import { SubscriptionsModal } from "@/pages/Upload/SubscriptionsModal"

const KIND_ICON: Record<OriginKind, string> = {
  upload: "fa-upload",
  download: "fa-download",
  subscription: "fa-rss",
  share_import: "fa-share-nodes",
  scan: "fa-folder-open",
  split: "fa-scissors",
  deduplicated: "fa-clone",
}

/** What an origin points at, as it stands now. */
export interface OriginRefs {
  split_from_exists?: boolean
  split_from_title?: string
  subscription_exists?: boolean
}

/** Struck through: what the origin names no longer exists. */
const gone = { textDecoration: "line-through", opacity: 0.7 } as const

function OriginDetails({ origin, refs = {} }: { origin: ArchiveOrigin; refs?: OriginRefs }) {
  const { t } = useTranslation()
  const [subscriptionOpen, setSubscriptionOpen] = useState(false)
  const rows: [string, ReactNode][] = []
  const time = (s: number | undefined) => (s ? formatDateTime(s * 1000) : "")
  if (origin.filename) rows.push([t("origin.filename"), origin.filename])
  if (origin.subscription_name)
    rows.push([
      t("origin.subscription"),
      refs.subscription_exists === false || !origin.subscription_id ? (
        <span key="sub" style={refs.subscription_exists === false ? gone : undefined} title={t("origin.deleted")}>
          {origin.subscription_name}
        </span>
      ) : (
        <button
          key="sub"
          type="button"
          onClick={() => setSubscriptionOpen(true)}
          style={{ background: "none", border: 0, padding: 0, cursor: "pointer", color: "inherit", font: "inherit", textDecoration: "underline" }}
        >
          {origin.subscription_name}
        </button>
      ),
    ])
  if (origin.url) {
    const href = /^https?:\/\//.test(origin.url) ? origin.url : `https://${origin.url}`
    rows.push([
      t("origin.url"),
      <a key="url" href={href} target="_blank" rel="noreferrer">
        {origin.url}
      </a>,
    ])
  }
  if (origin.plugin) rows.push([t("origin.plugin"), origin.plugin])
  if (origin.share_label) rows.push([t("origin.share"), origin.share_label])
  if (origin.split_from)
    rows.push([
      t("origin.splitFrom"),
      refs.split_from_exists === false ? (
        <span key="split" style={gone} title={t("origin.deleted")}>
          {origin.split_from}
        </span>
      ) : (
        <Link key="split" to={routes.readerOverview(origin.split_from)}>
          {refs.split_from_title ?? origin.split_from}
        </Link>
      ),
    ])
  if (origin.queued_at)
    rows.push([origin.kind === "subscription" ? t("origin.matchedAt") : t("origin.queuedAt"), time(origin.queued_at)])
  rows.push([t("origin.ingestedAt"), time(origin.at)])
  return (
    <div>
      <div style={{ fontWeight: "bold", marginBottom: 4 }}>
        <i className={`fa ${KIND_ICON[origin.kind]}`} aria-hidden="true" /> {t(`origin.kind.${origin.kind}`)}
        {origin.backfilled && (
          <span className="text-xs" style={{ opacity: 0.7, marginLeft: 6 }}>
            {t("origin.backfilled")}
          </span>
        )}
      </div>
      {subscriptionOpen && origin.subscription_id && (
        <SubscriptionsModal initialSubscription={origin.subscription_id} onClose={() => setSubscriptionOpen(false)} />
      )}
      {/* The label column only as wide as its longest label, so values sit right beside it. */}
      <div
        className="origin-table"
        style={{ display: "grid", gridTemplateColumns: "max-content minmax(0, 1fr)", columnGap: 16, rowGap: 2, fontSize: "0.9em" }}
      >
        {rows.map(([label, value]) => (
          <Fragment key={label}>
            <div style={{ whiteSpace: "nowrap", opacity: 0.75 }}>{label}</div>
            <div style={{ wordBreak: "break-all" }}>{value}</div>
          </Fragment>
        ))}
      </div>
      {(origin.updates ?? []).length > 0 && (
        <div style={{ marginTop: 4, fontSize: "0.9em" }}>
          {t("origin.updates", { count: origin.updates?.length ?? 0 })}
          <ul style={{ margin: "2px 0 0 18px" }}>
            {origin.updates?.map((u) => (
              <li key={`${u.at}-${u.kind}`}>
                {time(u.at)} · {t(`origin.kind.${u.kind}`)}
                {u.url ? ` · ${u.url}` : ""}
              </li>
            ))}
          </ul>
        </div>
      )}
    </div>
  )
}

function ArchiveOriginView({ id }: { id: string }) {
  const { t } = useTranslation()
  const origin = useArchiveOrigin(id)
  if (origin.isPending) return <p>{t("common.loading")}</p>
  if (!origin.data?.origin) return <p style={{ opacity: 0.75 }}>{t("origin.unrecorded")}</p>
  return <OriginDetails origin={origin.data.origin} refs={origin.data.refs} />
}

/** A tankoubon's origins as one line of counts; each volume's own origin is in its row of the
 *  member table. */
function TankoubonOriginView({ id }: { id: string }) {
  const { t } = useTranslation()
  const origins = useTankoubonOrigins(id)
  if (origins.isPending) return <p>{t("common.loading")}</p>
  const members = origins.data?.members ?? []
  const counts = new Map<string, number>()
  for (const m of members) {
    const key = m.origin?.kind ?? "unrecorded"
    counts.set(key, (counts.get(key) ?? 0) + 1)
  }
  if (members.length > 0 && counts.get("unrecorded") === members.length) {
    return <p style={{ opacity: 0.75 }}>{t("origin.allUnrecorded", { count: members.length })}</p>
  }
  return (
    <p>
      {[...counts.entries()]
        .map(([kind, n]) => `${kind === "unrecorded" ? t("origin.unrecordedShort") : t(`origin.kind.${kind}`)} ${n}`)
        .join(" · ")}
    </p>
  )
}

/** Where an archive came from, or each member's for a tankoubon (035). */
export function OriginSection({ id }: { id: string }) {
  return isTankoubonId(id) ? <TankoubonOriginView id={id} /> : <ArchiveOriginView id={id} />
}
