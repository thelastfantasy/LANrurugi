import { useEffect, useMemo, useState } from "react"
import { useTranslation } from "react-i18next"
import { FaFloppyDisk, FaMagnifyingGlass, FaWandMagicSparkles, FaXmark } from "react-icons/fa6"
import { Link } from "react-router-dom"

import { fetchJson, sendJson } from "@/api/client"
import { queryClient } from "@/api/queryClient"
import { BottomSheet, Modal, Tooltip } from "@/components/common-ui/Display"
import { Select } from "@/components/common-ui/Form"
import { Button } from "@/components/common-ui/Form/Button"
import { PHONE_QUERY, useIsNarrowViewport } from "@/hooks/useIsNarrowViewport"
import { useSupportsHover } from "@/hooks/useSupportsHover"
import { buildSearchToken, displayNamespace } from "@/lib/tagFormat"
import { FONT_SIZE_SM, Z_OVERLAY_ABOVE_LEGACY_MODAL, Z_TOOLTIP_ABOVE_OVERLAYS } from "@/theme"


interface TagMatch {
  tag: string
  namespace: string
  value: string
  weight: number
  permanent: boolean
  source?: string
  created_at?: number
}

interface ManualTag {
  tag: string
  namespace: string
  value: string
  created_at: number
  source: string
  search_text?: string
}

interface SearchResponse {
  namespace: string
  query: string
  matches: TagMatch[]
  high_match: boolean
  generated: boolean
  ai_assisted?: boolean
  ai_reason?: string
}

interface GeneratedResponse {
  namespace: string
  query: string
  tag: string
  value: string
  reason: string
  source: string
  permanent: boolean
}

const TAG_NAMESPACES = [
  "artist",
  "circle",
  "group",
  "series",
  "female",
  "male",
  "mixed",
  "other",
  "parody",
  "character",
  "language",
  "cosplayer",
  "category",
  "source",
] as const

const DESKTOP_CONTROL_STYLE: React.CSSProperties = { height: 28, fontSize: 13, boxSizing: "border-box" }
const SHEET_CONTROL_STYLE: React.CSSProperties = { height: 48, fontSize: 16, borderRadius: 6, boxSizing: "border-box" }

function errorText(error: unknown): string {
  return error instanceof Error ? error.message : String(error)
}

function TagToolContent() {
  const { t } = useTranslation()
  const phone = useIsNarrowViewport(PHONE_QUERY)
  const supportsHover = useSupportsHover()
  const controlStyle = phone ? SHEET_CONTROL_STYLE : DESKTOP_CONTROL_STYLE
  const [namespace, setNamespace] = useState("artist")
  const [query, setQuery] = useState("")
  const [matches, setMatches] = useState<TagMatch[]>([])
  const [highMatch, setHighMatch] = useState(false)
  const [aiAssisted, setAiAssisted] = useState(false)
  const [aiReason, setAiReason] = useState("")
  const [searched, setSearched] = useState(false)
  const [generated, setGenerated] = useState<GeneratedResponse | null>(null)
  const [busy, setBusy] = useState(false)
  const [error, setError] = useState("")
  const [permanentTags, setPermanentTags] = useState<ManualTag[]>([])
  const permanentGroups = useMemo(() => {
    const grouped = new Map<string, ManualTag[]>()
    for (const entry of permanentTags) {
      const key = entry.namespace.toLowerCase()
      const rows = grouped.get(key)
      if (rows) rows.push(entry)
      else grouped.set(key, [entry])
    }
    return [...grouped.entries()].sort(([a], [b]) => a.localeCompare(b))
  }, [permanentTags])

  async function refreshPermanent() {
    try {
      setPermanentTags(await fetchJson<ManualTag[]>("/tags/tool/permanent"))
    } catch (e) {
      setError(errorText(e))
    }
  }

  useEffect(() => {
    let active = true
    fetchJson<ManualTag[]>("/tags/tool/permanent").then(
      (list) => {
        if (active) setPermanentTags(list)
      },
      (e: unknown) => {
        if (active) setError(errorText(e))
      },
    )
    return () => {
      active = false
    }
  }, [])

  const ready = namespace.trim().length > 0 && query.trim().length > 0
  const searchPath = (tag: string) => {
    const colon = tag.indexOf(":")
    const token =
      colon > 0
        ? buildSearchToken(tag.slice(0, colon), tag.slice(colon + 1).replace(/^"|"$/g, ""))
        : tag
    return `/?q=${encodeURIComponent(token)}`
  }

  function removeButton(tag: string) {
    const button = (
      <button
        type="button"
        className="tag-tool-remove-btn"
        style={{ width: phone ? 18 : 14, height: phone ? 18 : 14, fontSize: phone ? 11 : 9 }}
        disabled={busy}
        aria-label={t("settings.tagToolRemove")}
        onClick={() => void unregister(tag)}
      >
        <FaXmark aria-hidden="true" />
      </button>
    )
    return supportsHover ? (
      <Tooltip label={t("settings.tagToolRemoveHint")} zIndex={Z_TOOLTIP_ABOVE_OVERLAYS} wrapperStyle={{ display: "inline-flex" }}>
        {button}
      </Tooltip>
    ) : (
      button
    )
  }

  const refreshStats = () => queryClient.invalidateQueries({ queryKey: ["stats"] })

  async function search() {
    if (!ready) {
      setError(t("settings.tagToolQueryRequired"))
      return
    }
    setBusy(true)
    setError("")
    setGenerated(null)
    try {
      const response = await fetchJson<SearchResponse>(
        `/tags/tool/search?namespace=${encodeURIComponent(namespace.trim())}&query=${encodeURIComponent(query.trim())}`,
      )
      setMatches(response.matches)
      setHighMatch(response.high_match)
      setAiAssisted(response.ai_assisted ?? false)
      setAiReason(response.ai_reason ?? "")
      setSearched(true)
    } catch (e) {
      setError(errorText(e))
    } finally {
      setBusy(false)
    }
  }

  async function generate() {
    if (!ready) {
      setError(t("settings.tagToolQueryRequired"))
      return
    }
    setBusy(true)
    setError("")
    try {
      const response = await sendJson<GeneratedResponse>("POST", "/tags/tool/generate", {
        namespace: namespace.trim(),
        query: query.trim(),
      })
      setGenerated(response)
      await refreshStats()
      await refreshPermanent()
      const next = await fetchJson<SearchResponse>(
        `/tags/tool/search?namespace=${encodeURIComponent(response.namespace)}&query=${encodeURIComponent(query.trim())}`,
      )
      setMatches(next.matches)
      setHighMatch(next.high_match)
      setAiAssisted(next.ai_assisted ?? false)
      setAiReason(next.ai_reason ?? "")
      setSearched(true)
    } catch (e) {
      setError(errorText(e))
    } finally {
      setBusy(false)
    }
  }

  async function register() {
    if (!ready) {
      setError(t("settings.tagToolQueryRequired"))
      return
    }
    setBusy(true)
    setError("")
    try {
      await sendJson("POST", "/tags/tool/register", {
        namespace: namespace.trim(),
        value: query.trim(),
        query: query.trim(),
      })
      await refreshStats()
      await refreshPermanent()
      await searchAfterRegister()
    } catch (e) {
      setError(errorText(e))
    } finally {
      setBusy(false)
    }
  }

  async function searchAfterRegister() {
    const response = await fetchJson<SearchResponse>(
      `/tags/tool/search?namespace=${encodeURIComponent(namespace.trim())}&query=${encodeURIComponent(query.trim())}`,
    )
    setMatches(response.matches)
    setHighMatch(response.high_match)
    setSearched(true)
  }

  async function unregister(tag: string) {
    setBusy(true)
    setError("")
    try {
      await sendJson("DELETE", `/tags/tool/register?tag=${encodeURIComponent(tag)}`)
      await refreshStats()
      await refreshPermanent()
      if (searched) await searchAfterRegister()
    } catch (e) {
      setError(errorText(e))
    } finally {
      setBusy(false)
    }
  }

  return (
    <div className={`settings-table${phone ? " tag-tool-form--sheet" : ""}`} style={{ margin: "auto", fontSize: FONT_SIZE_SM }}>
      <p className="tag-tool-desc">{t("settings.tagToolDesc")}</p>
      <div className="tag-tool-form">
        <div className="tag-tool-fields">
          <div className="tag-tool-field tag-tool-field--namespace">
            <span>{t("settings.tagToolNamespace")}</span>
            <Select
              ariaLabel={t("settings.tagToolNamespace") ?? undefined}
              value={namespace}
              onValueChange={setNamespace}
              variant="stdbtn"
              size={phone ? "sheet" : "sm"}
              style={{ minWidth: 0, flex: phone ? "0 0 auto" : 1, width: phone ? "100%" : undefined, ...controlStyle }}
              align="start"
              popupMatchesTrigger
              popupZIndex={Z_OVERLAY_ABOVE_LEGACY_MODAL}
              items={TAG_NAMESPACES.map((ns) => ({
                value: ns,
                label: `${t(`settings.tagToolNamespaceOption.${ns}`)} (${ns})`,
              }))}
            />
          </div>
          <div className="tag-tool-field tag-tool-field--query">
            <label htmlFor="tag-tool-query">{t("settings.tagToolQuery")}</label>
            <input
              id="tag-tool-query"
              className="stdinput"
              style={{ ...controlStyle, flex: phone ? "0 0 auto" : 1, width: phone ? "100%" : undefined }}
              value={query}
              onChange={(e) => setQuery(e.target.value)}
              onKeyDown={(e) => {
                if (e.key === "Enter") void search()
              }}
            />
          </div>
        </div>
        <div className="tag-tool-actions">
          <button type="button" className="stdbtn tag-tool-btn" disabled={busy || !ready} onClick={() => void search()}>
            <FaMagnifyingGlass aria-hidden="true" />
            {t("settings.tagToolSearch")}
          </button>
          <button type="button" className="stdbtn tag-tool-btn" disabled={busy || !ready} onClick={() => void generate()}>
            <FaWandMagicSparkles aria-hidden="true" />
            {busy ? t("settings.tagToolWorking") : t("settings.tagToolGenerate")}
          </button>
          <button type="button" className="stdbtn tag-tool-btn" disabled={busy || !ready} onClick={() => void register()}>
            <FaFloppyDisk aria-hidden="true" />
            {t("settings.tagToolRegister")}
          </button>
        </div>
      </div>
      {error && (
        <p role="alert" className="duplicate-pages-error">
          {error}
        </p>
      )}
      {generated && (
        <>
          <p>{t("settings.tagToolGeneratedResult")}</p>
          <div className="tag-tool-row">
            <div className={`tag-tool-caption ${generated.namespace.toLowerCase()}-tag`}>
              {displayNamespace(generated.namespace)}:
            </div>
            <div className="tag-tool-flow">
              <div className="tag-tool-item">
                <div className="gt gt-single tag-manual">
                  <Link to={searchPath(generated.tag)} title={t("settings.tagToolLinkHint")}>
                    {generated.value}
                  </Link>
                </div>
              </div>
            </div>
          </div>
          {generated.reason && (
            <p className="stdnote">{t("settings.tagToolReason", { reason: generated.reason })}</p>
          )}
        </>
      )}
      {searched && aiAssisted && (
        <p>
          {t("settings.tagToolAiAssisted")}
          {aiReason && <span className="stdnote"> {aiReason}</span>}
        </p>
      )}
      {searched && (
        <p>{highMatch ? t("settings.tagToolHighMatch") : t("settings.tagToolNoHighMatch")}</p>
      )}
      {searched && matches.length === 0 && <p>{t("settings.tagToolNoMatches")}</p>}
      {matches.length > 0 && (
        <div className="tag-tool-row">
          <div className={`tag-tool-caption ${matches[0].namespace.toLowerCase()}-tag`}>
            {displayNamespace(matches[0].namespace)}:
          </div>
          <div className="tag-tool-flow">
            {matches.map((match) => (
              <div key={match.tag} className="tag-tool-item">
                <div className={`gt gt-single${match.permanent ? " tag-manual" : ""}`}>
                  <Link to={searchPath(match.tag)} title={t("settings.tagToolLinkHint")}>
                    {match.value}
                  </Link>
                </div>
                {match.weight > 0 && <span className="tag-tool-weight">({match.weight})</span>}
                {match.permanent && (
                  <>
                    <span className="tag-tool-badge">
                      {match.source === "llm" ? t("settings.tagToolGenerated") : t("settings.tagToolManual")}
                    </span>
                    {removeButton(match.tag)}
                  </>
                )}
              </div>
            ))}
          </div>
        </div>
      )}
      {permanentTags.length > 0 && (
        <>
          <p className="tag-tool-section-title">{t("settings.tagToolPermanentList")}</p>
          {permanentGroups.map(([namespace, entries]) => (
            <div key={namespace} className="tag-tool-row">
              <div className={`tag-tool-caption ${namespace.toLowerCase()}-tag`}>
                {displayNamespace(namespace)}:
              </div>
              <div className="tag-tool-flow">
                {entries.map((entry) => (
                  <div key={entry.tag} className="tag-tool-item">
                    <div className={`gt gt-single${entry.source === "manual" ? " tag-manual" : ""}`}>
                      <Link to={searchPath(entry.tag)} title={`${entry.tag} — ${t("settings.tagToolLinkHint")}`}>
                        {entry.value}
                      </Link>
                    </div>
                    <span className="tag-tool-badge">
                      {entry.source === "llm" ? t("settings.tagToolGenerated") : t("settings.tagToolManual")}
                    </span>
                    {removeButton(entry.tag)}
                  </div>
                ))}
              </div>
            </div>
          ))}
        </>
      )}
    </div>
  )
}

function TagToolDialog({ onClose }: { onClose: () => void }) {
  const { t } = useTranslation()
  const phone = useIsNarrowViewport(PHONE_QUERY)
  const [sheetOpen, setSheetOpen] = useState(false)
  useEffect(() => {
    if (!phone) return
    const frame = requestAnimationFrame(() => setSheetOpen(true))
    return () => cancelAnimationFrame(frame)
  }, [phone])

  if (phone) {
    return (
      <BottomSheet
        open={sheetOpen}
        onClose={() => setSheetOpen(false)}
        onExited={onClose}
        cancelLabel={t("common.close")}
        aboveKeyboard
      >
        <div style={{ textAlign: "left", padding: "8px 0 0" }}>
          <h3 className="ih" style={{ fontSize: "1.1em", margin: "0 0 8px" }}>
            {t("settings.tagTool")}
          </h3>
          <TagToolContent />
        </div>
      </BottomSheet>
    )
  }
  return (
    <Modal onClose={onClose} width={720} textAlign="left">
      <h3 className="ih" style={{ fontSize: "1.1em", margin: "0 0 8px" }}>
        {t("settings.tagTool")}
      </h3>
      <TagToolContent />
      <div style={{ display: "flex", justifyContent: "flex-end", marginTop: 8 }}>
        <button type="button" className="stdbtn" onClick={onClose}>
          {t("common.close")}
        </button>
      </div>
    </Modal>
  )
}

/** Settings-page left-column entry point for the tag tool dialog. */
export function TagToolButton() {
  const { t } = useTranslation()
  const [open, setOpen] = useState(false)
  return (
    <>
      <Button id="tag-tool" onClick={() => setOpen(true)}>
        {t("settings.tagTool")}
      </Button>
      {open && <TagToolDialog onClose={() => setOpen(false)} />}
    </>
  )
}
