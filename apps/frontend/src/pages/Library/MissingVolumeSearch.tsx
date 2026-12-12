import { type ReactElement, useState } from "react"
import { useTranslation } from "react-i18next"

import { usePreferences, useUpdatePreferences } from "@/api/hooks"
import type { SearchSite } from "@/api/types"
import { Menu, MenuItem, MenuSeparator } from "@/components/common-ui/Display"
import { Input } from "@/components/common-ui/Form"
import { copyWithToast } from "@/lib/clipboard"
import { searchUrl } from "@/lib/utils/volumeSearch"
import { Z_OVERLAY_ABOVE_DRAWER } from "@/theme"
import { toast } from "@/toast"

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
          {t("batch.missingSearchOn", { site: site.name })}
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
          <Input
            value={row.name}
            onValueChange={(v) => change(index, "name", v)}
            placeholder={t("batch.missingSiteName") ?? undefined}
            className="missing-volume-site-name"
          />
          <Input
            value={row.url}
            onValueChange={(v) => change(index, "url", v)}
            placeholder="https://example.com/search?q={q}"
            className="missing-volume-site-url"
          />
          <button
            type="button"
            className="stdbtn"
            aria-label={t("common.delete") ?? undefined}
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
