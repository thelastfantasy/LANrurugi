import {
  Fragment,
  type ReactNode,
  useCallback,
  useEffect,
  useLayoutEffect,
  useMemo,
  useRef,
  useState,
} from "react"
import { useTranslation } from "react-i18next"
import { FaCircleExclamation, FaDownload, FaRss } from "react-icons/fa6"
import { useLocation, useNavigationType, useSearchParams } from "react-router-dom"

import { fetchJson, sendJson } from "@/api/client"
import {
  useClearCompletedQueue,
  useDeleteSelectedQueue,
  useDownloadQueue,
  useJobs,
  useSettings,
  useStartSelectedQueue,
} from "@/api/hooks"
import type { ArchiveMetadata, DownloadQueueItem, JobRecord, PluginInfo } from "@/api/types"
import { MenuItem, MenuSeparator, MenuSubmenu, Tooltip } from "@/components/common-ui/Display"
import { SplitButton } from "@/components/common-ui/Form"
import { Tabs } from "@/components/common-ui/Tabs"
import { CollapsibleSection } from "@/components/Display"
import { useIsNarrowViewport } from "@/hooks"
import { midnightDaysAgo } from "@/lib/timeRange"
import { FONT_SIZE_XS } from "@/theme"
import { useUploads } from "@/upload/uploadManager"
import { useUploadFolders } from "@/upload/useUploadFolders"

import { FolderUploadRow } from "./FolderUploadRow"
import { type PendingUpload, PendingUploadRow } from "./PendingUploadRow"
import { QueueItemRow } from "./QueueItemRow"
import { completedBefore, groupPickSets, QUEUE_ERROR_CATEGORY_LABEL } from "./queuePickSets"
import { isMovable } from "./queueRowActions"
import {
  migrateQueueViewState,
  queueViewKeyFor,
  type QueueViewState,
  readQueueViewState,
  writeQueueGroupOpen,
  writeQueuePageScroll,
  writeQueueScrollPosition,
  writeShareImportExpanded,
} from "./queueViewState"
import { SelectionModal } from "./SelectionModal/SelectionModal"
import { useSelectionDialog } from "./SelectionModal/selectionStore"
import { shareImportExpandedByDefault,ShareImportRow } from "./ShareImportRow"

/** 017: every share import is one row under its own group. */
const SHARE_IMPORT_NAMESPACE = "share_import"
import {
  findPluginByDomain,
  LOCAL_UPLOAD_NAMESPACE,
  needsDecision,
  partitionByOrigin,
  TOOLBAR_BUTTON_STYLE,
} from "./shared"

/** The "clear completed" menu: clear rows completed before today's midnight minus N days. */
const CLEAR_BEFORE_DAYS = [0, 7, 30] as const

/** Which half of a group's list a tab shows. */
export type QueueTab = "manual" | "subscription"

/** The tab a URL asks one group to show.
 *
 *  Read from the address rather than `localStorage`: the reader's back button (a swipe on a phone)
 *  returns to the URL the row was opened from, so the tab the user left is still there — and that
 *  survives a refresh or a shared link without leaving a storage key behind. An untouched group
 *  contributes nothing, so the page's own default never turns into a query parameter. */
export function tabByGroupFromUrl(params: URLSearchParams): Record<string, QueueTab> {
  const group = params.get("queue_group")
  const tab = params.get("queue_tab")
  return group && (tab === "manual" || tab === "subscription") ? { [group]: tab } : {}
}

/** One queue group's capped scroll area. Its scroll position is saved per browser history entry
 * (via React Router's location key) and restored only when that entry is reached with POP
 * (browser back/forward), so opening the page again from a link starts at the top. */
function QueueGroupScroll({
  namespace,
  storageKey,
  restore,
  children,
}: {
  namespace: string
  storageKey: string
  restore: boolean
  children: ReactNode
}) {
  const ref = useRef<HTMLDivElement>(null)
  useLayoutEffect(() => {
    const element = ref.current
    if (!element) return
    if (!restore) return
    const saved = readQueueViewState(storageKey).scroll[namespace]
    if (saved === undefined || saved <= 0) return
    // Share-import details and images can still be arriving when this mounts; wait for the list
    // to grow tall enough that the saved offset is reachable (give up after a few seconds).
    const started = performance.now()
    let frame = 0
    let done = false
    const tick = () => {
      if (done) return
      const max = element.scrollHeight - element.clientHeight
      if (max >= saved || performance.now() - started > 3000) {
        element.scrollTop = Math.min(saved, Math.max(0, max))
        done = true
        return
      }
      frame = requestAnimationFrame(tick)
    }
    frame = requestAnimationFrame(tick)
    return () => {
      done = true
      cancelAnimationFrame(frame)
    }
  }, [namespace, storageKey, restore])
  return (
    <div
      ref={ref}
      className="queue-items-scroll"
      style={{ maxHeight: "min(1000px, 70vh)", overflowY: "auto" }}
      onScroll={(event) =>
        writeQueueScrollPosition(storageKey, namespace, event.currentTarget.scrollTop)
      }
    >
      {children}
    </div>
  )
}

/** Right-column panel: the persistent queue, grouped by `plugin_namespace`, with bulk
 * Select All / Invert Selection / Start / Clear Completed / Delete actions. */
export function DownloadQueuePanel({
  downloadPlugins,
  metadataPlugins,
}: {
  downloadPlugins: PluginInfo[] | undefined
  metadataPlugins: PluginInfo[] | undefined
}) {
  const { t } = useTranslation()
  const location = useLocation()
  const navigationType = useNavigationType()
  const queueViewKey = queueViewKeyFor(location.key)
  // A reload is a POP too, but the user asked for restoration only on browser back/forward.
  const isReload =
    navigationType === "POP" &&
    typeof performance !== "undefined" &&
    performance.getEntriesByType?.("navigation")[0]?.entryType === "navigation" &&
    (performance.getEntriesByType("navigation")[0] as PerformanceNavigationTiming).type === "reload"
  const restoreOnMount = navigationType === "POP" && !isReload
  const [savedAtMount] = useState<QueueViewState | null>(() =>
    restoreOnMount ? readQueueViewState(queueViewKey) : null,
  )
  const [openGroups, setOpenGroups] = useState<Record<string, boolean>>(
    () => savedAtMount?.openGroups ?? {},
  )
  const [shareExpanded, setShareExpanded] = useState<Record<string, boolean>>(
    () => savedAtMount?.shareExpanded ?? {},
  )
  const previousKeyRef = useRef(location.key)
  // A URL-only update (`replace`, e.g. switching a group tab) mints a new location key without
  // remounting this panel. Carry the saved view state to that key so a later back button still
  // finds it.
  useLayoutEffect(() => {
    const previousLocationKey = previousKeyRef.current
    if (previousLocationKey === location.key) return
    previousKeyRef.current = location.key
    migrateQueueViewState(queueViewKeyFor(previousLocationKey), queueViewKey)
  }, [location.key, queueViewKey])
  const setGroupOpen = useCallback(
    (namespace: string, open: boolean) => {
      setOpenGroups((prev) => ({ ...prev, [namespace]: open }))
      writeQueueGroupOpen(queueViewKey, namespace, open)
    },
    [queueViewKey],
  )
  const setShareRowExpanded = useCallback(
    (itemId: string, expanded: boolean) => {
      setShareExpanded((prev) => ({ ...prev, [itemId]: expanded }))
      writeShareImportExpanded(queueViewKey, itemId, expanded)
    },
    [queueViewKey],
  )
  // Window scroll for this page: save while scrolling, restore after back/forward once the
  // (asynchronously rendered) page is tall enough to accept the saved offset.
  useEffect(() => {
    let restoreFrame = 0
    let restoring = false
    let stopped = false
    const onScroll = () => {
      if (!restoring) writeQueuePageScroll(queueViewKey, window.scrollY)
    }
    const attach = () => window.addEventListener("scroll", onScroll, { passive: true })
    const finishRestore = () => {
      restoring = false
      attach()
      writeQueuePageScroll(queueViewKey, window.scrollY)
    }
    if (restoreOnMount) {
      const target = savedAtMount?.pageScroll ?? 0
      if (target > 0) {
        restoring = true
        const started = performance.now()
        const tick = () => {
          if (stopped) return
          const max = document.documentElement.scrollHeight - window.innerHeight
          if (max >= target || performance.now() - started > 3000) {
            window.scrollTo(0, Math.min(target, Math.max(0, max)))
            finishRestore()
            return
          }
          restoreFrame = requestAnimationFrame(tick)
        }
        restoreFrame = requestAnimationFrame(tick)
      } else {
        attach()
      }
    } else {
      attach()
    }
    return () => {
      stopped = true
      cancelAnimationFrame(restoreFrame)
      window.removeEventListener("scroll", onScroll)
    }
  }, [queueViewKey, restoreOnMount, savedAtMount])
  // Subscribed here (not in UploadPage) so upload-byte flushes re-render only the queue, never
  // the whole upload form around it.
  const pendingUploads = useUploads((s) => s.pending)
  const folderUploads = useUploads((s) => s.folders)
  const queue = useDownloadQueue()
  const jobs = useJobs()
  const settings = useSettings()
  const startSelected = useStartSelectedQueue()
  const deleteSelected = useDeleteSelectedQueue()
  const clearCompleted = useClearCompletedQueue()
  const [selected, setSelected] = useState<Set<string>>(new Set())
  const items = useMemo(() => queue.data ?? [], [queue.data])
  // Auto-select freshly-added queue items. seenRef starts null: the first non-empty snapshot is
  // the pre-existing queue and must NOT be selected, or the whole queue gets auto-checked once.
  const seenRef = useRef<Set<string> | null>(null)
  useEffect(() => {
    let seen = seenRef.current
    if (seen === null) {
      if (items.length === 0) return
      seen = new Set(items.map((i) => i.id))
      seenRef.current = seen
      return
    }
    const fresh = items.filter((i) => !seen.has(i.id))
    if (fresh.length === 0) return
    for (const i of fresh) seen.add(i.id)
    setSelected((prev) => {
      const next = new Set(prev)
      for (const i of fresh) next.add(i.id)
      return next
    })
  }, [items])
  // 039: a row the user added that comes back with choices opens its selection dialog. Only on the
  // change seen here — not for rows already waiting when the page loads, nor a subscription's.
  const openSelection = useSelectionDialog((s) => s.open)
  const expected = useSelectionDialog((s) => s.expected)
  const previousStates = useRef<Map<string, DownloadQueueItem["state"]> | null>(null)
  useEffect(() => {
    const previous = previousStates.current
    previousStates.current = new Map(items.map((item) => [item.id, item.state]))
    const { itemId } = useSelectionDialog.getState()
    if (!previous || itemId) return
    const arrived = items.find(
      (item) =>
        item.state === "awaiting_selection" &&
        (item.id === expected ||
          (!item.subscription_id && previous.has(item.id) && previous.get(item.id) !== "awaiting_selection")),
    )
    if (arrived) openSelection(arrived.id)
  }, [items, expected, openSelection])

  const jobById = useMemo(() => {
    const map = new Map<string, JobRecord>()
    for (const j of jobs.data ?? []) map.set(j.id, j)
    return map
  }, [jobs.data])

  // Every dropped folder the local-upload rows (or this tab's own uploads) belong to, as the server
  // keeps it — so the grouping and each folder's tankoubon outcome survive a reload.
  const folderIds = useMemo(
    () => [
      ...new Set([
        ...items.map((item) => item.upload_folder?.id).filter((id): id is string => !!id),
        ...folderUploads.map((f) => f.id).filter((id): id is string => id !== null),
      ]),
    ],
    [items, folderUploads],
  )
  const uploadFolders = useUploadFolders(folderIds)
  const folderById = useMemo(
    () => new Map((uploadFolders.data ?? []).map((f) => [f.id, f])),
    [uploadFolders.data],
  )
  const pendingByFolder = useMemo(() => {
    const map = new Map<string, PendingUpload[]>()
    for (const upload of pendingUploads) {
      if (upload.folder === null || !folderById.has(upload.folder)) continue
      const list = map.get(upload.folder) ?? []
      list.push(upload)
      map.set(upload.folder, list)
    }
    return map
  }, [pendingUploads, folderById])
  const pendingLoose = useMemo(
    () => pendingUploads.filter((u) => u.folder === null || !folderById.has(u.folder)),
    [pendingUploads, folderById],
  )

  const grouped = useMemo(() => {
    const map = new Map<string, DownloadQueueItem[]>()
    // 039: a handed-off row sits in its group head's plugin group, under the head.
    const byId = new Map(items.map((item) => [item.id, item]))
    for (const item of items) {
      const key = (item.handoff && byId.get(item.handoff.parent_id)?.plugin_namespace) || item.plugin_namespace
      const list = map.get(key) ?? []
      list.push(item)
      map.set(key, list)
    }
    // The group exists while files upload even before the first of them has a queue row.
    if ((pendingUploads.length > 0 || folderUploads.length > 0) && !map.has(LOCAL_UPLOAD_NAMESPACE)) {
      map.set(LOCAL_UPLOAD_NAMESPACE, [])
    }
    return map
  }, [items, pendingUploads.length, folderUploads.length])

  /** Which tab each group is showing. Absent = the default, `manual` — a person's own paste is what
   * they came to this page to watch, and a subscription's bulk arriving must not switch the view
   * under them. Kept per group so a choice made for one plugin doesn't follow them to another. */
  const [searchParams, setSearchParams] = useSearchParams()
  const [tabByGroup, setTabByGroup] = useState<Record<string, QueueTab>>(() =>
    tabByGroupFromUrl(searchParams),
  )
  /** On a phone the two tab labels ("Manual" / "From subscriptions") eat the heading's whole width,
   *  squeezing the group name and the counts. The icon carries the same distinction there, with the
   *  count kept beside it and the label moved to a tooltip / `aria-label`. */
  const narrow = useIsNarrowViewport()

  /** The tabs a group shows, the items behind each, and the tab in effect. Any subscription items
   * keep the tabs up — once the manual rows were cleared, the remaining subscription rows otherwise
   * looked like manual ones, the per-row badge being too small to notice. A group of manual rows
   * only has nothing to tell apart and gets no tabs. The tab in effect is the chosen one unless that
   * side is empty, so clearing a side never leaves the group showing nothing. */
  const tabsFor = useCallback(
    (groupItems: DownloadQueueItem[], chosen: QueueTab | undefined) => {
      const { manual, fromSubscriptions } = partitionByOrigin(groupItems)
      const tabs = fromSubscriptions.length > 0
      const preferred = chosen ?? "manual"
      const tab: QueueTab = preferred === "manual" && manual.length === 0 ? "subscription" : preferred
      return { manual, fromSubscriptions, tabs, tab }
    },
    [],
  )

  /** One group's heading — the same string the split-button menu lists it under. */
  const groupTitleFor = useCallback(
    (namespace: string) => {
      if (namespace === LOCAL_UPLOAD_NAMESPACE) return t("upload.fromYourComputer")
      if (namespace === SHARE_IMPORT_NAMESPACE) return t("share.importRow.group")
      return downloadPlugins?.find((p) => p.namespace === namespace)?.name ?? namespace
    },
    [downloadPlugins, t],
  )

  const visibleItems = useMemo(() => {
    const out: DownloadQueueItem[] = []
    for (const [namespace, groupItems] of grouped) {
      const { manual, fromSubscriptions, tabs, tab } = tabsFor(groupItems, tabByGroup[namespace])
      if (!tabs) out.push(...groupItems)
      else out.push(...(tab === "manual" ? manual : fromSubscriptions))
    }
    return out
  }, [grouped, tabByGroup, tabsFor])

  // When the chosen side empties (e.g. the manual rows were cleared) the group falls back to the
  // other tab; the address follows, so a refresh or the reader's back button lands on what was shown.
  const urlGroup = searchParams.get("queue_group")
  const urlTab = searchParams.get("queue_tab")
  useEffect(() => {
    const groupItems = urlGroup ? grouped.get(urlGroup) : undefined
    if (!urlGroup || !urlTab || !groupItems) return
    const { tabs, tab } = tabsFor(groupItems, tabByGroup[urlGroup])
    if (!tabs || tab === urlTab) return
    setSearchParams(
      (prev) => {
        const next = new URLSearchParams(prev)
        next.set("queue_tab", tab)
        return next
      },
      { replace: true },
    )
  }, [grouped, setSearchParams, tabByGroup, tabsFor, urlGroup, urlTab])

  const itemIds = useMemo(() => new Set(items.map((i) => i.id)), [items])
  // Excludes ids whose item has since moved out of a selectable state (e.g. an auto-selected
  // fresh upload that finished before the user unchecked it) — selection must track live state,
  // not just queue membership, or a "done" item can stay selected with no way to uncheck it since
  // its checkbox is disabled.
  const selectableItemIds = useMemo(
    () =>
      new Set(
        items
          .filter(
            (i) =>
              i.state === "queued" ||
              i.state === "error" ||
              i.state === "cancelled" ||
              i.state === "paused",
          )
          .map((i) => i.id),
      ),
    [items],
  )
  /** Ids the active tabs are showing — what every bulk button below is allowed to touch. */
  const visibleIds = useMemo(() => new Set(visibleItems.map((i) => i.id)), [visibleItems])

  /** What the Select All caret's submenus offer: per group, its not-started rows and one entry per
   * error bucket it actually has. Same scope as the button's own left half. */
  const pickGroups = useMemo(() => {
    const scoped = new Set([...selectableItemIds].filter((id) => visibleIds.has(id)))
    return groupPickSets(visibleItems, scoped)
  }, [selectableItemIds, visibleIds, visibleItems])

  // Scoped to the visible tab: with a group split, the items behind the other tab are still in
  // `selected` (switching back finds them as they were) but they are not part of what Start/Delete
  // act on, and they do not count towards the buttons' own numbers.
  const effectiveSelected = useMemo(
    () =>
      new Set(
        [...selected].filter(
          (id) => itemIds.has(id) && selectableItemIds.has(id) && visibleIds.has(id),
        ),
      ),
    [selected, itemIds, selectableItemIds, visibleIds],
  )

  /** Per group, the selected ids the split button's menu offers. Both halves of the split button
   * act on the checkbox selection — the caret only chooses *which* of the selected groups to
   * start, never starts rows the user has not selected. */
  const startableByGroup = useMemo(() => {
    const byGroup = new Map<string, string[]>()
    for (const item of visibleItems) {
      if (!effectiveSelected.has(item.id)) continue
      const list = byGroup.get(item.plugin_namespace) ?? []
      list.push(item.id)
      byGroup.set(item.plugin_namespace, list)
    }
    return [...byGroup.entries()].map(([namespace, ids]) => ({
      namespace,
      title: groupTitleFor(namespace),
      ids,
    }))
  }, [visibleItems, effectiveSelected, groupTitleFor])

  const triggeredRef = useRef<Set<string>>(new Set())
  useEffect(() => {
    for (const item of items) {
      if (!item.auto_fetch_metadata || !item.job_id) continue
      if (triggeredRef.current.has(item.job_id)) continue
      const job = jobById.get(item.job_id)
      if (!job || job.state !== "finished") continue
      const archiveIds = (job.result as { archive_ids?: string[] } | null)?.archive_ids
      const archiveId = archiveIds?.[0]
      if (!archiveId) continue
      const metadataPlugin = findPluginByDomain(metadataPlugins, item.url)
      if (!metadataPlugin) continue
      triggeredRef.current.add(item.job_id)
      void (async () => {
        const result = await sendJson<{
          success: number
          data?: { tags?: string; title?: string; summary?: string }
        }>(
          "POST",
          `/plugins/use?plugin=${encodeURIComponent(metadataPlugin.namespace)}&id=${encodeURIComponent(archiveId)}`,
        ).catch(() => null)
        if (!result?.success || !result.data) return
        const { tags: newTags, title, summary } = result.data
        if (!newTags && !(title && (settings.data?.replacetitles ?? true)) && !summary) return
        const archive = await fetchJson<ArchiveMetadata>(`/archives/${archiveId}/metadata`).catch(() => null)
        const mergedTags = newTags
          ? Array.from(
              new Set(
                [...(archive?.tags.split(",") ?? []), ...newTags.split(",")].map((tg) => tg.trim()).filter(Boolean),
              ),
            ).join(", ")
          : undefined
        await sendJson(
          "PUT",
          `/archives/${archiveId}/metadata?${new URLSearchParams({
            ...(mergedTags !== undefined && { tags: mergedTags }),
            ...(title && (settings.data?.replacetitles ?? true) && { title }),
            ...(summary && { summary }),
          })}`,
        )
      })()
    }
  }, [items, jobById, metadataPlugins, settings.data?.replacetitles])

  if (items.length === 0) return null

  // The bulk buttons act on what is on screen: with a group split into tabs, "select all" meaning
  // "every item in the queue including the ones you cannot see" would be a trap.
  const selectableIds = [...selectableItemIds].filter((id) => visibleIds.has(id))
  // "Completed" means the visible tab's completed items: the queue-wide endpoint would clear ones
  // sitting behind the other tab, which the user cannot see and did not ask to lose.
  const visibleDone = visibleItems.filter((i) => i.state === "done")
  const visibleDoneIds = visibleDone.map((i) => i.id)
  const doneEverywhere = items.filter((i) => i.state === "done").length
  // "Before today" is before midnight in the settings' timezone; "N days before" moves that
  // midnight back N days. Judged by when the row started, though the label says "completed".
  const clearOlderOptions = CLEAR_BEFORE_DAYS.map((days) => {
    const cutoffMs = midnightDaysAgo(days, settings.data?.timezone ?? "") * 1000
    return { days, ids: completedBefore(visibleDone, cutoffMs) }
  })

  function selectAll() {
    setSelected(new Set(selectableIds))
  }

  /** One submenu entry's rows become the whole selection, exactly as "Select All" does — the caret
   * narrows *what* all means, it never adds to an earlier pick the user would then have to audit. */
  function pickOnly(ids: string[]) {
    setSelected(new Set(ids))
  }

  function invertSelection() {
    setSelected((prev) => new Set(selectableIds.filter((id) => !prev.has(id))))
  }

  /** Start the whole checkbox selection (the split button's left half). */
  async function startSelection() {
    // One request per group, all fired together. The server starts a request's ids in the order
    // it receives them, so a single request meant every later group waited behind the earlier
    // ones' plugin round-trips — with a full queue that reads as "group A starts, then group B".
    // Per-group requests keep each group's own order (the server's turn queue) while letting all
    // groups begin at once.
    const groups = startableByGroup.map((g) => g.ids)
    if (groups.length === 0) return
    await Promise.all(groups.map((ids) => startSelected.mutateAsync(ids)))
    setSelected(new Set())
  }

  /** Start one group's rows; only those ids leave the selection, so other groups stay as ticked. */
  async function startGroup(ids: string[]) {
    if (ids.length === 0) return
    await startSelected.mutateAsync(ids)
    setSelected((prev) => {
      const next = new Set(prev)
      for (const id of ids) next.delete(id)
      return next
    })
  }

  return (
    <div style={{ marginTop: 16, textAlign: "left" }}>
      <h2 className="ih" style={{ textAlign: "center" }}>
        {t("upload.downloadQueue")}
      </h2>

      <div
        className="control-btn-group"
        style={{ display: "flex", flexWrap: "nowrap", justifyContent: "center", gap: 4, marginBottom: 6 }}
      >
        {/* Same split shape as the Start button: the left half takes everything selectable, the
            caret scopes that down to one group's not-started rows or one error bucket. */}
        <SplitButton
          label={t("upload.selectAll")}
          onClick={selectAll}
          disabled={selectableIds.length === 0}
          caretDisabled={pickGroups.length === 0}
          menuLabel={t("upload.selectByGroup")}
          buttonStyle={TOOLBAR_BUTTON_STYLE}
        >
          {pickGroups.map((group) => (
            <MenuSubmenu
              key={group.namespace}
              label={`${groupTitleFor(group.namespace)} (${group.allIds.length})`}
            >
              <MenuItem onClick={() => pickOnly(group.allIds)}>{t("upload.selectGroupAll")}</MenuItem>
              {(group.queuedIds.length > 0 || group.errorIds.length > 0) && <MenuSeparator />}
              {group.queuedIds.length > 0 && (
                <MenuItem onClick={() => pickOnly(group.queuedIds)}>
                  {`${t("upload.selectGroupNotStarted")} (${group.queuedIds.length})`}
                </MenuItem>
              )}
              {group.errorIds.length > 0 && (
                <MenuItem onClick={() => pickOnly(group.errorIds)}>
                  {`${t("upload.selectGroupAllErrors")} (${group.errorIds.length})`}
                </MenuItem>
              )}
              {group.errorsByCategory.length > 0 && <MenuSeparator />}
              {group.errorsByCategory.map((bucket) => (
                <MenuItem key={bucket.category} onClick={() => pickOnly(bucket.ids)}>
                  {`${t(QUEUE_ERROR_CATEGORY_LABEL[bucket.category])} (${bucket.ids.length})`}
                </MenuItem>
              ))}
            </MenuSubmenu>
          ))}
        </SplitButton>
        <button
          type="button"
          className="stdbtn"
          style={TOOLBAR_BUTTON_STYLE}
          disabled={selectableIds.length === 0}
          onClick={invertSelection}
        >
          {t("upload.invertSelection")}
        </button>
        {/* Split button: the left half starts the selection, the caret starts one group's rows
            instead. The caret stays visible-but-disabled until the selection spans two or more
            groups, so the affordance does not appear and disappear as rows are ticked. */}
        <SplitButton
          label={t("upload.startN", { n: effectiveSelected.size })}
          onClick={() => void startSelection()}
          disabled={effectiveSelected.size === 0 || startSelected.isPending}
          caretDisabled={startableByGroup.length < 2}
          menuLabel={t("upload.startByGroup")}
          buttonStyle={TOOLBAR_BUTTON_STYLE}
        >
          {startableByGroup.map((group, index) => (
            <Fragment key={group.namespace}>
              {index > 0 && <MenuSeparator />}
              <MenuItem
                disabled={group.ids.length === 0}
                onClick={() => void startGroup(group.ids)}
              >
                {`${group.title} (${group.ids.length})`}
              </MenuItem>
            </Fragment>
          ))}
        </SplitButton>
        {/* Split button: the left half clears every completed row on screen, the caret only those
            that finished before a chosen day. */}
        <SplitButton
          label={t("upload.clearCompleted")}
          onClick={async () => {
            // The queue-wide endpoint still handles the unscoped case, so its own activity record
            // ("clear completed") is what a user who sees the whole queue generates as before.
            if (visibleDoneIds.length === doneEverywhere) await clearCompleted.mutateAsync()
            else await deleteSelected.mutateAsync(visibleDoneIds)
          }}
          disabled={visibleDoneIds.length === 0 || clearCompleted.isPending || deleteSelected.isPending}
          menuLabel={t("upload.clearCompletedByDate")}
          buttonStyle={TOOLBAR_BUTTON_STYLE}
        >
          {clearOlderOptions.map(({ days, ids }) => (
            <MenuItem key={days} disabled={ids.length === 0} onClick={() => void deleteSelected.mutateAsync(ids)}>
              {`${t(days === 0 ? "upload.clearCompletedBeforeToday" : "upload.clearCompletedBeforeDays", { n: days })} (${ids.length})`}
            </MenuItem>
          ))}
        </SplitButton>
        <button
          type="button"
          className="stdbtn"
          style={TOOLBAR_BUTTON_STYLE}
          disabled={effectiveSelected.size === 0 || deleteSelected.isPending}
          onClick={async () => {
            await deleteSelected.mutateAsync([...effectiveSelected])
            setSelected(new Set())
          }}
        >
          {t("upload.deleteN", { n: effectiveSelected.size })}
        </button>
      </div>

      <SelectionModal waiting={items.filter((item) => item.state === "awaiting_selection")} />
      <ul className="collapsible extensible with-right-caret queue-groups" style={{ width: "100%" }}>
        {[...grouped.entries()]
          .sort(([a], [b]) => {
            if (a === LOCAL_UPLOAD_NAMESPACE) return -1
            if (b === LOCAL_UPLOAD_NAMESPACE) return 1
            return 0
          })
          .map(([namespace, groupItems]) => {
            const isLocalUpload = namespace === LOCAL_UPLOAD_NAMESPACE
            const isShareImport = namespace === SHARE_IMPORT_NAMESPACE
            const groupTitle = groupTitleFor(namespace)
            const { manual, fromSubscriptions, tabs, tab } = tabsFor(groupItems, tabByGroup[namespace])
            // `downloading` also covers the cataloguing/writing phase that follows the transfer,
            // so a raw count of those rows overstates how many are actually pulling bytes — this
            // is the number the concurrency limit applies to.
            const transferringCount = groupItems.filter((it) => it.transferring === true).length
            const shown = tabs ? (tab === "manual" ? manual : fromSubscriptions) : groupItems
            const movable = shown.filter(isMovable)
            // A findIndex per row made the neighbours map O(n²) across a large queue.
            const movableIndex = new Map(movable.map((it, index) => [it.id, index]))
            const neighboursOf = (id: string) => {
              const at = movableIndex.get(id)
              return at === undefined ? {} : { prev: movable[at - 1]?.id, next: movable[at + 1]?.id }
            }
            const selectedInGroup = groupItems.filter((it) => effectiveSelected.has(it.id)).map((it) => it.id)
            // 1 = the next waiting download to get a free slot; the line runs in queue order. A row
            // waiting on the site's own permit is not in this line: it already holds its plugin slot
            // and is ordered within one domain instead, so numbering it here would overstate its place.
            const waitingRank = new Map(
              groupItems
                .filter((it) => it.state === "waiting" && it.waiting_on !== "site")
                .map((it, index) => [it.id, index + 1]),
            )
            // Rows the server knows to belong to a folder it still has a record of; outside the local
            // uploads, only 039 hand-off groups.
            const inFolders = new Set(
              shown
                .filter(
                  (item) =>
                    item.upload_folder &&
                    folderById.has(item.upload_folder.id) &&
                    (isLocalUpload || folderById.get(item.upload_folder.id)?.kind === "handoff"),
                )
                .map((item) => item.id),
            )
            const handoffGroups = isLocalUpload
              ? []
              : [
                  ...new Set(
                    shown.flatMap((item) =>
                      item.upload_folder && folderById.get(item.upload_folder.id)?.kind === "handoff"
                        ? [item.upload_folder.id]
                        : [],
                    ),
                  ),
                ]
            const renderRow = (item: DownloadQueueItem) =>
              item.origin === "share_import" ? (
                <ShareImportRow
                  key={item.id}
                  item={item}
                  job={item.job_id ? jobById.get(item.job_id) : undefined}
                  expanded={shareExpanded[item.id] ?? shareImportExpandedByDefault(item)}
                  onExpandedChange={(expanded) => setShareRowExpanded(item.id, expanded)}
                />
              ) : (
                <QueueItemRow
                  key={item.id}
                  item={item}
                  job={item.job_id ? jobById.get(item.job_id) : undefined}
                  selected={effectiveSelected.has(item.id)}
                  onToggleSelect={() => {
                    if (
                      item.state !== "queued" &&
                      item.state !== "error" &&
                      item.state !== "cancelled" &&
                      item.state !== "paused"
                    )
                      return
                    setSelected((prev) => {
                      const next = new Set(prev)
                      if (next.has(item.id)) next.delete(item.id)
                      else next.add(item.id)
                      return next
                    })
                  }}
                  metadataPlugin={findPluginByDomain(metadataPlugins, item.url)}
                  neighbours={{ ...neighboursOf(item.id), selectedInGroup }}
                  rank={waitingRank.get(item.id)}
                />
              )
            // Splitting a list must not bury the rows that need an answer, so whichever tab holds
            // them says how many rather than leaving them one click away and unannounced.
            const undecided: Record<QueueTab, number> = {
              manual: manual.filter(needsDecision).length,
              subscription: fromSubscriptions.filter(needsDecision).length,
            }
            return (
              <CollapsibleSection
                key={namespace}
                icon={isLocalUpload ? "fa-upload" : isShareImport ? "fa-share-nodes" : "fa-cloud-download-alt"}
                title={
                  <span className="queue-group-title">
                    {`${groupTitle} (${groupItems.length + (isLocalUpload ? pendingUploads.length : 0)})`}
                    {transferringCount > 0 && (
                      <span
                        style={{ fontSize: FONT_SIZE_XS, opacity: 0.75, marginLeft: 8 }}
                        title={t("upload.transferringCountHint")}
                      >
                        {t("upload.transferringCount", { n: transferringCount })}
                      </span>
                    )}
                    {tabs && (
                      // The heading itself toggles the section; a tab click must not also do that.
                      <Tabs
                        className="queue-group-tabs"
                        activeKey={tab}
                        onClick={(e) => e.stopPropagation()}
                        onChange={(which) => {
                          setTabByGroup((prev) => ({ ...prev, [namespace]: which as QueueTab }))
                          // Mirror it into the address with `replace`: switching tabs must not
                          // push history entries, but the entry the reader returns to carries it.
                          setSearchParams(
                            (prev) => {
                              const next = new URLSearchParams(prev)
                              next.set("queue_group", namespace)
                              next.set("queue_tab", which)
                              return next
                            },
                            { replace: true },
                          )
                        }}
                        items={(["manual", "subscription"] as const).map((which) => {
                          const label = which === "manual" ? t("upload.tabManual") : t("upload.tabSubscription")
                          return {
                            key: which,
                            disabled: which === "manual" && manual.length === 0,
                            ariaLabel: label,
                            label: (
                              <>
                                {narrow ? (
                                  <Tooltip label={label}>
                                    {which === "manual" ? (
                                      <FaDownload aria-hidden="true" />
                                    ) : (
                                      <FaRss aria-hidden="true" />
                                    )}
                                  </Tooltip>
                                ) : (
                                  label
                                )}
                                {/* One row, not three: the narrow layout stacks a tab's icon
                                    over its content, so a badge on its own line pushed the tab's
                                    bottom edge out and crowded the count. */}
                                <span className="queue-tab-count-row">
                                  <span className="queue-tab-count">
                                    {which === "manual" ? manual.length : fromSubscriptions.length}
                                  </span>
                                  {undecided[which] > 0 && (
                                    <Tooltip
                                      label={t("upload.tabUndecided", { count: undecided[which] }) ?? ""}
                                    >
                                      <span className="queue-tab-undecided">
                                        <FaCircleExclamation aria-hidden="true" />
                                        {undecided[which]}
                                      </span>
                                    </Tooltip>
                                  )}
                                </span>
                              </>
                            ),
                          }
                        })}
                      />
                    )}
                  </span>
                }
                caretStyle="right-down"
                open={openGroups[namespace] ?? true}
                onOpenChange={(open) => setGroupOpen(namespace, open)}
              >
                {/* Every group is capped: a cap chosen by row count let a 20-row group grow past
                    the 70vh the 131-row group beside it scrolls inside. `min(70vh, 1000px)` keeps
                    it usable on a short window, and `overflow-y: auto` means a group that fits
                    gets no scrollbar at all. */}
                <QueueGroupScroll namespace={namespace} storageKey={queueViewKey} restore={restoreOnMount}>
                  {isLocalUpload &&
                    folderIds.map((id) => {
                      const folder = folderById.get(id)
                      // A dropped folder's rows sit under it, in the folder's own (path) order.
                      const members = shown
                        .filter((item) => item.upload_folder?.id === id)
                        .sort((a, b) => (a.upload_folder?.index ?? 0) - (b.upload_folder?.index ?? 0))
                      return (
                        <div key={id} className="folder-upload-group">
                          {folder && <FolderUploadRow folder={folder} />}
                          <div className="folder-upload-members">
                            {(pendingByFolder.get(id) ?? []).map((upload) => (
                              <PendingUploadRow key={upload.key} upload={upload} />
                            ))}
                            {members.map(renderRow)}
                          </div>
                        </div>
                      )
                    })}
                  {isLocalUpload &&
                    pendingLoose.map((upload) => (
                      <PendingUploadRow key={upload.key} upload={upload} />
                    ))}
                  {handoffGroups.map((id) => {
                    const folder = folderById.get(id)
                    // The head first, then the items in page order.
                    const head = (item: DownloadQueueItem) => (item.handoff ? 0 : -1)
                    const members = shown
                      .filter((item) => item.upload_folder?.id === id)
                      .sort((a, b) => head(a) - head(b) || (a.upload_folder?.index ?? 0) - (b.upload_folder?.index ?? 0))
                    return (
                      <div key={id} className="folder-upload-group">
                        {folder && <FolderUploadRow folder={folder} />}
                        <div className="folder-upload-members">{members.map(renderRow)}</div>
                      </div>
                    )
                  })}
                  {shown.filter((item) => !inFolders.has(item.id)).map(renderRow)}
                </QueueGroupScroll>
              </CollapsibleSection>
            )
          })}
      </ul>
    </div>
  )
}

