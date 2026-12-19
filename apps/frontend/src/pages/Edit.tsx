import { useMemo, useState } from "react"
import { useTranslation } from "react-i18next"
import { useNavigate, useParams } from "react-router-dom"

import { sendJson } from "@/api/client"
import {
  useArchiveMetadata,
  useDeleteArchive,
  usePlugins,
  useSettings,
  useSetTitleLock,
  useStats,
  useUpdateArchiveMetadata,
} from "@/api/hooks"
import type { ArchiveMetadata } from "@/api/types"
import { Tooltip } from "@/components/common-ui/Display"
import { CheckboxField } from "@/components/common-ui/Form"
import { archiveSuccessor, ArchiveSuccessorPage } from "@/components/Display"
import { TagInput } from "@/components/Form"
import { confirmDialog } from "@/dialog"
import { useDocumentTitle } from "@/hooks/useDocumentTitle"
import { useDraftField } from "@/hooks/useDraftField"
import { routes } from "@/lib/routes"
import { clearAutomaticTags, clearTagsExcept, isProtectedTag, PROTECTED_TAG_NAMESPACES } from "@/lib/tagFormat"
import { EditShortcutsOverlay, useEditShortcuts } from "@/pages/EditShortcuts"
import { findSourcePlugin } from "@/pages/Upload/shared"
import { toast } from "@/toast"

/** A `source:` tag's URL rewritten into the form the plugin owning that site stores. */
async function formatSourceTag(tag: string): Promise<string> {
  if (!tag.startsWith("source:")) return tag
  const result = await sendJson<{ source: string }>("POST", "/plugins/canonicalize-source", {
    url: tag.slice("source:".length),
  })
  return result.source ? `source:${result.source}` : tag
}

export function Edit() {
  const { t } = useTranslation()
  const navigate = useNavigate()
  const { archiveId = "" } = useParams<{ archiveId: string }>()
  const metadata = useArchiveMetadata(archiveId)

  if (metadata.isLoading) {
    return (
      <div className="ido" style={{ textAlign: "center", maxWidth: 800, margin: "10px auto", color: "var(--theme-muted)" }}>
        {t("common.loadingLibrary")}
      </div>
    )
  }

  const successor = archiveSuccessor(metadata.error)
  if (successor) return <ArchiveSuccessorPage successor={successor} to={routes.edit} />

  if (metadata.isError || !metadata.data) {
    return (
      <div className="ido" style={{ textAlign: "center", maxWidth: 800, margin: "10px auto", display: "flex", flexDirection: "column", gap: 12, alignItems: "center" }}>
        <p className="text-red-500">
          {t("common.failedToLoadArchivesError", { error: String(metadata.error) })}
        </p>
        <input
          className="stdbtn"
          type="button"
          value={t("common.returnToLibrary") ?? undefined}
          onClick={() => navigate(routes.library())}
        />
      </div>
    )
  }

  // Keyed by archiveId so switching between archives' edit pages remounts with fresh state.
  return <EditForm key={archiveId} archiveId={archiveId} archive={metadata.data} />
}

function EditForm({ archiveId, archive }: { archiveId: string; archive: ArchiveMetadata }) {
  const { t } = useTranslation()
  const navigate = useNavigate()
  const plugins = usePlugins("metadata")
  const settings = useSettings()
  const stats = useStats(1)
  const updateMetadata = useUpdateArchiveMetadata(archiveId)
  const setTitleLock = useSetTitleLock(archiveId)
  const deleteArchive = useDeleteArchive()

  useDocumentTitle(t("edit.editing1").replace("%1", archive.title))
  const shortcuts = useEditShortcuts(() => void handleSave())
  const [title, setTitle] = useDraftField(archive.title)
  const [titleLocked, setTitleLocked] = useDraftField(archive.title_locked ?? false)
  // The title as last saved, so a save can tell whether the person changed it.
  const [savedTitleOverride, setSavedTitle] = useState<string | null>(null)
  const savedTitle = savedTitleOverride ?? archive.title
  const [summary, setSummary] = useDraftField(archive.summary ?? "")
  const [tags, setTags] = useDraftField(archive.tags)
  // Which tags a person typed (`manual_tags` on the record) — everything else is plugin output, so
  // "overwrite" and "clear" scope themselves to the automatic ones by excluding these. Local state
  // because editing a tag changes its mark; the save sends the resulting set back.
  const [manualTags, setManualTags] = useDraftField(archive.manual_tags ?? "")
  // Both default to on: a scrape and the eraser are what people use to redo plugin metadata, and
  // silently dropping hand-typed tags is the surprise this feature exists to prevent.
  const [overwriteAutoOnly, setOverwriteAutoOnly] = useState(true)
  const [clearAutoOnly, setClearAutoOnly] = useState(true)
  const manualSet = useMemo(() => new Set(splitTagList(manualTags)), [manualTags])
  const [selectedPlugin, setSelectedPlugin] = useState("")
  const [pluginArg, setPluginArg] = useState("")
  const [pluginRunning, setPluginRunning] = useState(false)
  const [manualOpen, setManualOpen] = useState(false)

  const tagSuggestions = (stats.data ?? []).map((s) => (s.namespace ? `${s.namespace}:${s.text}` : s.text))

  /** Saves what the form holds. A title the person changed is locked in the same write, so a later
   *  scrape cannot overwrite it; returns whether the title is locked afterwards. */
  async function saveTyped(withManualTags = true): Promise<boolean> {
    const changed = title !== savedTitle
    await updateMetadata.mutateAsync({
      title,
      summary,
      tags,
      ...(withManualTags && { manual_tags: manualTags }),
      lock_title: "1",
    })
    setSavedTitle(title)
    if (changed && !titleLocked) setTitleLocked(true)
    return titleLocked || changed
  }

  async function handleSave() {
    await saveTyped()
    toast({ heading: t("edit.metadataSaved") ?? undefined, icon: "success" })
  }

  async function handleDelete() {
    if (!(await confirmDialog(t("edit.areYouSureYouWant") ?? "", true))) return
    await deleteArchive.mutateAsync(archiveId)
    navigate("/")
    // Recoverable: the archive is in the recycle bin for the configured window, so offer the undo
    // right here instead of making the user find the bin page.
    toast({
      heading: t("recycleBin.movedToBin"),
      icon: "success",
      countdown: true,
      action: {
        label: t("recycleBin.undo"),
        onClick: () => {
          void (async () => {
            try {
              await sendJson("POST", `/recycle-bin/${encodeURIComponent(archiveId)}/restore`)
              toast({ heading: t("recycleBin.restored"), icon: "success" })
              navigate(`/edit/${archiveId}`)
            } catch {
              toast({ heading: t("recycleBin.restoreFailed"), icon: "error" })
            }
          })()
        },
      },
    })
  }

  /// Every tag typed or pasted here is a person's contribution, so it joins the manual set; the
  /// eraser and the plugin paths are what produce automatic tags. Removal needs no bookkeeping —
  /// the server drops marks whose tag the record no longer carries.
  function changeTags(next: string) {
    const before = splitTagList(tags)
    const added = splitTagList(next).filter((tag) => !before.includes(tag))
    if (added.length > 0) {
      setManualTags((prev) => [...new Set([...splitTagList(prev), ...added])].join(", "))
    }
    setTags(next)
  }

  function clearTags() {
    if (clearAutoOnly) {
      // Only what a plugin added goes; hand-added tags stay exactly as they are, and the
      // scanner's own namespaces stay whether or not the box is ticked (both branches keep them).
      const kept = clearAutomaticTags(tags, manualSet)
      if (kept === tags) return
      const previous = tags
      setTags(kept)
      toast({
        heading: t("edit.autoTagsCleared"),
        icon: "info",
        action: { label: t("recycleBin.undo"), onClick: () => setTags(previous) },
      })
      return
    }
    const kept = clearTagsExcept(tags, PROTECTED_TAG_NAMESPACES)
    if (kept === tags) return
    const previous = tags
    setTags(kept)
    toast({
      heading: t("edit.tagsCleared"),
      icon: "info",
      action: { label: t("recycleBin.undo"), onClick: () => setTags(previous) },
    })
  }

  /** Runs the metadata plugin a `source:` tag belongs to, or else the enabled chain ingest runs. */
  async function autoScrape() {
    const source = findSourcePlugin(plugins.data, tags)
    if (source) {
      await runPlugin(source.plugin.namespace, source.plugin.oneshot_arg ? source.url : "")
      return
    }
    setPluginRunning(true)
    try {
      await saveTyped(false)
      const result = await sendJson<{
        successes: number
        failures: number
        declined: number
        added_tags: number
        title: string
        tags: string
        manual_tags: string
        summary: string
      }>(
        "POST",
        `/plugins/auto?id=${encodeURIComponent(archiveId)}${overwriteAutoOnly ? "&replace_auto=1" : ""}`,
      )
      setTitle(result.title)
      setSavedTitle(result.title)
      setSummary(result.summary)
      setTags(result.tags)
      setManualTags(result.manual_tags)
      if (result.successes === 0 && result.failures === 0 && result.declined === 0) {
        toast({ heading: t("edit.autoScrapeNoPlugin"), icon: "info" })
      } else if (result.successes === 0 && result.failures === 0) {
        toast({ heading: t("edit.autoScrapeAllDeclined"), icon: "info" })
      } else {
        toast({
          heading: t("edit.autoScrapeDone", {
            successes: result.successes,
            failures: result.failures,
            added: result.added_tags,
          }),
          icon: result.failures > 0 ? "warning" : "success",
        })
      }
    } catch (e) {
      toast({ text: String(e), icon: "error" })
    } finally {
      setPluginRunning(false)
    }
  }

  /** Saves current form state first, then fetches+merges plugin tags — not a preview, it
   * unconditionally persists whatever's in the fields right now. */
  async function runPlugin(plugin: string, arg: string) {
    if (!plugin) return
    setPluginRunning(true)
    try {
      const locked = await saveTyped()
      const response = await fetch(
        `/api/plugins/use?plugin=${encodeURIComponent(plugin)}&id=${encodeURIComponent(archiveId)}&arg=${encodeURIComponent(arg)}`,
        { method: "POST" },
      )
      const data = (await response.json()) as {
        success: number
        data?: { tags?: string; title?: string; summary?: string }
        error?: string
      }
      if (data.success && data.data) {
        const result = data.data
        let nextTitle = title
        let nextSummary = summary
        let nextTags = tags
        let nextManual = manualTags
        if (result.title && locked && result.title !== title) {
          toast({ heading: t("edit.titleLockedKept") ?? undefined, icon: "info" })
        } else if (result.title && (settings.data?.replacetitles ?? true)) {
          nextTitle = result.title
          setTitle(nextTitle)
          toast({ heading: t("edit.archiveTitleChangedTo") ?? undefined, text: result.title, icon: "info" })
        }
        if (result.summary) {
          nextSummary = result.summary
          setSummary(nextSummary)
          toast({ heading: t("edit.archiveSummaryUpdated") ?? undefined, icon: "info" })
        }
        if (result.tags) {
          // "Only overwrite the tags the plugins added": start from the hand-typed ones (plus the
          // scanner's own namespaces), so a scrape replaces last run's plugin tags instead of
          // piling on top of them.
          const existing = overwriteAutoOnly
            ? splitTagList(tags).filter((t) => isProtectedTag(t) || manualSet.has(t))
            : splitTagList(tags)
          const actuallyNew: string[] = []
          const merged = [...existing]
          for (const tag of result.tags.split(/,\s?/)) {
            const trimmed = tag.trim()
            if (trimmed && !merged.includes(trimmed)) {
              merged.push(trimmed)
              actuallyNew.push(trimmed)
            }
          }
          nextTags = merged.join(", ")
          setTags(nextTags)
          // A hand-typed tag the plugin's output replaced is no longer in the text; drop its mark
          // so the record cannot carry a mark for a tag it does not have.
          nextManual = splitTagList(manualTags)
            .filter((tag) => splitTagList(nextTags).includes(tag))
            .join(", ")
          if (actuallyNew.length > 0) {
            toast({
              heading: t("edit.addedTheFollowingTags") ?? undefined,
              text: actuallyNew.join(", "),
              icon: "info",
              hideAfter: 7000,
            })
          } else {
            toast({ heading: t("edit.noNewTagsAdded") ?? undefined, icon: "info" })
          }
        } else {
          toast({ heading: t("edit.noNewTagsAdded") ?? undefined, icon: "info" })
        }
        // The plugin's tags arrive unmarked, so the hand-typed set is untouched by a scrape — it
        // only shrinks when one of those tags disappears from the text (see `handleSave`'s own
        // `manual_tags` contract, which clamps server-side too).
        setManualTags(nextManual)
        if (nextTitle !== title || nextSummary !== summary || nextTags !== tags) {
          await updateMetadata.mutateAsync({
            title: nextTitle,
            summary: nextSummary,
            tags: nextTags,
            manual_tags: nextManual,
          })
          setSavedTitle(nextTitle)
        }
      } else {
        toast({ text: data.error ?? t("edit.unknownError") ?? undefined, icon: "error" })
      }
    } finally {
      setPluginRunning(false)
    }
  }

  const selectedPluginData = plugins.data?.find((p) => p.namespace === selectedPlugin)

  return (
    <div className="ido" style={{ textAlign: "center", maxWidth: 800, margin: "10px auto" }}>
      <h2 className="ih" style={{ textAlign: "center" }}>
        {t("edit.editing1").replace("%1", archive.title)}
      </h2>

      <form
        autoComplete="off"
        style={{ width: "98%", maxWidth: 700, margin: "0 auto", fontSize: "10.67px" }}
        onSubmit={(e) => e.preventDefault()}
      >
        <div style={{ display: "flex", flexDirection: "column", gap: 10, textAlign: "left" }}>
          {/* maxWidth: 'none' overrides .stdinput's theme cap of 450px so fields fill the
              grid column on this page's wider card. */}
          <div className="edit-row edit-row-center">
            <span>{t("edit.id")}</span>
            <input readOnly className="stdinput" type="text" style={{ width: "100%", maxWidth: "none" }} maxLength={255} value={archiveId} />
          </div>

          <div className="edit-row edit-row-center">
            <span>{t("edit.title")}</span>
            <div style={{ display: "flex", alignItems: "center", gap: 6, minWidth: 0 }}>
              <input
                id="title"
                className={titleLocked ? "stdinput title-locked" : "stdinput"}
                type="text"
                style={{ width: "100%", maxWidth: "none" }}
                maxLength={255}
                value={title}
                onChange={(e) => setTitle(e.target.value)}
              />
              {/* Locked: plugins and batch scraping leave the title alone; typing here still works. */}
              <button
                type="button"
                className="stdbtn"
                style={{ minWidth: 0, width: "auto", padding: "0 10px", flexShrink: 0 }}
                aria-pressed={titleLocked}
                title={(titleLocked ? t("edit.titleLockedHint") : t("edit.titleUnlockedHint")) ?? undefined}
                disabled={setTitleLock.isPending}
                onClick={async () => {
                  const next = !titleLocked
                  try {
                    await setTitleLock.mutateAsync(next)
                    setTitleLocked(next)
                  } catch (e) {
                    toast({ text: String(e), icon: "error" })
                  }
                }}
              >
                <i className={`fa ${titleLocked ? "fa-lock" : "fa-lock-open"}`} />
              </button>
            </div>
          </div>

          <div className="edit-row">
            <span>{t("edit.summary")}</span>
            <textarea
              id="summary"
              className="stdinput"
              style={{ width: "100%", maxWidth: "none", minHeight: 72, boxSizing: "border-box" }}
              value={summary}
              onChange={(e) => setSummary(e.target.value)}
            />
          </div>

          <div className="edit-row">
            <span>
              {t("common.tags")} <span style={{ fontSize: "8px" }}>{t("edit.separatedByHyphensIE")}</span> :
            </span>
            <div style={{ display: "flex", flexDirection: "column", gap: 6, alignItems: "flex-start" }}>
              <TagInput
                value={tags}
                onChange={changeTags}
                suggestions={tagSuggestions}
                formatTag={formatSourceTag}
                manualTags={manualSet}
                timezone={settings.data?.timezone ?? ""}
              />
              {/* The eraser acts on the box above it, so it sits under that box rather than in the
                  120px label column, where its label had to wrap onto two lines. */}
              <div style={{ display: "flex", gap: 8, alignItems: "center", flexWrap: "wrap" }}>
                <button
                  type="button"
                  className="stdbtn"
                  title={t("edit.clearTagsHint")}
                  aria-label={t("edit.clearTags")}
                  onClick={clearTags}
                  style={{ width: "auto", minWidth: 0, padding: "2px 8px" }}
                >
                  <i className="fas fa-eraser" aria-hidden="true"></i>
                </button>
                <CheckboxField checked={clearAutoOnly} onCheckedChange={setClearAutoOnly}>
                  {t("edit.clearAutoTagsOnly")}
                </CheckboxField>
              </div>
            </div>
          </div>

          <div className="edit-row">
            {/* Giving the label the button's own 25px line box centres the two exactly; a fixed
                padding nudge overshot once the button's height changed (it was 6px off). */}
            <span style={{ lineHeight: "25px" }}>{t("edit.importTagsFromPlugin")}</span>
            <div style={{ display: "flex", flexDirection: "column", gap: 6, alignItems: "stretch", textAlign: "left" }}>
              <div style={{ display: "flex", gap: 6, alignItems: "center", flexWrap: "wrap" }}>
                <input
                  className="stdbtn"
                  type="button"
                  // A flex item shrinks below its own text unless told not to, which squeezed the
                  // button to "自动刮削" wrapped over two lines on a phone.
                  style={{ minWidth: 90, height: 25, boxSizing: "border-box", flexShrink: 0, whiteSpace: "nowrap" }}
                  disabled={pluginRunning}
                  onClick={() => void autoScrape()}
                  value={t("edit.autoScrape")}
                />

                <CheckboxField checked={overwriteAutoOnly} onCheckedChange={setOverwriteAutoOnly}>
                  {t("edit.overwriteAutoTagsOnly")}
                </CheckboxField>

                <Tooltip
                  label={
                    <>
                      <strong>{t("edit.aboutPlugins")}</strong>
                      <br />
                      {t("edit.autoScrapeHelp")}
                    </>
                  }
                >
                  <i className="fas fa-question-circle" style={{ fontSize: 20, cursor: "help" }} aria-hidden="true"></i>
                </Tooltip>

                {/* Picking one plugin by hand stays available for the ones no URL can select —
                    filename parsing, copying another archive's tags. */}
                <button
                  type="button"
                  aria-expanded={manualOpen}
                  onClick={() => setManualOpen((open) => !open)}
                  style={{ background: "none", border: "none", padding: 0, cursor: "pointer", color: "inherit", font: "inherit", textDecoration: "underline" }}
                >
                  <i className={`fas ${manualOpen ? "fa-caret-down" : "fa-caret-right"}`} aria-hidden="true"></i>{" "}
                  {t("edit.choosePluginManually")}
                </button>
              </div>

              {manualOpen && (
                <div style={{ display: "flex", flexDirection: "column", gap: 6 }}>
                  <div style={{ display: "flex", gap: 6, alignItems: "center" }}>
                    <select
                      className="favtag-btn"
                      style={{ height: 25, boxSizing: "border-box" }}
                      value={selectedPlugin}
                      onChange={(e) => setSelectedPlugin(e.target.value)}
                    >
                      <option value="">{t("edit.choosePlugin")}</option>
                      {plugins.data?.map((p) => (
                        <option key={p.namespace} value={p.namespace}>
                          {p.name}
                        </option>
                      ))}
                    </select>

                    <input
                      className="stdbtn"
                      type="button"
                      style={{ minWidth: 90, height: 25, boxSizing: "border-box" }}
                      disabled={!selectedPlugin || pluginRunning}
                      onClick={() => void runPlugin(selectedPlugin, pluginArg)}
                      value={t("edit.go") ?? undefined}
                    />
                  </div>

                  {selectedPluginData?.oneshot_arg && (
                    <div style={{ display: "flex", flexDirection: "column", gap: 4, width: "100%" }}>
                      <span>{selectedPluginData.oneshot_arg} :</span>
                      <input
                        className="stdinput"
                        type="text"
                        style={{ width: "100%", boxSizing: "border-box" }}
                        value={pluginArg}
                        onChange={(e) => setPluginArg(e.target.value)}
                      />
                    </div>
                  )}
                </div>
              )}

              <div style={{ display: "flex", alignItems: "center", gap: 6 }}>
                <i className="fa fa-2x fa-exclamation-circle"></i>
                {t("edit.usingAPluginWillSave")}
              </div>
            </div>
          </div>

          <div style={{ display: "flex", flexWrap: "wrap", justifyContent: "center", gap: 8, marginTop: 10 }}>
            <input
              className="stdbtn"
              type="button"
              value={t("edit.saveMetadata") ?? undefined}
              onClick={() => void handleSave()}
            />
            <input
              className="stdbtn"
              type="button"
              value={t("common.deleteArchive") ?? undefined}
              onClick={() => void handleDelete()}
            />
            <input
              className="stdbtn"
              type="button"
              value={t("edit.readArchive") ?? undefined}
              onClick={() => navigate(routes.reader(archiveId))}
            />
            <input
              className="stdbtn"
              type="button"
              value={t("common.returnToLibrary") ?? undefined}
              onClick={() => navigate(routes.library())}
            />
          </div>
        </div>
      </form>
      {shortcuts.sheetOpen && <EditShortcutsOverlay onClose={shortcuts.closeSheet} />}
    </div>
  )
}

/** The tag strings of a comma-joined list, trimmed, empties dropped. */
function splitTagList(tags: string): string[] {
  return tags
    .split(/,\s?/)
    .map((tag) => tag.trim())
    .filter(Boolean)
}
