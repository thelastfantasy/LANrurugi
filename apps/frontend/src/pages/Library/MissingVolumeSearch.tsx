import { useQuery } from "@tanstack/react-query"
import { type ReactElement, useState } from "react"
import { useTranslation } from "react-i18next"

import { fetchJson } from "@/api/client"
import { usePreferences, useUpdatePreferences } from "@/api/hooks"
import type { SearchSite } from "@/api/types"
import { Menu, MenuItem, MenuSeparator, Tooltip } from "@/components/common-ui/Display"
import { Input } from "@/components/common-ui/Form"
import { copyWithToast } from "@/lib/clipboard"
import { searchUrl } from "@/lib/utils/volumeSearch"
import { Z_OVERLAY_ABOVE_DRAWER } from "@/theme"
import { toast } from "@/toast"

/** An info icon whose tooltip lists the reference sites the AI may open on its own
 *  (`GET /archives/missing-volumes/sites`). */
export function TrustedSitesHint() {
  const { t } = useTranslation()
  const { data } = useQuery({
    queryKey: ["missing-volumes", "sites"],
    queryFn: () => fetchJson<{ sites: string[] }>("/archives/missing-volumes/sites"),
    staleTime: Infinity,
  })
  if (!data || data.sites.length === 0) return null
  return (
    <Tooltip
      label={
        <div className="missing-volume-trusted">
          <div>{t("batch.missingTrustedSites")}</div>
          <ul>
            {data.sites.map((site) => (
              <li key={site}>{site}</li>
            ))}
          </ul>
        </div>
      }
    >
      <i className="fa fa-circle-info missing-volume-trusted-icon" aria-label={t("batch.missingTrustedSites")} />
    </Tooltip>
  )
}

/** Height shared by the site editor's inputs and its delete button. */
const ROW_HEIGHT = 28

function originOf(url: string): string | null {
  try {
    return new URL(url.split("{q}").join("q")).origin
  } catch {
    return null
  }
}

/** A search site's own icon (`/favicon.ico` of its address), fetched by the browser straight from
 *  that site; a globe when it has none or the address is not yet a URL. */
export function SiteIcon({ url }: { url: string }) {
  const [failed, setFailed] = useState(false)
  const origin = originOf(url)
  // A new address gets a new try.
  const [triedFor, setTriedFor] = useState(origin)
  if (triedFor !== origin) {
    setTriedFor(origin)
    setFailed(false)
  }
  if (!origin || failed) return <i className="fa fa-globe missing-volume-site-icon" aria-hidden="true" />
  return (
    <img
      className="missing-volume-site-icon"
      src={`${origin}/favicon.ico`}
      alt=""
      referrerPolicy="no-referrer"
      onError={() => setFailed(true)}
    />
  )
}

/** The account's search sites (`GET /preferences`). */
export function useSearchSites(): SearchSite[] {
  return usePreferences().data?.missing_volume_search_sites ?? []
}

/** Opens `query` on one of the account's search sites, in a new tab — the search itself happens on
 *  the site's own page, however that site works — or copies it. */
export function VolumeSearchMenu({
  trigger,
  query,
  sites,
}: {
  trigger: ReactElement
  query: string
  sites: SearchSite[]
}) {
  const { t } = useTranslation()
  return (
    <Menu trigger={trigger} zIndex={Z_OVERLAY_ABOVE_DRAWER} align="start">
      {sites.map((site) => (
        <MenuItem
          key={`${site.name}\u0000${site.url}`}
          onClick={() => window.open(searchUrl(site.url, query), "_blank", "noopener,noreferrer")}
        >
          <SiteIcon url={site.url} /> {t("batch.missingSearchOn", { site: site.name })}
        </MenuItem>
      ))}
      {sites.length === 0 && <MenuItem disabled>{t("batch.missingNoSearchSites")}</MenuItem>}
      <MenuSeparator />
      <MenuItem
        onClick={() =>
          void copyWithToast(query, t("batch.missingQueryCopied"), t("batch.missingQueryCopyFailed"))
        }
      >
        {t("batch.missingCopyQuery", { query })}
      </MenuItem>
    </Menu>
  )
}

/** The account's search sites, editable in place: a name and an address with `{q}` per row. */
export function SearchSitesEditor() {
  const { t } = useTranslation()
  const saved = useSearchSites()
  const update = useUpdatePreferences()
  const [open, setOpen] = useState(false)
  const [rows, setRows] = useState<SearchSite[]>([])

  function begin() {
    setRows(saved.length > 0 ? saved : [{ name: "", url: "" }])
    setOpen(true)
  }

  async function save() {
    const sites = rows
      .map((r) => ({ name: r.name.trim(), url: r.url.trim() }))
      .filter((r) => r.name || r.url)
    try {
      await update.mutateAsync({ missing_volume_search_sites: sites })
      setOpen(false)
      toast({ text: t("batch.missingSitesSaved") ?? undefined, icon: "success" })
    } catch (err) {
      toast({ text: err instanceof Error ? err.message : String(err), icon: "error" })
    }
  }

  const change = (index: number, field: keyof SearchSite, value: string) =>
    setRows((prev) => prev.map((r, i) => (i === index ? { ...r, [field]: value } : r)))

  if (!open) {
    return (
      <button type="button" className="stdbtn missing-volume-sites-toggle" onClick={begin}>
        <i className="fa fa-magnifying-glass" aria-hidden="true" />{" "}
        {t("batch.missingEditSites", { n: saved.length })}
      </button>
    )
  }
  return (
    <div className="missing-volume-sites">
      <p className="batch-ops-hint">{t("batch.missingSitesHelp")}</p>
      {rows.map((row, index) => (
        <div key={index} className="missing-volume-site-row">
          <SiteIcon url={row.url} />
          <Input
            value={row.name}
            onValueChange={(v) => change(index, "name", v)}
            placeholder={t("batch.missingSiteName") ?? undefined}
            className="missing-volume-site-name"
            style={{ height: ROW_HEIGHT }}
          />
          <Input
            value={row.url}
            onValueChange={(v) => change(index, "url", v)}
            placeholder="https://example.com/search?q={q}"
            className="missing-volume-site-url"
            style={{ height: ROW_HEIGHT }}
          />
          <button
            type="button"
            className="stdbtn missing-volume-site-delete"
            aria-label={t("common.delete") ?? undefined}
            title={t("common.delete") ?? undefined}
            onClick={() => setRows((prev) => prev.filter((_, i) => i !== index))}
          >
            <i className="fa fa-times" aria-hidden="true" />
          </button>
        </div>
      ))}
      <div className="missing-volume-site-actions">
        <button type="button" className="stdbtn" onClick={() => setRows((prev) => [...prev, { name: "", url: "" }])}>
          {t("batch.missingAddSite")}
        </button>
        <button type="button" className="stdbtn" disabled={update.isPending} onClick={() => void save()}>
          {t("Save")}
        </button>
        <button type="button" className="stdbtn" onClick={() => setOpen(false)}>
          {t("common.cancel")}
        </button>
      </div>
    </div>
  )
}
