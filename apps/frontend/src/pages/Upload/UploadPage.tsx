import { useQueryClient } from "@tanstack/react-query"
import { lazy, Suspense, useEffect, useRef, useState } from "react"
import { useTranslation } from "react-i18next"
import { useBlocker, useNavigate } from "react-router-dom"

import { ApiError, fetchJson } from "@/api/client"
import { useAddToQueue, useCategories, useCreateCategory, useDownloadQueue, usePlugins } from "@/api/hooks"
import type { PluginInfo } from "@/api/types"
import { uploadResumable } from "@/api/uploadSession"
import { Drawer, Tooltip } from "@/components/common-ui/Display"
import { Select } from "@/components/common-ui/Form"
import { STATE_COLOR } from "@/components/Display"
import { reportWarning } from "@/diagnostics/sdk"
import { confirmDialog, newCategoryDialog } from "@/dialog"
import { useDocumentTitle } from "@/hooks/useDocumentTitle"
import { useIsNarrowViewport } from "@/hooks/useIsNarrowViewport"
import { routes } from "@/lib/routes"
import { UPLOAD_ACCEPT } from "@/lib/utils/bookFormats"
import { sortCategories } from "@/lib/utils/sortCategories"
import { FONT_SIZE_XS, useApplyTheme, Z_OVERLAY_ABOVE_DRAWER } from "@/theme"
import { toast } from "@/toast"

import { DownloadQueuePanel } from "./DownloadQueuePanel"
import { type DroppedFiles, isUploadable } from "./dropEntries"
import type { PendingUpload } from "./PendingUploadRow"
import { findMatchingPlugin, findPluginByDomain } from "./shared"
import { SubscriptionStatus } from "./SubscriptionStatus"
import { useFileDrop } from "./useFileDrop"

/** Splits pasted text into one URL per line (comma- or whitespace-separated if it has no newlines)
 * and ends it with a newline, so the next paste starts on its own line. */
function urlLinesForInsert(raw: string): string {
  let insert: string
  if (raw.includes("\n")) {
    insert = raw
  } else {
    const sep = raw.includes(",") ? /,\s*/ : /\s+/
    const lines = raw.trim().split(sep).filter(Boolean)
    insert = lines.length <= 1 ? raw.trim() : lines.join("\n")
  }
  return insert.endsWith("\n\n") ? insert : insert.replace(/\n?$/, "\n")
}

// Loaded only when opened: it carries the QR decoder.
const ImportShareModal = lazy(() =>
  import("@/share/ImportShareModal").then((m) => ({ default: m.ImportShareModal })),
)

/** Both "Add from URL" and manual file upload stage into the same persistent server-side queue
 * (`useDownloadQueue`); `DownloadQueuePanel` renders both kinds from one poll. */
/** Files transferring at once: enough to keep a fast link busy without every chunk of a large
 *  drop competing for it, and for the server's ingest, at the same moment. */
const MAX_PARALLEL_UPLOADS = 3

export function Upload() {
  const { t } = useTranslation()
  const navigate = useNavigate()
  const queryClient = useQueryClient()
  const categories = useCategories()
  const createCategory = useCreateCategory()
  const downloadPlugins = usePlugins("download")
  const metadataPlugins = usePlugins("metadata")
  const downloadQueue = useDownloadQueue()
  const fileInputRef = useRef<HTMLInputElement>(null)
  const [category, setCategory] = useState("")
  const [importOpen, setImportOpen] = useState(false)
  // Narrow viewports put the whole "add archives" column behind a drawer button: it pushed the
  // queue itself below the fold, and the queue is what this page is opened for on a phone.
  const [formOpen, setFormOpen] = useState(false)
  // Matches the stylesheet breakpoint that stacks these two columns (`@media (max-width: 768px)`).
  const narrow = useIsNarrowViewport("(max-width: 768px)")
  const [urls, setUrls] = useState("")
  // Value before an IME composition began; the URL split waits until the composition ends.
  const composingFrom = useRef<string | null>(null)
  // Keyboard clipboard managers (Gboard) commit text through the IME, not a `paste` event, so a
  // multi-character insertion carrying a URL gets the same one-per-line treatment as a paste.
  function commitUrls(ta: HTMLTextAreaElement, before: string) {
    const next = ta.value
    let start = 0
    while (start < before.length && start < next.length && before[start] === next[start]) start++
    let end = 0
    while (end < before.length - start && end < next.length - start && before[before.length - 1 - end] === next[next.length - 1 - end]) end++
    const inserted = next.slice(start, next.length - end)
    if (inserted.length > 1 && !inserted.includes("\n") && /https?:\/\//.test(inserted)) {
      const insert = urlLinesForInsert(inserted)
      setUrls(next.slice(0, start) + insert + next.slice(next.length - end))
      requestAnimationFrame(() => ta.setSelectionRange(start + insert.length, start + insert.length))
      return
    }
    setUrls(next)
  }
  const [unmatchedUrls, setUnmatchedUrls] = useState<string[]>([])
  // The plugin list could not be read, so nothing can be matched yet — not "no plugin matches".
  const [pluginListFailed, setPluginListFailed] = useState(false)
  // Every picked or dropped file until the server has its queue row, shown in the queue's
  // "from your computer" group. A few transfer at once; the rest wait in order.
  const [pendingUploads, setPendingUploads] = useState<PendingUpload[]>([])
  const waitingUploads = useRef<{ file: File; key: string }[]>([])
  const runningUploads = useRef(0)
  // A plain counter for row keys: `crypto.randomUUID` exists only on secure origins, and this page
  // is often opened over plain HTTP on a LAN address.
  const nextUploadKey = useRef(0)

  // Leaving while files are still going up. Within the app the uploads carry on in the background,
  // only out of sight, so the page asks with its own dialog (a bottom sheet on a phone); closing or
  // reloading the tab would cut them off, and there the browser allows only its own prompt.
  const uploading = pendingUploads.length > 0
  const blocker = useBlocker(
    ({ currentLocation, nextLocation }) => uploading && currentLocation.pathname !== nextLocation.pathname,
  )
  useEffect(() => {
    if (blocker.state !== "blocked") return
    void confirmDialog(t("upload.leaveWhileUploading", { count: pendingUploads.length })).then((leave) =>
      leave ? blocker.proceed() : blocker.reset(),
    )
    // Asked once per blocked navigation; the count is read when it happens.
    // eslint-disable-next-line react-hooks/exhaustive-deps
  }, [blocker.state])
  useEffect(() => {
    if (!uploading) return
    const hold = (event: BeforeUnloadEvent) => event.preventDefault()
    window.addEventListener("beforeunload", hold)
    return () => window.removeEventListener("beforeunload", hold)
  }, [uploading])
  const patchUpload = (key: string, patch: Partial<PendingUpload>) =>
    setPendingUploads((list) => list.map((u) => (u.key === key ? { ...u, ...patch } : u)))
  useApplyTheme()
  useDocumentTitle(t("upload.uploadCenter") ?? undefined)

  /** Starts waiting files while fewer than `MAX_PARALLEL_UPLOADS` are transferring. */
  function startWaitingUploads() {
    while (runningUploads.current < MAX_PARALLEL_UPLOADS && waitingUploads.current.length > 0) {
      const next = waitingUploads.current.shift()
      if (!next) break
      runningUploads.current += 1
      void uploadOne(next.file, next.key).finally(() => {
        runningUploads.current -= 1
        startWaitingUploads()
      })
    }
  }

  /** Lists every file at once and uploads them a few at a time: a pick or drop while others run
   *  joins the end of the line. */
  function uploadFiles(files: File[]) {
    if (files.length === 0) return
    // The picker lives in the narrow-screen drawer: once files are chosen the queue is what the
    // user is waiting to see, so the drawer gets out of the way.
    setFormOpen(false)
    const entries = files.map((file) => ({
      file,
      pending: { key: String(nextUploadKey.current++), name: file.name, size: file.size, loaded: null, resumedFrom: null },
    }))
    setPendingUploads((list) => [...list, ...entries.map((e) => e.pending)])
    waitingUploads.current.push(...entries.map(({ file, pending }) => ({ file, key: pending.key })))
    startWaitingUploads()
    if (fileInputRef.current) fileInputRef.current.value = ""
  }

  async function uploadOne(toUpload: File, key: string) {
    patchUpload(key, { loaded: 0 })
    try {
      // Chunked and resumable: a dropped connection costs one chunk, and re-picking the same file
      // continues where the server left off rather than starting over. The ingest that runs at
      // `complete` is the same one the old one-shot multipart call ran, so the queue item, its
      // overwrite/rename prompts, and the activity records are all unchanged.
      await uploadResumable(toUpload, {
        catid: category || undefined,
        onResume: (offset) => patchUpload(key, { resumedFrom: offset > 0 ? offset : null }),
        onProgress: (loaded) => patchUpload(key, { loaded }),
      }).catch((err: unknown) => {
        // The queue item's own outcome is the source of truth when the transfer worked; a failure
        // *before* that (network, expired session, ingest refusal) has no queue row to show, so it
        // is reported here instead of vanishing. The session's staged bytes stay on the server, so
        // picking the same file again resumes it.
        // A 409 at `complete` is the ingest's duplicate refusal: the queue row already says which
        // kind and offers what can be done, so the toast only points there, in the reader's language.
        const duplicate = err instanceof ApiError && err.status === 409
        toast({
          heading: duplicate ? t("upload.duplicateHeading") : t("upload.uploadFailed"),
          text: duplicate
            ? t("upload.duplicateSeeQueue", { name: toUpload.name })
            : `${toUpload.name}: ${err instanceof Error ? err.message : String(err)}`,
          icon: duplicate ? "warning" : "error",
        })
        return null
      })
      await Promise.all([
        downloadQueue.refetch(),
        queryClient.invalidateQueries({ queryKey: ["archives"] }),
        queryClient.invalidateQueries({ queryKey: ["stats"] }),
      ])
    } finally {
      // Its queue row has been fetched by now, so the placeholder hands over without a gap.
      setPendingUploads((list) => list.filter((u) => u.key !== key))
    }
  }

  /** Uploads what can be catalogued and says by name what was left out. */
  function uploadDropped({ files, skipped }: DroppedFiles) {
    uploadFiles(files)
    if (skipped.length > 0) {
      // Named, not only counted: "3 skipped" leaves one guessing which.
      const shown = skipped.slice(0, 5).join("\n")
      toast({
        heading: t("upload.skippedUnsupported", { count: skipped.length }),
        text: skipped.length > 5 ? `${shown}\n…` : shown,
        icon: "info",
      })
    }
  }
  const dragging = useFileDrop(uploadDropped)

  const addToQueue = useAddToQueue()

  function hostnameOfUrl(url: string): string {
    try {
      return new URL(url).hostname
    } catch {
      return "(unparseable)"
    }
  }

  async function handleAddToQueue() {
    const list = Array.from(new Set(urls.split("\n").map((u) => u.trim()).filter(Boolean)))
    if (list.length === 0) return
    // Matching happens here against the plugin list, so a click before it has loaded (the server
    // reads every plugin's declaration on a cold cache) waits for it instead of matching nothing.
    const plugins = downloadPlugins.data ?? (await downloadPlugins.refetch()).data
    setPluginListFailed(!plugins)
    if (!plugins) {
      setUnmatchedUrls([])
      return
    }
    // Same reasoning as the file picker: reveal the queue as soon as the URLs are being added.
    setFormOpen(false)

    const matched: { url: string; plugin: PluginInfo }[] = []
    const unmatched: string[] = []
    for (const url of list) {
      const plugin = findMatchingPlugin(plugins, url)
      if (plugin) matched.push({ url, plugin })
      else unmatched.push(url)
    }
    setUnmatchedUrls(unmatched)
    if (unmatched.length > 0) {
      // The UI already tells the user; this makes the same fact visible in the report window, where
      // "every URL says no plugin matched" plus the installed namespaces answers *why* in one look.
      // Hosts only, never the paths: an unmatched URL is exactly the kind of thing whose path can
      // be a private gallery link.
      reportWarning("upload: no installed download plugin matched the URL", {
        unmatched: unmatched.length,
        hosts: [...new Set(unmatched.map((u) => hostnameOfUrl(u)))],
        installed: plugins.map((p) => p.namespace),
      })
    }
    if (matched.length === 0) return

    const items = matched.map(({ url, plugin }) => ({
      url,
      plugin_namespace: plugin.namespace,
      category: category || undefined,
      metadataNamespace: findPluginByDomain(metadataPlugins.data, url)?.namespace,
    }))
    await resolveDefaultsAndAdd(items)
    setUrls("")
  }

  // Hooks can't be called conditionally/in a loop, so the per-plugin defaults are fetched here —
  // but once per *namespace*, not once per URL: a 310-URL paste used to issue ~3 requests per line
  // before the single queue POST, which is why a ten-line paste took seconds to render.
  async function resolveDefaultsAndAdd(
    items: Array<{
      url: string
      plugin_namespace: string
      category?: string
      metadataNamespace?: string
    }>,
  ) {
    const metadataNamespaces = [
      ...new Set(items.map((item) => item.metadataNamespace).filter((ns): ns is string => !!ns)),
    ]

    // `overwrite_on_duplicate` is deliberately absent: since 020 an archive is addressed by its
    // content, so a download never collides with an existing name — the flag (and its global
    // `replacedupe` default) could not change any outcome.
    const metadataSettings = await Promise.all(
      metadataNamespaces.map((ns) =>
        fetchJson<{ enabled: boolean }>(
          `/plugins/settings?namespace=${encodeURIComponent(ns)}`,
        ).catch(() => null),
      ),
    )
    const metadataEnabled = new Map(metadataNamespaces.map((ns, i) => [ns, metadataSettings[i]?.enabled ?? false]))

    const resolved = items.map((item) => ({
      url: item.url,
      plugin_namespace: item.plugin_namespace,
      category: item.category,
      auto_fetch_metadata: item.metadataNamespace
        ? (metadataEnabled.get(item.metadataNamespace) ?? false)
        : false,
    }))
    await addToQueue.mutateAsync(resolved)
  }

  async function handleNewCategory() {
    const result = await newCategoryDialog()
    if (result === null) return
    try {
      const data = await createCategory.mutateAsync(result)
      setCategory(data.category_id)
    } catch {
      toast({ heading: t("common.errorModifyingCategory") ?? undefined, icon: "error" })
    }
  }

  const leftColumn = (
    <div className="left-column">
      <div className="upload-category-row">
        <span>{t("upload.addUploadedFilesToCategory")}</span>
        <Select
          value={category}
          onValueChange={setCategory}
          items={[
            { value: "", label: t("common.NoCategory") },
            ...sortCategories(categories.data ?? []).map((c) => ({ value: c.id, label: c.name })),
          ]}
          ariaLabel={t("upload.addUploadedFilesToCategory")}
          align="start"
        />
        <Tooltip
          label={t("common.newCategory") ?? undefined}
          zIndex={narrow ? Z_OVERLAY_ABOVE_DRAWER : undefined}
        >
          <a
            href="#"
            onClick={(e) => {
              e.preventDefault()
              void handleNewCategory()
            }}
          >
            <i className="fas fa-plus" />
          </a>
        </Tooltip>
      </div>
      <br />
      <br />

      <h1 className="ih">{t("upload.fromYourComputer")}</h1>

      {t("upload.youCanDragAndDrop")}
      <br />
      <br />

      <span className="stdbtn fileinput-button" style={{ minHeight: 50, padding: "8px 12px" }}>
        <i className="fas fa-download fa-2x" style={{ paddingTop: 6, paddingBottom: 5 }}></i>
        <br />
        <span>{t("upload.addFromYourComputer")}</span>
        <input
          ref={fileInputRef}
          type="file"
          name="file"
          accept={UPLOAD_ACCEPT}
          multiple
          // Picks made while others upload join the line; nothing needs to wait for the button.
          onChange={(e) => {
            // The picker's own filter can be switched to "all files", so the same check applies.
            const picked = Array.from(e.target.files ?? [])
            uploadDropped({
              files: picked.filter((file) => isUploadable(file.name, false)),
              skipped: picked.filter((file) => !isUploadable(file.name, false)).map((file) => file.name),
            })
          }}
        />
      </span>

      <br />
      <br />
      <h1 className="ih">{t("upload.fromTheInternet")}</h1>

      {t("upload.youCanDownloadFilesFrom")}
      <br />
      {t("upload.downloadJobsWillKeepGoing")}
      <br />
      <br />

      {t("upload.typeInYourUrlsSeparated")}
      <br />
      {t("upload.ifADownloaderPluginIs")}
      <br />
      <br />

      <label htmlFor="urlForm">{t("upload.urlSToDownload")}</label>
      <br />
      <textarea
        id="urlForm"
        // The theme's own input look; unstyled it stayed the browser's white box on the dark themes.
        className="stdinput"
        value={urls}
        onChange={(e) => {
          if (composingFrom.current !== null) setUrls(e.target.value)
          else commitUrls(e.target, urls)
        }}
        onCompositionStart={() => {
          composingFrom.current = urls
        }}
        onCompositionEnd={(e) => {
          const before = composingFrom.current ?? urls
          composingFrom.current = null
          commitUrls(e.currentTarget, before)
        }}
        onPaste={(e) => {
          const raw = e.clipboardData.getData("text")
          if (!raw.trim()) return
          const insert = urlLinesForInsert(raw)
          e.preventDefault()
          const ta = e.target as HTMLTextAreaElement
          setUrls(urls.slice(0, ta.selectionStart) + insert + urls.slice(ta.selectionEnd))
        }}
        style={{ width: 400, maxWidth: "100%", height: 100, whiteSpace: "pre" }}
      />
      <div style={{ fontSize: FONT_SIZE_XS, opacity: 0.5, textAlign: "left" }}>
        {t("upload.validUrlLinesCount", { count: urls.split("\n").map((u) => u.trim()).filter(Boolean).length })}
      </div>
      <br />

      <span
        id="add-to-queue"
        className="stdbtn fileinput-button"
        style={{ minHeight: 50, padding: "8px 12px" }}
        onClick={() => !addToQueue.isPending && urls.trim() && void handleAddToQueue()}
      >
        <i className="fas fa-list fa-2x" style={{ paddingTop: 6, paddingBottom: 5 }}></i>
        <br />
        <span>{t("upload.addToQueue")}</span>
      </span>

      {pluginListFailed && (
        <div style={{ marginTop: 12, textAlign: "left", color: STATE_COLOR.failed }}>
          <i className="fa fa-exclamation-circle"></i> {t("upload.pluginListUnavailable")}
        </div>
      )}
      {unmatchedUrls.length > 0 && (
        <div style={{ marginTop: 12, textAlign: "left", color: STATE_COLOR.failed }}>
          <i className="fa fa-exclamation-circle"></i>{" "}
          {t("upload.noInstalledDownloadPluginRecognizes", { n: unmatchedUrls.length })}
          <ul style={{ margin: "4px 0 0", paddingLeft: 20 }}>
            {unmatchedUrls.map((u) => (
              <li key={u} style={{ wordBreak: "break-all" }}>
                {u}
              </li>
            ))}
          </ul>
        </div>
      )}
    </div>
  )

  return (
    <div className="ido" style={{ textAlign: "center", fontSize: FONT_SIZE_XS }}>
      {/* Purely an indicator: `pointer-events: none` keeps the overlay from swallowing the drop it
          is announcing, which window's own `drop` handler then reads. */}
      {dragging && (
        <div className="drop-overlay" aria-hidden="true">
          <div className="drop-overlay-box">
            <i className="fas fa-file-arrow-up" aria-hidden="true" />
            <div>{t("upload.dropFilesHere")}</div>
            <div className="drop-overlay-hint">{t("upload.dropFilesHereHint")}</div>
          </div>
        </div>
      )}
      <h1 className="ih" style={{ textAlign: "center" }}>
        {t("upload.addingArchivesToTheLibrary")}
      </h1>

      {t("upload.addFilesToYourLanrurugi")}
      <br />
      <button type="button" className="stdbtn" style={{ margin: "8px 0" }} onClick={() => setImportOpen(true)}>
        <i className="fa fa-share-nodes" aria-hidden="true"></i> {t("share.import.button")}
      </button>
      {importOpen && (
        <Suspense fallback={null}>
          <ImportShareModal onClose={() => setImportOpen(false)} />
        </Suspense>
      )}
      <br />

      <div style={{ marginLeft: "auto", marginRight: "auto" }}>
        {narrow ? (
          <Drawer
            open={formOpen}
            onClose={() => setFormOpen(false)}
            title={t("upload.addingArchivesToTheLibrary") ?? undefined}
          >
            {/* `Drawer` lays its body out left-aligned (Tailwind `text-left`); this column is the
                page's centred form, so restore the centring it has when rendered inline. */}
            <div style={{ textAlign: "center" }}>{leftColumn}</div>
          </Drawer>
        ) : (
          leftColumn
        )}

        <div
          className="right-column"
          style={{ paddingLeft: narrow ? 0 : 24, boxSizing: "border-box" }}
        >
          <SubscriptionStatus
            leading={
              narrow ? (
                // Same round icon pill as the subscription buttons beside it: on a phone the add
                // form lives in a drawer, and this is the control that opens it.
                <button
                  type="button"
                  className="stdbtn pill-btn modal-close-btn"
                  style={{ height: 26 }}
                  onClick={() => setFormOpen(true)}
                >
                  <i className="fa fa-plus" aria-hidden="true"></i>
                  <span>{t("upload.add")}</span>
                </button>
              ) : undefined
            }
          />
          <DownloadQueuePanel
            downloadPlugins={downloadPlugins.data}
            metadataPlugins={metadataPlugins.data}
            pendingUploads={pendingUploads}
          />
        </div>
      </div>

      <br />
      <br />
      <input type="button" id="return" className="stdbtn" value={t("common.returnToLibrary") ?? undefined} onClick={() => navigate(routes.library())} />
    </div>
  )
}
