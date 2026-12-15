import { useQueryClient } from "@tanstack/react-query"
import type { TFunction } from "i18next"
import { type ReactNode, useState } from "react"
import { useTranslation } from "react-i18next"
import type { IconType } from "react-icons"
import {
  FaChartColumn,
  FaEraser,
  FaFolderPlus,
  FaLayerGroup,
  FaLink,
  FaPuzzlePiece,
  FaRuler,
  FaTableColumns,
  FaTags,
} from "react-icons/fa6"

import { ApiError, fetchJson, pollJob, sendJson, sleep } from "@/api/client"
import {
  useBatchDeleteArchives,
  useCategories,
  useDeleteAutoUpdate,
  usePlugins,
  useSetAutoUpdate,
  useSettings,
  useStats,
} from "@/api/hooks"
import type {
  ArchiveMetadata,
  MissingVolumeReport,
  TankoubonMetadata,
  VersionChainResult,
  VersionChainSummary,
} from "@/api/types"
import { BatchStats } from "@/components/ArchiveStats/BatchStats"
import { CheckboxField, Input, NumberInput, RadioGroup, RadioItem, Select } from "@/components/common-ui/Form"
import { Link } from "@/components/common-ui/Link"
import { TagInput } from "@/components/Form"
import { invalidateLibraryData } from "@/CrossTabSync"
import { choiceDialog, confirmDialog } from "@/dialog"
import { postDataChange } from "@/lib/crossTabData"
import { routes } from "@/lib/routes"
import { isTankoubonId } from "@/lib/utils/isTankoubonId"
import { sortCategories } from "@/lib/utils/sortCategories"
import { SelectionCompare } from "@/pages/DuplicateCompare/SelectionCompare"
import { MEMBER_COLORS } from "@/pages/DuplicateCompare/sideColors"
import { MissingVolumeResults } from "@/pages/Library/MissingVolumeResults"
import { SearchSitesEditor, TrustedSitesHint } from "@/pages/Library/MissingVolumeSearch"
import { findSourcePlugin } from "@/pages/Upload/shared"
import { Z_OVERLAY_ABOVE_DRAWER } from "@/theme"
import { toast } from "@/toast"

/** The analysis job's phases (`missing_volumes::run`), each with its own status line. */
const MISSING_STEPS = ["pages", "classify", "review", "search", "fetch"]

type ScrapeOutcome = "ok" | "failed" | "none"

type Operation = "plugin" | "clearnew" | "tagrules" | "addtags" | "addcat" | "chains" | "missing" | "stats" | "compare"

/** Legacy's own progress line uses a DOM-id template, not `{{}}` interpolation — substituted the
 * same way rather than adding a second, differently-shaped key across all 14 locales. */
function formatProgress(t: TFunction, done: number, total: number): string {
  return t('Processed <span id="arcs"></span> out of <span id="totalarcs"></span>')
    .replace('<span id="arcs"></span>', String(done))
    .replace('<span id="totalarcs"></span>', String(total))
}

/** Every field matches the panel's 36px buttons (`.batch-ops-start`/`.batch-ops-back`). */
const CONTROL = { width: "100%", height: 36, margin: 0, boxSizing: "border-box" } as const

/** Names what will actually happen: Tankoubons and archives counted apart, and a dissolved
 *  Tankoubon never described as deleted. */
function deleteMessage(t: TFunction, tanks: number, archives: number, tankMode: string | null): string {
  if (tanks === 0) return t("batch.confirmDeleteSelectedN", { n: archives })
  if (tankMode === "recycle") {
    return archives === 0
      ? t("batch.confirmRecycleTanksN", { tanks })
      : t("batch.confirmRecycleTanksAndArchives", { tanks, archives })
  }
  return t("batch.confirmDissolveTanksAndDeleteArchives", { tanks, archives })
}

const fetchArchive = (id: string) => fetchJson<ArchiveMetadata>(`/archives/${id}/metadata`)

export type BatchActions = ReturnType<typeof useBatchActions>

/** The batch operations over a selection (legacy's batch.html.tt2), run archive by archive.
 *  One instance per drawer, shared by its one-tap buttons and its batch view, so the two can never
 *  run at once. Tankoubon ids are skipped by the per-archive operations. */
export function useBatchActions(
  ids: string[],
  /** Ids the server really deleted, so the selection can drop them. */
  onRemoved: (ids: string[]) => void,
) {
  const { t, i18n } = useTranslation()
  const plugins = usePlugins("metadata")
  const settings = useSettings()
  const queryClient = useQueryClient()
  const batchDeleteArchives = useBatchDeleteArchives()
  const [busy, setBusy] = useState(false)
  const [status, setStatus] = useState<string | null>(null)

  const archiveIds = ids.filter((id) => !isTankoubonId(id))
  const tankIds = ids.filter(isTankoubonId)
  const [chains, setChains] = useState<VersionChainSummary | null>(null)
  const [missing, setMissing] = useState<MissingVolumeReport | null>(null)

  function finish(changed: string[]) {
    invalidateLibraryData(queryClient)
    postDataChange({ changed })
  }

  /** Runs `step` over each target archive id in turn, reporting progress as it goes. */
  async function eachArchive(
    step: (id: string, index: number) => Promise<void>,
    targets: string[] = archiveIds,
  ) {
    setBusy(true)
    setStatus(formatProgress(t, 0, targets.length))
    try {
      for (const [index, id] of targets.entries()) {
        await step(id, index)
        setStatus(formatProgress(t, index + 1, targets.length))
      }
      finish(targets)
    } finally {
      setBusy(false)
    }
  }

  const replaceTitles = settings.data?.replacetitles ?? true

  /** Runs one plugin on one archive and writes its answer straight back (a batch has no review
   *  step, unlike the Edit page's staging-then-Save flow). Tags are merged, never replaced; a
   *  locked title is left as it is. */
  async function runPluginOn(id: string, plugin: string, arg = ""): Promise<boolean> {
    const result = await sendJson<{
      success: number
      data?: { tags?: string; title?: string; summary?: string }
    }>("POST", `/plugins/use?${new URLSearchParams({ plugin, id, arg })}`).catch(() => null)
    if (!result?.success || !result.data) return false
    const { tags: newTags, title, summary } = result.data
    if (newTags || (title && replaceTitles) || summary) {
      const archive = await fetchArchive(id)
      const newTitle = title && replaceTitles && !archive.title_locked ? title : undefined
      const mergedTags = newTags
        ? Array.from(
            new Set([...archive.tags.split(","), ...newTags.split(",")].map((tg) => tg.trim()).filter(Boolean)),
          ).join(", ")
        : undefined
      await fetch(
        `/api/archives/${id}/metadata?${new URLSearchParams({
          ...(mergedTags !== undefined && { tags: mergedTags }),
          ...(newTitle && { title: newTitle }),
          ...(summary && { summary }),
        })}`,
        { method: "PUT" },
      )
    }
    return true
  }

  /** The Edit page's "auto scrape", per archive: the plugin its `source:` tag belongs to, else the
   *  enabled chain ingest runs. */
  async function autoScrape(id: string): Promise<ScrapeOutcome> {
    const archive = await fetchArchive(id).catch(() => null)
    if (!archive) return "failed"
    const source = findSourcePlugin(plugins.data, archive.tags)
    if (source) {
      const ok = await runPluginOn(id, source.plugin.namespace, source.plugin.oneshot_arg ? source.url : "")
      return ok ? "ok" : "failed"
    }
    const result = await sendJson<{ successes: number; failures: number }>(
      "POST",
      `/plugins/auto?${new URLSearchParams({ id })}`,
    ).catch(() => null)
    if (!result) return "failed"
    if (result.successes > 0) return "ok"
    return result.failures > 0 ? "failed" : "none"
  }

  /** `plugin` empty means auto scrape. */
  async function scrape(plugin = "", interval = 0) {
    const tally: Record<ScrapeOutcome, number> = { ok: 0, failed: 0, none: 0 }
    await eachArchive(async (id, index) => {
      const outcome = !plugin ? await autoScrape(id) : (await runPluginOn(id, plugin)) ? "ok" : "failed"
      tally[outcome] += 1
      if (interval > 0 && index + 1 < archiveIds.length) await sleep(interval * 1000)
    })
    const summary = t("batch.scrapeSummary", { ok: tally.ok, failed: tally.failed, none: tally.none })
    setStatus(summary)
    toast({ text: summary, icon: tally.failed > 0 ? "warning" : "success" })
  }

  const clearNewFlag = () =>
    eachArchive(async (id) => {
      await fetch(`/api/archives/${id}/isnew`, { method: "DELETE" })
    })

  /** Adds `newTags` (comma-separated) to every selected archive, skipping any it already carries.
   *  With `includeTankoubonMembers`, each selected Tankoubon is expanded to its member archives
   *  (deduplicated against directly selected archives). */
  const addTags = async (newTags: string, includeTankoubonMembers = false) => {
    let targets = archiveIds
    if (includeTankoubonMembers && tankIds.length > 0) {
      const expanded = new Set(archiveIds)
      for (const tankId of tankIds) {
        const tank = await fetchJson<TankoubonMetadata>(`/tankoubons/${tankId}`).catch(() => null)
        for (const member of tank?.archives ?? []) expanded.add(member)
      }
      targets = [...expanded]
    }
    await eachArchive(async (id) => {
      const archive = await fetchArchive(id)
      const have = archive.tags.split(",").map((tg) => tg.trim()).filter(Boolean)
      const lower = new Set(have.map((tg) => tg.toLowerCase()))
      const extra = newTags
        .split(",")
        .map((tg) => tg.trim())
        .filter((tg) => tg && !lower.has(tg.toLowerCase()))
      if (extra.length === 0) return
      const tags = [...have, ...extra].join(", ")
      await fetch(`/api/archives/${id}/metadata?${new URLSearchParams({ tags })}`, { method: "PUT" })
    }, targets)
  }

  /** Legacy's "apply tag rules": the configured rules rewrite each archive's tags; an archive they
   *  leave unchanged is not written. */
  async function applyTagRules() {
    let changed = 0
    await eachArchive(async (id) => {
      const archive = await fetchArchive(id)
      const { tags } = await sendJson<{ tags: string }>("POST", "/tag-rules/apply", { tags: archive.tags })
      const normalize = (value: string) =>
        value.split(",").map((tg) => tg.trim()).filter(Boolean).join(",")
      if (normalize(tags) === normalize(archive.tags)) return
      await fetch(`/api/archives/${id}/metadata?${new URLSearchParams({ tags })}`, { method: "PUT" })
      changed += 1
    })
    const text = t("batch.tagRulesSummary", { changed, total: archiveIds.length })
    setStatus(text)
    toast({ text, icon: "success" })
  }

  const addToCategory = (categoryId: string) =>
    eachArchive(async (id) => {
      await fetch(`/api/categories/${categoryId}/${id}`, { method: "PUT" })
    })

  /** Archives go through the batch endpoint; Tankoubons are not archives, so each is deleted
   *  the way the grid deletes one — dissolved or recycled whole, as the user picks. */
  async function deleteSelected() {
    let tankMode: string | null = null
    if (tankIds.length > 0) {
      tankMode = await choiceDialog(t("batch.tankDeleteChoice", { n: tankIds.length }), [
        { value: "dissolve", label: t("library.dissolveTankoubonOnly") },
        { value: "recycle", label: t("library.recycleWholeTankoubon"), danger: true },
      ])
      if (tankMode === null) return
    }
    // Only dissolving Tankoubons puts nothing in the recycle bin; the choice above was the confirmation.
    const recycles = archiveIds.length > 0 || tankMode === "recycle"
    if (recycles && !(await confirmDialog(deleteMessage(t, tankIds.length, archiveIds.length, tankMode), true, true))) {
      return
    }
    setBusy(true)
    setStatus(null)
    const removed: string[] = []
    const failed: string[] = []
    try {
      // Tankoubons first: recycling one takes its members along, and dissolving one frees its
      // members, which the batch endpoint otherwise refuses to delete.
      const takenAlong = new Set<string>()
      for (const tankId of tankIds) {
        const members =
          tankMode === "recycle"
            ? ((await fetchJson<TankoubonMetadata>(`/tankoubons/${tankId}`).catch(() => null))?.archives ?? [])
            : []
        const query = tankMode === "recycle" ? "?mode=recycle" : ""
        const response = await fetch(`/api/tankoubons/${tankId}${query}`, { method: "DELETE" }).catch(() => null)
        if (response?.ok) {
          removed.push(tankId)
          for (const member of members) takenAlong.add(member)
        } else {
          failed.push(tankId)
        }
      }
      for (const member of takenAlong) if (archiveIds.includes(member)) removed.push(member)
      const rest = archiveIds.filter((id) => !takenAlong.has(id))
      if (rest.length > 0) {
        const response = await batchDeleteArchives.mutateAsync(rest)
        for (const r of response.results) {
          if (r.success) removed.push(r.id)
          else failed.push(r.error ? `${r.id}: ${r.error}` : r.id)
        }
      }
      if (failed.length === 0) {
        toast({ text: formatProgress(t, removed.length, ids.length), icon: "success" })
      } else {
        const message = t("batch.deletedNOfMFailed", { deleted: removed.length, total: ids.length })
        setStatus(message ?? null)
        // "warning", not "error": the requests themselves went through with a real result each.
        toast({ heading: message ?? undefined, text: failed.join("\n"), icon: "warning" })
      }
    } catch (err) {
      toast({
        heading: t("batch.deleteRequestFailed") ?? undefined,
        text: err instanceof ApiError ? err.message : String(err),
        icon: "error",
      })
    } finally {
      postDataChange({ removed })
      invalidateLibraryData(queryClient)
      void queryClient.invalidateQueries({ queryKey: ["recycle-bin"] })
      onRemoved(removed)
      setBusy(false)
    }
  }

  /** A server-side job: a selection can be thousands of archives, asked at each site's own pace. */
  async function checkVersionChains() {
    setBusy(true)
    setChains(null)
    setStatus(formatProgress(t, 0, archiveIds.length))
    try {
      const { job } = await sendJson<{ job: string }>("POST", "/archives/version-chains", { ids: archiveIds })
      let record = await pollJob(job)
      while (record.state === "inactive" || record.state === "active") {
        setStatus(formatProgress(t, Math.round((record.progress ?? 0) * archiveIds.length), archiveIds.length))
        await sleep(1000)
        record = await pollJob(job)
      }
      if (record.state === "failed" || !record.notes) throw new Error(record.error ?? "failed")
      const summary = record.notes as VersionChainSummary
      setChains(summary)
      const text = t("batch.chainsSummary", {
        filled: summary.filled,
        present: summary.present,
        none: summary.none,
        unsupported: summary.unsupported,
        error: summary.error,
      })
      setStatus(text)
      toast({ text, icon: summary.unsupported + summary.error > 0 ? "warning" : "success" })
    } catch (err) {
      setStatus(null)
      toast({ text: err instanceof ApiError ? err.message : String(err), icon: "error" })
    } finally {
      setBusy(false)
    }
  }

  /** A server-side job too: the model reads titles in chunks, and a long request would be cut by a
   *  reverse proxy. Tankoubons go along as they are; the server expands them to their members. */
  async function analyzeMissingVolumes(hint: string, search: boolean) {
    setBusy(true)
    setMissing(null)
    setStatus(t("batch.missingRunning"))
    try {
      const { job } = await sendJson<{ job: string }>("POST", "/archives/missing-volumes", {
        ids,
        hint,
        lang: i18n.language,
        search,
      })
      let record = await pollJob(job)
      while (record.state === "inactive" || record.state === "active") {
        const step = record.phase
        const label = step && MISSING_STEPS.includes(step) ? t(`batch.missingStep.${step}`) : t("batch.missingRunning")
        setStatus(`${label} ${Math.round((record.progress ?? 0) * 100)}%`)
        await sleep(1000)
        record = await pollJob(job)
      }
      if (record.state === "failed" || !record.notes) {
        if (record.error === "stopped") {
          setStatus(t("batch.missingStopped"))
          return
        }
        throw new Error(record.error ?? "failed")
      }
      const report = record.notes as MissingVolumeReport
      setMissing(report)
      setStatus(t("batch.missingSummary", { series: report.series.length, standalone: report.standalone.length }))
    } catch (err) {
      setStatus(null)
      const message = err instanceof ApiError ? err.message : String(err)
      toast({
        text: message.includes("llm_not_configured") ? t("batch.missingNotConfigured") : message,
        icon: "error",
      })
    } finally {
      setBusy(false)
    }
  }

  function stopMissingVolumes() {
    void sendJson("POST", "/archives/missing-volumes/stop").catch(() => undefined)
  }

  return {
    busy,
    status,
    chains,
    setChains,
    checkVersionChains,
    missing,
    analyzeMissingVolumes,
    stopMissingVolumes,
    ids,
    archiveCount: archiveIds.length,
    tankCount: tankIds.length,
    plugins: plugins.data,
    scrape,
    clearNewFlag,
    addTags,
    applyTagRules,
    addToCategory,
    deleteSelected,
  }
}

/** The drawer's batch view: the operations that need settings first. Auto scrape, sharing and
 *  deleting are also one-tap buttons on the drawer's first level. */
export function BatchOperations({ actions }: { actions: BatchActions }) {
  const { t } = useTranslation()
  const categories = useCategories()
  const settings = useSettings()
  const stats = useStats(2)
  const tagSuggestions = (stats.data ?? []).map((s) => (s.namespace ? `${s.namespace}:${s.text}` : s.text))
  const { busy, status, archiveCount } = actions

  const [operation, setOperation] = useState<Operation>("plugin")
  const [tagToAdd, setTagToAdd] = useState("")
  const [addTagsToTankMembers, setAddTagsToTankMembers] = useState(false)
  const [categoryTarget, setCategoryTarget] = useState("")
  const [pluginNamespace, setPluginNamespace] = useState("")
  const [scrapeMode, setScrapeMode] = useState<"auto" | "plugin">("auto")
  const [pluginInterval, setPluginInterval] = useState(0)
  const [comparing, setComparing] = useState(false)
  const [missingHint, setMissingHint] = useState("")
  const [missingSearch, setMissingSearch] = useState(true)
  // Archives only (a Tankoubon has no pages of its own to line up), and no more than the view has
  // colors and digit keys for.
  const compareBlocked = actions.ids.some(isTankoubonId)
    ? t("batch.compareNoTankoubon")
    : actions.ids.length < 2
      ? t("batch.compareNeedsTwo")
      : actions.ids.length > MEMBER_COLORS.length
        ? t("batch.compareTooMany", { n: MEMBER_COLORS.length })
        : null

  const ready =
    (operation === "missing"
      ? actions.ids.length > 0
      : operation === "addtags"
        ? archiveCount > 0 || (addTagsToTankMembers && actions.tankCount > 0)
        : archiveCount > 0) &&
    (operation === "plugin"
      ? scrapeMode === "auto" || Boolean(pluginNamespace)
      : operation === "addtags"
        ? Boolean(tagToAdd.trim())
        : operation === "addcat"
          ? Boolean(categoryTarget)
          : true)

  async function run() {
    if (operation === "plugin") return actions.scrape(scrapeMode === "auto" ? "" : pluginNamespace, pluginInterval)
    if (operation === "clearnew") return actions.clearNewFlag()
    if (operation === "addcat") return actions.addToCategory(categoryTarget)
    if (operation === "chains") return actions.checkVersionChains()
    if (operation === "tagrules") return actions.applyTagRules()
    if (operation === "missing") return actions.analyzeMissingVolumes(missingHint.trim(), missingSearch)
    await actions.addTags(tagToAdd, addTagsToTankMembers)
    setTagToAdd("")
  }

  // Icons rather than emoji: emoji glyphs differ in width from font to font, so the labels after
  // them did not line up; every icon here sits in the same fixed-width box.
  const opLabel = (Icon: IconType, text: string) => (
    <span style={{ display: "inline-flex", alignItems: "center", gap: 6 }}>
      <span style={{ display: "inline-flex", justifyContent: "center", width: "1.25em", flex: "0 0 auto" }}>
        <Icon aria-hidden="true" />
      </span>
      {text}
    </span>
  )
  const operations: { value: Operation; label: ReactNode }[] = [
    { value: "plugin", label: opLabel(FaPuzzlePiece, t("batch.scrapeMetadata")) },
    { value: "clearnew", label: opLabel(FaEraser, t("batch.removeNewFlag")) },
    { value: "addtags", label: opLabel(FaTags, t("batch.addTags")) },
    { value: "tagrules", label: opLabel(FaRuler, t("batch.applyTagRules")) },
    { value: "addcat", label: opLabel(FaFolderPlus, t("batch.addToCategory")) },
    { value: "chains", label: opLabel(FaLink, t("batch.checkVersionChains")) },
    { value: "missing", label: opLabel(FaLayerGroup, t("batch.missingVolumes")) },
    { value: "stats", label: opLabel(FaChartColumn, t("readStats.action")) },
    { value: "compare", label: opLabel(FaTableColumns, t("batch.compare")) },
  ]

  return (
    <div className="batch-ops-panel">
      <Select
        value={operation}
        onValueChange={setOperation}
        items={operations}
        ariaLabel={t("batch.chooseOperation") ?? undefined}
        align="start"
        popupZIndex={Z_OVERLAY_ABOVE_DRAWER}
        style={CONTROL}
        disabled={busy}
      />

      {operation === "plugin" && (
        <div className="batch-ops-grid">
          <span>{t("batch.scrapeModeLabel")}</span>
          <RadioGroup value={scrapeMode} onValueChange={setScrapeMode} className="flex flex-wrap gap-x-4 gap-y-1">
            <RadioItem value="auto">{t("batch.scrapeModeAuto")}</RadioItem>
            <RadioItem value="plugin">{t("batch.scrapeModePlugin")}</RadioItem>
          </RadioGroup>
          {scrapeMode === "auto" ? (
            <p className="batch-ops-hint">{t("batch.scrapeModeAutoHelp")}</p>
          ) : (
            <>
              <span>{t("batch.usePluginLabel")}</span>
              <Select
                value={pluginNamespace}
                onValueChange={setPluginNamespace}
                items={[
                  { value: "", label: "—" },
                  ...(actions.plugins ?? []).map((p) => ({ value: p.namespace, label: p.name })),
                ]}
                align="start"
                popupZIndex={Z_OVERLAY_ABOVE_DRAWER}
                style={CONTROL}
              />
            </>
          )}
          <span>{t("batch.intervalBetween")}</span>
          <span className="inline-flex items-center gap-2">
            <NumberInput
              min={0}
              max={20}
              value={pluginInterval}
              onValueChange={(v) => setPluginInterval(Math.min(20, Math.max(0, v)))}
              style={{ width: 90 }}
              inputStyle={{ height: CONTROL.height, margin: 0 }}
            />
            {t("batch.seconds")}
          </span>
        </div>
      )}
      {operation === "clearnew" && <p className="batch-ops-note">{t("batch.thisRemovesTheNewFlag")}</p>}
      {operation === "chains" && <p className="batch-ops-hint">{t("batch.checkVersionChainsHelp")}</p>}
      {operation === "missing" && (
        <>
          <p className="batch-ops-hint">{t("batch.missingHelp")}</p>
          <Input
            rows={3}
            value={missingHint}
            onValueChange={setMissingHint}
            maxLength={4000}
            placeholder={t("batch.missingHintPlaceholder") ?? undefined}
            className="batch-missing-hint"
          />
          <div className="batch-missing-search">
            <CheckboxField checked={missingSearch} onCheckedChange={setMissingSearch} disabled={busy}>
              {t("batch.missingAllowSearch")}
            </CheckboxField>
            <TrustedSitesHint />
          </div>
          {/* Set up before an analysis as well as after: the sites are offered next to each
              missing volume in the result. */}
          <SearchSitesEditor />
        </>
      )}
      {operation === "addtags" && (
        <>
          <TagInput value={tagToAdd} onChange={setTagToAdd} suggestions={tagSuggestions} timezone={settings.data?.timezone} />
          <p className="batch-ops-hint">{t("batch.addTagsHelp")}</p>
          {actions.tankCount > 0 && (
            <CheckboxField
              checked={addTagsToTankMembers}
              onCheckedChange={setAddTagsToTankMembers}
              disabled={busy}
            >
              {t("batch.addTagsIncludeTankoubonMembers")}
            </CheckboxField>
          )}
        </>
      )}
      {operation === "tagrules" && (
        <>
          <p className="batch-ops-hint">{t("batch.tagRulesHelp")}</p>
          <textarea
            className="stdinput"
            readOnly
            value={settings.data?.tagrules ?? ""}
            style={{ width: "100%", height: 160, boxSizing: "border-box", maxWidth: "none" }}
          />
          <Link to={routes.settings("tags-thumbnails")}>{t("batch.editTagRules")}</Link>
        </>
      )}
      {operation === "addcat" && (
        <Select
          value={categoryTarget}
          onValueChange={setCategoryTarget}
          items={[
            { value: "", label: t("common.NoCategory") },
            ...sortCategories(categories.data ?? []).map((c) => ({ value: c.id, label: c.name })),
          ]}
          align="start"
          popupZIndex={Z_OVERLAY_ABOVE_DRAWER}
          style={CONTROL}
        />
      )}

      {/* Statistics only read, so they show straight away with no task to start. */}
      {operation === "stats" ? (
        <BatchStats ids={actions.ids} />
      ) : operation === "compare" ? (
        <>
          <p className="batch-ops-hint">{compareBlocked ?? t("batch.compareHelp")}</p>
          <button
            type="button"
            className="stdbtn batch-ops-start"
            disabled={compareBlocked !== null}
            onClick={() => setComparing(true)}
          >
            {t("batch.startCompare")}
          </button>
          {comparing && <SelectionCompare ids={actions.ids} onClose={() => setComparing(false)} />}
        </>
      ) : (
        <button type="button" className="stdbtn batch-ops-start" disabled={busy || !ready} onClick={() => void run()}>
          {busy && <i className="fa fa-cog fa-spin" aria-hidden="true" />}
          {t("batch.startTask")}
        </button>
      )}
      {operation === "missing" && busy && (
        <button type="button" className="stdbtn batch-ops-start" onClick={actions.stopMissingVolumes}>
          <i className="fa fa-stop" aria-hidden="true" />
          {t("batch.missingStop")}
        </button>
      )}
      {status && <p className="batch-ops-note">{status}</p>}
      {operation === "missing" && actions.missing && <MissingVolumeResults report={actions.missing} />}
      {operation === "chains" && actions.chains && (
        <VersionChainResults
          summary={actions.chains}
          onChange={(next) => actions.setChains((prev) => (prev ? { ...prev, results: next } : prev))}
        />
      )}
    </div>
  )
}

const AUTO_UPDATE_DEFAULT = { at: "00:00", every_hours: 24 }

/** The chains job's listed archives: a warning for those it could not check, and for each archive
 *  with a chain an automatic-update checkbox (the same setting as the overview's). */
function VersionChainResults({
  summary,
  onChange,
}: {
  summary: VersionChainSummary
  onChange: (results: VersionChainResult[]) => void
}) {
  const { t } = useTranslation()
  const setAuto = useSetAutoUpdate()
  const removeAuto = useDeleteAutoUpdate()
  const [pending, setPending] = useState<string | null>(null)

  async function toggle(row: VersionChainResult, on: boolean) {
    setPending(row.id)
    try {
      if (on) await setAuto.mutateAsync({ id: row.id, ...AUTO_UPDATE_DEFAULT })
      else await removeAuto.mutateAsync(row.id)
      onChange(summary.results.map((r) => (r.id === row.id ? { ...r, auto_update: on } : r)))
    } catch (err) {
      toast({ text: String(err), icon: "error" })
    } finally {
      setPending(null)
    }
  }

  function describe(row: VersionChainResult): string {
    switch (row.status) {
      case "filled":
        return t("batch.chainFilled", { n: row.revisions ?? 0, added: row.added ?? 0 })
      case "present":
        return row.revisions ? t("batch.chainPresent", { n: row.revisions }) : t("batch.chainOnSite")
      case "unsupported":
        return t("batch.chainUnsupported")
      case "missing":
        return t("batch.chainMissing")
      default:
        return t("batch.chainError", { error: row.error ?? "" })
    }
  }

  const unchecked = summary.unsupported + summary.error
  const chained = summary.results.filter((r) => r.status === "filled" || r.status === "present")
  return (
    <div className="batch-chain-results">
      {unchecked > 0 && (
        <p className="batch-ops-note">
          <i className="fa fa-triangle-exclamation" aria-hidden="true" />{" "}
          {t("batch.chainsPartial", { unsupported: summary.unsupported, error: summary.error })}
        </p>
      )}
      {chained.length > 0 && <p className="batch-ops-hint">{t("batch.chainsAutoUpdateHint")}</p>}
      <ul style={{ listStyle: "none", margin: 0, padding: 0 }}>
        {summary.results.map((row) => (
          <li
            key={row.id}
            style={{ display: "flex", flexDirection: "column", gap: 2, padding: "6px 0", textAlign: "left" }}
          >
            <Link to={routes.reader(row.id)} style={{ wordBreak: "break-word" }}>
              {row.title || row.id}
            </Link>
            <span style={{ opacity: 0.75 }}>{describe(row)}</span>
            {(row.status === "filled" || row.status === "present") && (
              <CheckboxField
                checked={row.auto_update}
                disabled={pending === row.id}
                onCheckedChange={(on) => void toggle(row, on)}
              >
                {t("autoUpdate.toggle")}
              </CheckboxField>
            )}
          </li>
        ))}
      </ul>
    </div>
  )
}
