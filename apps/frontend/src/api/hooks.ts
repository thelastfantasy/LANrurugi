import {
  keepPreviousData,
  useInfiniteQuery,
  useMutation,
  useQueries,
  useQuery,
  useQueryClient,
} from "@tanstack/react-query"
import { useCallback, useEffect, useRef, useState, useSyncExternalStore } from "react"

import { clearDiagnosticsDevice } from "@/diagnostics/device"
import { startDiagnostics } from "@/diagnostics/sdk"
import { takeInitialSearch } from "@/lib/initialSearch"
import { type SearchOptions, searchParams } from "@/lib/librarySearch"
import { archiveApiBase, isQuickViewId } from "@/lib/quickView"
import { buildChanged, type BuildIdentity,readSeenBuild, sinceIdentity, writeSeenBuild } from "@/lib/seenBuild"
import { isTankoubonId } from "@/lib/utils/isTankoubonId"
import { clearSearchNavigationState } from "@/pages/Reader/crossArchiveNav"
import { SESSION_QUERY_KEY } from "@/session/queryKey"

import {
  ApiError,
  clearLastRefreshTimestamp,
  fetchJson,
  fetchText,
  sendForm,
  sendJson,
  sendJsonForBlob,
} from "./client"
import { collectClientReportedInfo } from "./clientReportedInfo"
import type {
  ArchiveOrigin,
  ArchiveStats,
  BatchStats,
  DeleteDuplicatePagesResponse,
  HandoffSelection,
  StatsWindow,
  TestLoginResult,
} from "./types"
import type {
  ActivityFacets,
  ActivityFilter,
  ActivityPage,
  ActivityRetention,
  AddToQueueItem,
  AddToQueueResponse,
  ApiToken,
  ApiTokenCreateResponse,
  ArchiveDuplicatePagesResponse,
  ArchiveFilesResponse,
  ArchiveMetadata,
  ArchiveSplitTreeResponse,
  ArchiveUpdate,
  AuthBridgeConfig,
  AutoUpdate,
  BackupEntry,
  BackupJobResponse,
  BackupJobStatus,
  BackupsResponse,
  BatchDeleteArchivesResponse,
  BookmarkedPageResponse,
  BookmarkSort,
  BookmarksPageResponse,
  CategoryMetadata,
  ChangelogRelease,
  CheckCycle,
  Condition,
  CronPreviewResponse,
  DeleteBackupResponse,
  DeletionsResponse,
  DownloadQueueItem,
  DownloadQueueListResponse,
  DuplicateCompare,
  DuplicateGroupsResponse,
  DuplicatePatchPick,
  DuplicatePatchResult,
  DuplicateReason,
  EmptyBinResult,
  HistoryEntry,
  HoverPageOrderResponse,
  ImportSnapshotMetadata,
  IntegrityFinding,
  IntegrityScanStatus,
  JobRecord,
  JobsResponse,
  LibraryStatus,
  LlmUsageResponse,
  LlmUsageWindow,
  LoginSession,
  OnlyMatchingBookmarksResponse,
  PageDimensionsResponse,
  PendingApproval,
  PinBackupResponse,
  PluginInfo,
  PluginOptions,
  PluginOptionsUpdate,
  PluginSettings,
  PluginSettingsUpdate,
  PublicThemeSettings,
  RandomArchivesResponse,
  RecycleBinView,
  RecycleMergeSummary,
  ReservationListItem,
  RestoreAllDeletionsResponse,
  RestoreBackupResponse,
  RestoreDeletionResponse,
  RestoreResult,
  RevisionDiff,
  SafetyPasswordStatus,
  SearchResponse,
  ServerInfo,
  Settings,
  SettingsUpdate,
  SharedSavedSearches,
  ShinobuStatus,
  StampedPagesResponse,
  StampsByPageResponse,
  StatsBucketArchives,
  StatsBucketMetric,
  StatsOverview,
  StatsTimelineMetric,
  StatsTimelineResponse,
  StatTag,
  Subscription,
  SubscriptionBody,
  SubscriptionCheckProgress,
  SubscriptionPreview,
  SubscriptionSource,
  TankBookmarkedPageResponse,
  TankoubonFullResponse,
  TankoubonListResponse,
  TankoubonMetadata,
  TokenRole,
  UpdateQueueItemBody,
  UserPreferences,
  VersionCheckResponse,
} from "./types"

/** Shared polling cadence for background status indicators (Shinobu status, log tail). */
const POLL_INTERVAL_MS = 5000
/** Faster cadence for actively-watched progress (jobs, download queue). */
const DOWNLOAD_QUEUE_POLL_INTERVAL_MS = 1000
const UPDATE_CHECK_STALE_TIME_MS = 60 * 60 * 1000

export function useArchives() {
  return useQuery({
    queryKey: ["archives"],
    queryFn: () => fetchJson<ArchiveMetadata[]>("/archives"),
  })
}

export function useCategories() {
  return useQuery({
    queryKey: ["categories"],
    queryFn: () => fetchJson<CategoryMetadata[]>("/categories"),
  })
}

/** Saves the category bar's order, as every category's id. */
export function useSetCategoryOrder() {
  const queryClient = useQueryClient()
  return useMutation({
    mutationFn: (ids: string[]) => sendJson("PUT", "/categories/order", { ids }),
    onSuccess: () => queryClient.invalidateQueries({ queryKey: ["categories"] }),
  })
}

/** A static category has an empty `search`; a dynamic one stores its filter expression there. */
export function useCreateCategory() {
  const queryClient = useQueryClient()
  return useMutation({
    mutationFn: (params: { name: string; isDynamic: boolean; search?: string; visibleToGuest?: boolean }) =>
      sendForm<{ category_id: string }>("PUT", "/categories", {
        name: params.name,
        search: params.isDynamic ? (params.search?.trim() || "language:english") : "",
        // Only literal "true"/"false" deserialize; "1"/"0" fail with a 422.
        visible_to_guest: (params.visibleToGuest ?? false) ? "true" : "false",
      }),
    onSuccess: () => queryClient.invalidateQueries({ queryKey: ["categories"] }),
  })
}

export function useTankoubons() {
  return useQuery({
    queryKey: ["tankoubons"],
    queryFn: () => fetchJson<TankoubonListResponse>("/tankoubons?page=-1"),
  })
}

/** Which Tankoubons an archive belongs to (member archives, not a Tankoubon id). */
export function useArchiveTankoubons(archiveId: string | null) {
  return useQuery({
    queryKey: ["archive-tankoubons", archiveId],
    queryFn: () => fetchJson<{ tankoubons: string[] }>(`/archives/${archiveId}/tankoubons`),
    enabled: !!archiveId,
  })
}

export function useSettings(options?: { enabled?: boolean }) {
  return useQuery({
    queryKey: ["settings"],
    queryFn: () => fetchJson<Settings>("/settings"),
    enabled: options?.enabled,
    // Read by two dozen components, some once per row (a tag table's timezone): with the default
    // staleTime of 0 every newly mounted row refetched it — 20 requests in 10 s opening one modal.
    // Saving settings invalidates this key, so a minute of reuse never shows a stale value here.
    staleTime: 60_000,
  })
}

/** Unauthenticated theme/language read via public `GET /theme` (`GET /settings` 401s pre-login).
 * The `with-admin-theme` suffix deliberately bumps the cache key: an older in-memory response
 * from before the endpoint carried `admin_theme` would otherwise survive HMR/fast refresh and
 * make `/login` fall back to the guest theme. */
export function usePublicSettings(options?: { enabled?: boolean }) {
  return useQuery({
    queryKey: ["theme", "with-admin-theme"],
    queryFn: () => fetchJson<PublicThemeSettings>("/theme"),
    enabled: options?.enabled,
  })
}

export function useUpdateSettings() {
  const queryClient = useQueryClient()
  return useMutation({
    mutationFn: (partial: SettingsUpdate) => sendJson("PUT", "/settings", partial),
    onSuccess: (_saved, partial) => {
      void queryClient.invalidateQueries({ queryKey: ["settings"] })
      // Snapshot plans carry server-computed `next_runs`, which a timezone change moves; without
      // this the plan list keeps showing the old clock until the page is reloaded.
      if (partial.timezone !== undefined) {
        void queryClient.invalidateQueries({ queryKey: ["backups"] })
      }
    },
  })
}

export function usePreferences(options?: { enabled?: boolean }) {
  return useQuery({
    queryKey: ["preferences"],
    queryFn: () => fetchJson<UserPreferences>("/preferences"),
    enabled: options?.enabled,
  })
}

/** The saved searches the account marked visible to guests; the only preference slice a guest reads. */
export function useSharedSavedSearches(options?: { enabled?: boolean }) {
  return useQuery({
    queryKey: ["shared-saved-searches"],
    queryFn: () => fetchJson<SharedSavedSearches>("/preferences/saved-searches/shared"),
    enabled: options?.enabled,
  })
}

export function useUpdatePreferences() {
  const queryClient = useQueryClient()
  return useMutation({
    mutationFn: (partial: Partial<UserPreferences>) => sendJson("PUT", "/preferences", partial),
    onSuccess: (_data, variables) => {
      queryClient.setQueryData<UserPreferences>(["preferences"], (previous) => ({
        library_sortby: variables.library_sortby ?? previous?.library_sortby ?? "title",
        library_sortdir: variables.library_sortdir ?? previous?.library_sortdir ?? "asc",
        missing_volume_search_sites:
          variables.missing_volume_search_sites ?? previous?.missing_volume_search_sites ?? [],
        saved_searches: variables.saved_searches ?? previous?.saved_searches ?? [],
        saved_search_order: variables.saved_search_order ?? previous?.saved_search_order ?? "manual",
        saved_search_uses: previous?.saved_search_uses ?? {},
        badge_styles: variables.badge_styles ?? previous?.badge_styles ?? [],
        library_view_mode:
          variables.library_view_mode ?? previous?.library_view_mode ?? "thumbnail",
        library_columns: variables.library_columns ?? previous?.library_columns ?? 2,
        library_crop_thumbs: variables.library_crop_thumbs ?? previous?.library_crop_thumbs ?? true,
        library_hide_completed:
          variables.library_hide_completed ?? previous?.library_hide_completed ?? false,
        library_group_tanks: variables.library_group_tanks ?? previous?.library_group_tanks ?? true,
      }))
    },
  })
}

export function usePlugins(kind: string = "all") {
  return useQuery({
    queryKey: ["plugins", kind],
    queryFn: () => fetchJson<PluginInfo[]>(`/plugins/${kind}`),
  })
}

/** Persists a drag-and-drop reorder of one plugin `type` group. */
export function useReorderPlugins() {
  const queryClient = useQueryClient()
  return useMutation({
    mutationFn: (body: { type: PluginInfo["type"]; order: string[] }) =>
      sendJson("POST", "/plugins/priority", body),
    onSuccess: () => queryClient.invalidateQueries({ queryKey: ["plugins"] }),
  })
}

/** `null` (not an error) when the plugin declares no `pluginOptions()`. `''` skips the request. */
export function usePluginOptions(namespace: string) {
  return useQuery({
    queryKey: ["plugin-options", namespace],
    enabled: namespace !== "",
    queryFn: async () => {
      try {
        return await fetchJson<PluginOptions>(`/plugins/options?namespace=${encodeURIComponent(namespace)}`)
      } catch (e) {
        if (e instanceof ApiError && e.status === 404) return null
        throw e
      }
    },
  })
}

export function useUpdatePluginOptions(namespace: string) {
  const queryClient = useQueryClient()
  return useMutation({
    mutationFn: (update: PluginOptionsUpdate) =>
      sendJson<PluginOptions>("PUT", `/plugins/options?namespace=${encodeURIComponent(namespace)}`, update),
    onSuccess: (data) => queryClient.setQueryData(["plugin-options", namespace], data),
  })
}

export function useResetPluginOptions(namespace: string) {
  const queryClient = useQueryClient()
  return useMutation({
    mutationFn: () => sendJson<PluginOptions>("DELETE", `/plugins/options?namespace=${encodeURIComponent(namespace)}`),
    onSuccess: (data) => queryClient.setQueryData(["plugin-options", namespace], data),
  })
}

/** A plugin's own persisted custom-parameter values. Distinct from `usePluginOptions` above. */
export function usePluginSettings(namespace: string) {
  return useQuery({
    queryKey: ["plugin-settings", namespace],
    queryFn: () => fetchJson<PluginSettings>(`/plugins/settings?namespace=${encodeURIComponent(namespace)}`),
  })
}

export function useUpdatePluginSettings(namespace: string) {
  const queryClient = useQueryClient()
  return useMutation({
    mutationFn: (update: PluginSettingsUpdate) =>
      sendJson<void>("PUT", `/plugins/settings?namespace=${encodeURIComponent(namespace)}`, update),
    onSuccess: () => queryClient.invalidateQueries({ queryKey: ["plugin-settings", namespace] }),
  })
}

export function useStats(minWeight = 1, enabled = true) {
  return useQuery({
    queryKey: ["stats", minWeight],
    queryFn: () =>
      fetchJson<StatTag[]>(
        `/database/stats?minweight=${minWeight}&hide_excluded_namespaces=true`,
      ),
    enabled,
  })
}

/** `GET /stats/timeline` — one metric's daily series for the whole available range. The page
 *  buckets and zooms it locally, so this is fetched once per metric rather than per interaction. */
export function useStatsTimeline(metric: StatsTimelineMetric) {
  return useQuery({
    queryKey: ["stats-timeline", metric],
    queryFn: () => fetchJson<StatsTimelineResponse>(`/stats/timeline?metric=${metric}`),
    staleTime: 5 * 60 * 1000,
  })
}

/** One drill-down selection: a bucket of a chart, or `null` when nothing is selected. */
export interface StatsBucketSelection {
  metric: StatsBucketMetric
  /** Time buckets (`ingest`/`read`) carry the day range the chart actually drew. */
  from?: string
  to?: string
  /** Keyed buckets carry their own key. */
  key?: string
}

/** `GET /stats/bucket` — the archives behind one clicked bar. Only fetched once something is
 *  selected. Deliberately *not* `keepPreviousData`: the panel labels its list from the current
 *  selection, so holding the previous bucket's archives through the next fetch would caption one
 *  bucket's archives with another bucket's name. These queries are one library scan (~15 ms), which
 *  is cheaper than that being wrong for a frame. */
export function useStatsBucket(selection: StatsBucketSelection | null) {
  const params = new URLSearchParams({ metric: selection?.metric ?? "" })
  if (selection?.from) params.set("from", selection.from)
  if (selection?.to) params.set("to", selection.to)
  if (selection?.key) params.set("key", selection.key)
  return useQuery({
    queryKey: ["stats-bucket", selection?.metric, selection?.from, selection?.to, selection?.key],
    queryFn: () => fetchJson<StatsBucketArchives>(`/stats/bucket?${params.toString()}`),
    enabled: selection !== null,
    staleTime: 5 * 60 * 1000,
  })
}

/** `GET /stats/overview` — the `/stats` page's dashboard aggregates. Computed server-side over
 *  the whole library on every request (no caching layer of its own), so it is fetched with a
 *  generous stale time rather than polled. */
export function useStatsOverview() {
  return useQuery({
    queryKey: ["stats-overview"],
    queryFn: () => fetchJson<StatsOverview>("/stats/overview"),
    staleTime: 5 * 60 * 1000,
  })
}

export interface SearchSuggestEntry {
  arcid: string
  title: string
}

export interface SearchSuggestResponse {
  data: SearchSuggestEntry[]
  recordsFiltered: number
}

export interface SearchHistoryResponse {
  history: string[]
}

/** Shared by `useSearch` and the suggestion hooks below, so a suggestion is always scoped by
 *  exactly the filters the applied search would use — a candidate's own hit count has to mean "how
 *  many results would this give *here*", not a library-wide number that contradicts the page after
 *  clicking it. */
/** Title autocomplete for the Library search box. Deliberately not `useSearch`: it returns only
 * `arcid` + `title` for a handful of matches, because it fires on every debounced keystroke, where
 * a full `/search` page of 100 archive records would be a few hundred KB of JSON the suggestion
 * list immediately throws away aside from the titles. Caller must debounce `options.filter`. */
export function useSearchSuggest(options: SearchOptions, limit = 8) {
  const params = searchParams(options)
  params.set("limit", String(limit))
  const filter = options.filter ?? ""
  return useQuery({
    queryKey: ["search-suggest", params.toString()],
    queryFn: () => fetchJson<SearchSuggestResponse>(`/search/suggest?${params.toString()}`),
    enabled: filter.trim().length > 0 && (options.enabled ?? true),
  })
}

/** The account's recent searches, newest first. With `filter`, the server narrows it to the entries
 *  related to it — using the engine's own equivalence, so `くろ` still offers a stored `クロガネ`,
 *  which client-side string matching cannot see. Caller must debounce `filter`. */
export function useSearchHistory(filter: string, options?: { enabled?: boolean }) {
  const params = new URLSearchParams()
  if (filter.trim() !== "") params.set("filter", filter)
  const query = params.toString()
  return useQuery({
    queryKey: ["search-history", query],
    queryFn: () => fetchJson<SearchHistoryResponse>(`/search/history${query ? `?${query}` : ""}`),
    enabled: options?.enabled,
    // Narrowing the list as the reader types must not blank it out for a round trip.
    placeholderData: (previous) => previous,
  })
}

export function useRememberSearch() {
  const queryClient = useQueryClient()
  return useMutation({
    mutationFn: (filter: string) =>
      sendJson<SearchHistoryResponse>("POST", "/search/history", { filter }),
    onSuccess: () => queryClient.invalidateQueries({ queryKey: ["search-history"] }),
  })
}

export function useForgetSearch() {
  const queryClient = useQueryClient()
  return useMutation({
    mutationFn: (filter: string) =>
      sendJson<SearchHistoryResponse>(
        "DELETE",
        `/search/history?filter=${encodeURIComponent(filter)}`,
      ),
    onSuccess: () => queryClient.invalidateQueries({ queryKey: ["search-history"] }),
  })
}

/** Hit counts for candidate filters the user has *not* applied — the same endpoint with `limit=1`,
 * one request per distinct filter, all inside a single query so React Query caches them together
 * and the suggestion list can show a candidate's real result count before it is picked. */
export function useFilterCounts(filters: readonly string[], base: SearchOptions) {
  const distinct = [...new Set(filters)].filter((f) => f.trim() !== "")
  const requests = distinct.map((filter) => {
    const params = searchParams({ ...base, filter, start: undefined, enabled: undefined })
    params.set("limit", "1")
    return params.toString()
  })
  return useQuery({
    queryKey: ["filter-counts", requests],
    queryFn: async () => {
      const responses = await Promise.all(
        requests.map((query) => fetchJson<SearchSuggestResponse>(`/search/suggest?${query}`)),
      )
      return Object.fromEntries(
        distinct.map((filter, index) => [filter, responses[index].recordsFiltered]),
      ) as Record<string, number>
    },
    enabled: distinct.length > 0,
  })
}

/** `enabled: false` defers the request — long lists only fetch for rows that come into view. */
export function useArchiveMetadata(id: string | null, enabled = true) {
  return useQuery({
    queryKey: ["archive", id],
    queryFn: () => fetchJson<ArchiveMetadata>(`${archiveApiBase(id ?? "")}/metadata`),
    enabled: id !== null && enabled,
  })
}

/** `useArchiveMetadata` over several archives at once; shares its cache. */
export function useArchivesMetadata(ids: string[]) {
  return useQueries({
    queries: ids.map((id) => ({
      queryKey: ["archive", id],
      queryFn: () => fetchJson<ArchiveMetadata>(`/archives/${id}/metadata`),
    })),
  })
}

export function useArchivePages(id: string | null) {
  return useQuery({
    queryKey: ["archive-pages", id],
    queryFn: () => fetchJson<ArchiveFilesResponse>(`${archiveApiBase(id ?? "")}/files`),
    enabled: id !== null,
  })
}

/** Page dimensions for the first `count` pages — caller gates `enabled` on infinite-scroll resume. */
export function usePageDimensions(id: string | null, count: number, enabled: boolean) {
  return useQuery({
    queryKey: ["archive-page-dimensions", id, count],
    queryFn: () => fetchJson<PageDimensionsResponse>(`/archives/${id}/page-dimensions?count=${count}`),
    // A quick-view gallery's pages are not on disk yet; their sizes arrive with each page.
    enabled: enabled && id !== null && !isQuickViewId(id) && count > 0,
  })
}

export function useUpdateProgress(id: string | null) {
  const queryClient = useQueryClient()
  return useMutation({
    // `pages`: the length of the list `page` was counted in, so the server can tell old page
    // numbers from new ones when an unreadable patch's pages drop out of the list.
    mutationFn: ({ page, pages }: { page: number; pages: number }) =>
      sendJson("PUT", `/archives/${id}/progress/${page}?pages=${pages}`),
    onSuccess: (_data, { page }) => {
      // The reader saves on every page turn, so refetching here made each turn cost a
      // `/metadata` round trip — a long scroll read as a request loop in the dev overlay (#dev).
      // The new values are already known, so write them into the cache instead.
      if (id !== null) {
        const lastreadtime = Math.floor(Date.now() / 1000)
        // The furthest page follows the server's rule: it only rises, and page 0 clears it.
        queryClient.setQueryData<ArchiveMetadata>(["archive", id], (previous) =>
          previous === undefined
            ? previous
            : {
                ...previous,
                progress: page,
                lastreadtime,
                furthest_page: page === 0 ? 0 : Math.max(previous.furthest_page ?? 0, previous.progress, page),
              },
        )
      }
      // `['archives']` is left alone on purpose: it has no staleTime, so the library refetches it
      // when it next mounts rather than on every page turned in the reader.
    },
  })
}

/** "Mark as read" / "mark as unread" — not a page turn, so no reading statistic counts it; also
 *  invalidates `['search', ...]` queries via predicate. */
/** `restart` sends it back to page 1 but keeps it read; `unread` forgets it was ever read. */
export type ArchiveReadState = "read" | "unread" | "restart"

export function useSetArchiveReadState() {
  const queryClient = useQueryClient()
  return useMutation({
    mutationFn: ({ id, state }: { id: string; state: ArchiveReadState }) =>
      sendJson(
        "PUT",
        `/archives/${id}/read-state`,
        state === "restart" ? { restart: true } : { read: state === "read" },
      ),
    onSuccess: (_data, { id }) => {
      queryClient.invalidateQueries({ queryKey: ["archive", id] })
      queryClient.invalidateQueries({ queryKey: ["archives"] })
      queryClient.invalidateQueries({ predicate: (query) => query.queryKey[0] === "search" })
    },
  })
}

export type { SearchOptions }

export function useSearch(options: SearchOptions) {
  const params = searchParams(options)
  return useQuery({
    queryKey: ["search", options],
    queryFn: () => {
      const path = `/search?${params.toString()}`
      return takeInitialSearch<SearchResponse>(path) ?? fetchJson<SearchResponse>(path)
    },
    enabled: options.enabled ?? true,
    // Paging must not blank the grid: with no data the results area collapses to one line, the
    // document shrinks, and the browser clamps the scroll position — the toolbar row visibly jumps
    // up and back for every page turn. Keeping the previous page on screen holds the layout still
    // while the next one loads (`isPlaceholderData` dims it in the library view).
    placeholderData: (previous) => previous,
  })
}

/** `/search` one 100-result page at a time, for a list that loads more as it is scrolled. */
export function useSearchPages(options: Omit<SearchOptions, "start">) {
  return useInfiniteQuery({
    queryKey: ["search-pages", options],
    initialPageParam: 0,
    queryFn: ({ pageParam }) =>
      fetchJson<SearchResponse>(`/search?${searchParams({ ...options, start: pageParam }).toString()}`),
    getNextPageParam: (last, pages) => {
      const loaded = pages.reduce((n, page) => n + page.data.length, 0)
      return last.data.length > 0 && loaded < last.recordsFiltered ? loaded : undefined
    },
    enabled: options.enabled ?? true,
  })
}

/** Every `/search` result at once (`start=-1`) — for "add all matches", an explicit action. */
export function fetchAllSearchResults(options: Omit<SearchOptions, "start" | "enabled">) {
  return fetchJson<SearchResponse>(`/search?${searchParams({ ...options, start: -1 }).toString()}`)
}

/** Locks or unlocks an archive's title against automatic sources. */
export function useSetTitleLock(id: string) {
  const queryClient = useQueryClient()
  return useMutation({
    mutationFn: (locked: boolean) =>
      sendJson<{ title_locked: boolean }>(locked ? "PUT" : "DELETE", `/archives/${id}/title-lock`),
    onSuccess: () => {
      queryClient.invalidateQueries({ queryKey: ["archive", id] })
      queryClient.invalidateQueries({ queryKey: ["archives"] })
      queryClient.invalidateQueries({ queryKey: ["search"] })
    },
  })
}

export function useUpdateArchiveMetadata(id: string) {
  const queryClient = useQueryClient()
  return useMutation({
    mutationFn: (fields: {
      title?: string
      summary?: string
      tags?: string
      /** Which tags a person typed; omitted keeps the stored marks wherever the tag still exists. */
      manual_tags?: string
      /** `"1"`: the title was typed by a person, so changing it also locks it. */
      lock_title?: "1"
    }) => {
      const query = new URLSearchParams(
        Object.entries(fields).filter(([, v]) => v !== undefined) as [string, string][],
      )
      return sendJson("PUT", `/archives/${id}/metadata?${query}`)
    },
    onSuccess: () => {
      queryClient.invalidateQueries({ queryKey: ["archive", id] })
      queryClient.invalidateQueries({ queryKey: ["archives"] })
      queryClient.invalidateQueries({ queryKey: ["search"] })
    },
  })
}

/** Renames the archive file; `stem` is the basename without extension (extension is kept). */

/** Regenerates the archive's cover thumbnail from the given page. */
export function useSetArchiveThumbnail(id: string) {
  const queryClient = useQueryClient()
  return useMutation({
    mutationFn: (page: number) => sendJson("PUT", `/archives/${id}/thumbnail?page=${page}`),
    onSuccess: () => {
      queryClient.invalidateQueries({ queryKey: ["archive", id] })
      queryClient.invalidateQueries({ queryKey: ["archives"] })
      // Search results carry `cover_version`; the cards only ask for the new cover once they have it.
      queryClient.invalidateQueries({ queryKey: ["search"] })
    },
  })
}

/** Deletes the sidecar `.patch.zip` and clears the archive's `has_patch` flag. */
export interface ArchiveSplitSuggestionGroup {
  zip_name: string
  description: string
  source_dirs: string[]
  source_files: string[]
}

export interface ArchiveSplitSuggestion {
  archive_id: string
  suggestion_version: number
  created_at: number
  split_groups: ArchiveSplitSuggestionGroup[]
  warnings: string[]
}

export function useArchiveSplitSuggestion(id: string | null) {
  return useQuery({
    queryKey: ["archive-split-suggestion", id],
    // `running`: a split of this archive is under way on the server right now.
    queryFn: () =>
      fetchJson<{ suggestion: ArchiveSplitSuggestion | null; running?: boolean }>(`/archives/${id}/split-suggestion`),
    enabled: id !== null,
    retry: false,
  })
}

/** Within-archive duplicate page check; runs on demand (`enabled`), never cached across opens. */
/** `scan: false` reads earlier results only (never-scanned archives come back in `unchecked`). */
export function useDuplicatePages(id: string | null, enabled = true, scan = true) {
  return useQuery({
    queryKey: ["archive-duplicate-pages", id, scan],
    queryFn: () => {
      if (id === null) throw new Error("duplicate pages need an archive id")
      return fetchJson<ArchiveDuplicatePagesResponse>(
        `/archives/${encodeURIComponent(id)}/duplicate-pages${scan ? "" : "?scan=false"}`,
      )
    },
    enabled: id !== null && enabled,
    staleTime: 0,
    retry: false,
    // Starting a scan swaps the key; the earlier answer stays on screen until it lands.
    placeholderData: (previous) => previous,
  })
}

/** Forgets the duplicate-page results and the "has duplicate pages" mark of an archive or
 * Tankoubon; nothing is rescanned until asked. */
export function useClearDuplicatePages() {
  const queryClient = useQueryClient()
  return useMutation({
    mutationFn: (id: string) => sendJson("DELETE", `/archives/${encodeURIComponent(id)}/duplicate-pages`),
    onSuccess: () => {
      void queryClient.invalidateQueries({ queryKey: ["archive-duplicate-pages"] })
      void queryClient.invalidateQueries({ queryKey: ["archive"] })
      void queryClient.invalidateQueries({ predicate: (query) => query.queryKey[0] === "search" })
    },
  })
}

/** Deletes the selected duplicate pages from one archive and overwrites it with a rewritten copy
 * that carries the old record's metadata and marks over. */
export function useDeleteDuplicatePages() {
  const queryClient = useQueryClient()
  return useMutation({
    mutationFn: (params: { archiveId: string; pages: number[] }) =>
      sendJson<DeleteDuplicatePagesResponse>(
        "POST",
        `/archives/${encodeURIComponent(params.archiveId)}/duplicate-pages/delete`,
        { pages: params.pages },
      ),
    onSuccess: () => {
      // The reader owns switching the open archive/tankoubon to `result.archive_id` and
      // invalidating its own active queries; only invalidate library-wide data here so the old,
      // now-deleted archive's active queries are not refetched before the switch.
      void queryClient.invalidateQueries({ queryKey: ["archive-duplicate-pages"] })
      void queryClient.invalidateQueries({ queryKey: ["archives"] })
      void queryClient.invalidateQueries({ queryKey: ["search"] })
      void queryClient.invalidateQueries({ queryKey: ["filter-counts"] })
      void queryClient.invalidateQueries({ queryKey: ["stats"] })
      void queryClient.invalidateQueries({ queryKey: ["tankoubons"] })
      void queryClient.invalidateQueries({ queryKey: ["tankoubon"] })
      void queryClient.invalidateQueries({ queryKey: ["activity"] })
    },
  })
}

/** Starts the server-side batch that deletes duplicate pages from several member archives of a
 * Tankoubon (or one archive) and reports progress over `/archives/{id}/duplicate-pages/delete-batch/stream`.
 * The POST only acknowledges the job; the job keeps running if this tab closes or reloads. */
export function useDeleteDuplicatePagesBatch() {
  return useMutation({
    mutationFn: (params: {
      id: string
      archives: { archive_id: string; pages: number[] }[]
    }) =>
      sendJson<{ job_id: string; success: number }>(
        "POST",
        `/archives/${encodeURIComponent(params.id)}/duplicate-pages/delete-batch`,
        { archives: params.archives },
      ),
  })
}

export function useArchiveSplitTree(id: string | null) {
  return useQuery({
    queryKey: ["archive-split-tree", id],
    queryFn: () => fetchJson<ArchiveSplitTreeResponse>(`/archives/${id}/split-tree`),
    enabled: id !== null,
    retry: false,
    staleTime: 60_000,
  })
}

export function useAnalyzeArchiveSplit() {
  const queryClient = useQueryClient()
  return useMutation({
    mutationFn: (id: string) => sendJson<{ operation: string; success: number; suggestion: ArchiveSplitSuggestion | null }>(
      "POST",
      `/archives/${id}/split-suggestion`,
    ),
    onSuccess: (_data, id) => {
      queryClient.invalidateQueries({ queryKey: ["archive-split-suggestion", id] })
      queryClient.invalidateQueries({ queryKey: ["archive", id] })
      queryClient.invalidateQueries({ queryKey: ["archives"] })
      queryClient.invalidateQueries({ queryKey: ["tankoubon-full"] })
    },
  })
}

export function useExecuteArchiveSplit() {
  const queryClient = useQueryClient()
  return useMutation({
    mutationFn: ({
      id,
      deleteOriginal,
      createTankoubon,
      tags,
    }: {
      id: string
      deleteOriginal?: boolean
      createTankoubon?: boolean
      /** Every volume's tags in place of the source's; omitted, they inherit the source's. */
      tags?: string
    }) => {
      const params = new URLSearchParams()
      if (deleteOriginal !== undefined) params.set("delete_original", String(deleteOriginal))
      if (createTankoubon !== undefined) params.set("create_tankoubon", String(createTankoubon))
      const query = params.toString()
      return sendJson<{ job_id: string; success: number }>(
        "POST",
        `/archives/${id}/split/execute${query ? `?${query}` : ""}`,
        tags !== undefined ? { tags } : undefined,
      )
    },
    onSuccess: () => {
      queryClient.invalidateQueries({ queryKey: ["archives"] })
      queryClient.invalidateQueries({ queryKey: ["tankoubon-full"] })
      queryClient.invalidateQueries({ queryKey: ["archive-split-suggestion"] })
    },
  })
}

export function useDeletePatch(id: string) {
  const queryClient = useQueryClient()
  return useMutation({
    mutationFn: () => sendJson("DELETE", `/archives/${id}/patch`),
    onSuccess: () => {
      queryClient.invalidateQueries({ queryKey: ["archive", id] })
      queryClient.invalidateQueries({ queryKey: ["archive-pages", id] })
      queryClient.invalidateQueries({ queryKey: ["archives"] })
    },
  })
}

export function useAddTocEntry(id: string) {
  const queryClient = useQueryClient()
  return useMutation({
    mutationFn: ({ page, title }: { page: number; title: string }) =>
      sendJson("PUT", `/archives/${id}/toc?page=${page}&title=${encodeURIComponent(title)}`),
    onSuccess: () => {
      queryClient.invalidateQueries({ queryKey: ["archive", id] })
      queryClient.invalidateQueries({ queryKey: ["archives"] })
      // A chapter set while reading a tankoubon belongs to the member archive, but the open tank
      // view renders its merged ToC from /tankoubons/{id}/full.
      queryClient.invalidateQueries({ queryKey: ["tankoubon-full"] })
    },
  })
}

export function useRemoveTocEntry(id: string) {
  const queryClient = useQueryClient()
  return useMutation({
    mutationFn: (page: number) => sendJson("DELETE", `/archives/${id}/toc?page=${page}`),
    onSuccess: () => {
      queryClient.invalidateQueries({ queryKey: ["archive", id] })
      queryClient.invalidateQueries({ queryKey: ["archives"] })
      queryClient.invalidateQueries({ queryKey: ["tankoubon-full"] })
    },
  })
}

/** Unbound `useAddTocEntry` — archive id resolved from a Tankoubon-global page at call time. */
export function useAddTocEntryForId() {
  const queryClient = useQueryClient()
  return useMutation({
    mutationFn: ({ id, page, title }: { id: string; page: number; title: string }) =>
      sendJson("PUT", `/archives/${id}/toc?page=${page}&title=${encodeURIComponent(title)}`),
    onSuccess: (_data, { id }) => {
      queryClient.invalidateQueries({ queryKey: ["archive", id] })
      queryClient.invalidateQueries({ queryKey: ["archives"] })
      queryClient.invalidateQueries({ queryKey: ["tankoubon-full"] })
    },
  })
}

/** Unbound `useRemoveTocEntry` — archive id resolved at call time. */
export function useRemoveTocEntryForId() {
  const queryClient = useQueryClient()
  return useMutation({
    mutationFn: ({ id, page }: { id: string; page: number }) => sendJson("DELETE", `/archives/${id}/toc?page=${page}`),
    onSuccess: (_data, { id }) => {
      queryClient.invalidateQueries({ queryKey: ["archive", id] })
      queryClient.invalidateQueries({ queryKey: ["archives"] })
      queryClient.invalidateQueries({ queryKey: ["tankoubon-full"] })
    },
  })
}

export function useDeleteArchive() {
  const queryClient = useQueryClient()
  return useMutation({
    mutationFn: (id: string) => sendJson("DELETE", `/archives/${id}`),
    onSuccess: () => {
      queryClient.invalidateQueries({ queryKey: ["archives"] })
      // A deleted member drops out of its duplicate group card.
      queryClient.invalidateQueries({ queryKey: ["duplicates"] })
    },
  })
}

/** Batch delete in one request — session-only endpoint (token roles get 403). */
export function useBatchDeleteArchives() {
  const queryClient = useQueryClient()
  return useMutation({
    mutationFn: (ids: string[]) =>
      sendJson<BatchDeleteArchivesResponse>("DELETE", "/archives", { ids }),
    onSuccess: () => queryClient.invalidateQueries({ queryKey: ["archives"] }),
  })
}

export function useTankoubon(id: string) {
  return useQuery({
    queryKey: ["tankoubon", id],
    queryFn: () => fetchJson<TankoubonMetadata>(`/tankoubons/${id}`),
    enabled: id !== "",
  })
}

export function useCreateTankoubon() {
  const queryClient = useQueryClient()
  return useMutation({
    mutationFn: (name: string) => sendForm<{ tankoubon_id: string }>("PUT", "/tankoubons", { name }),
    onSuccess: () => queryClient.invalidateQueries({ queryKey: ["tankoubons"] }),
  })
}

export function useUpdateTankoubon(id: string) {
  const queryClient = useQueryClient()
  return useMutation({
    mutationFn: (body: {
      archives?: string[]
      metadata?: { name?: string; summary?: string; tags?: string; chapter_names?: { id: string; name: string }[] }
    }) => sendJson("PUT", `/tankoubons/${id}`, body),
    // Settled, not only succeeded: a caller may have written its change into the cache ahead of
    // the save (the rating), and a failure has to bring the stored value back.
    onSettled: () => {
      queryClient.invalidateQueries({ queryKey: ["tankoubon", id] })
      queryClient.invalidateQueries({ queryKey: ["tankoubon-full", id] })
      queryClient.invalidateQueries({ queryKey: ["tankoubons"] })
    },
  })
}

/** `mode: "recycle"` moves the whole Tankoubon (every member archive plus the grouping) into the
 *  recycle bin; the default `"dissolve"` only drops the grouping and keeps the archives. */
export function useDeleteTankoubon() {
  const queryClient = useQueryClient()
  return useMutation({
    mutationFn: (vars: string | { id: string; mode?: "dissolve" | "recycle" }) => {
      const id = typeof vars === "string" ? vars : vars.id
      const mode = typeof vars === "string" ? undefined : vars.mode
      const query = mode === "recycle" ? "?mode=recycle" : ""
      return sendJson("DELETE", `/tankoubons/${encodeURIComponent(id)}${query}`)
    },
    onSuccess: () => {
      void queryClient.invalidateQueries({ queryKey: ["tankoubons"] })
      void queryClient.invalidateQueries({ queryKey: ["recycle-bin"] })
      void queryClient.invalidateQueries({ queryKey: ["archives"] })
    },
  })
}

export function useAddToTankoubon(id: string) {
  const queryClient = useQueryClient()
  return useMutation({
    mutationFn: (archiveId: string) => sendJson("PUT", `/tankoubons/${id}/${archiveId}`),
    onSuccess: () => queryClient.invalidateQueries({ queryKey: ["tankoubon", id] }),
  })
}

/** Full member metadata incl. `pagecount` — for reading a Tankoubon as one concatenated book. */
export function useTankoubonFull(id: string | null) {
  return useQuery({
    queryKey: ["tankoubon-full", id],
    queryFn: () => fetchJson<TankoubonFullResponse>(`/tankoubons/${id}/full?page=-1`),
    enabled: id !== null,
  })
}

export interface TankoubonAiRenameResponse {
  suggestions: {
    tank_name: string
    chapters: { original_index: number; sorted_index: number; name: string }[]
    /** Every chapter name is a whole archive title, meant to be written back to the archives. */
    full_titles?: boolean
  }[]
  original_member_names: { id: string; title: string; index: number }[]
}

export function useLlmKeyStatus() {
  return useQuery({
    queryKey: ["llm-key-status"],
    queryFn: () => fetchJson<{ configured: boolean }>("/llm/key-status"),
    staleTime: 60_000,
  })
}

export function useAiRenameTankoubon() {
  return useMutation({
    mutationFn: (id: string) =>
      sendJson<TankoubonAiRenameResponse>("POST", `/tankoubons/${id}/ai/rename-suggestions`),
  })
}

export function useAiRenameChapter() {
  return useMutation({
    mutationFn: ({ tankId, archiveIndex }: { tankId: string; archiveIndex: number }) =>
      sendJson<{ name: string }>("POST", `/tankoubons/${tankId}/ai/rename-chapter`, { archive_index: archiveIndex }),
  })
}

/** Why two members were scored together (one pair of a suggestion). */
export interface PairEvidence {
  a: string
  b: string
  title: number
  tag: number
  tokens: number
  score: number
  creator_match: "same" | "different" | "unknown"
  shared_cosplayer: boolean
  shared_top_tags: string[]
  blocked_by?: "category" | "creator"
  similar: boolean
}

export type GroupReviewStatus = "reviewed" | "repaired" | "settled" | "fell_back" | "not_configured"

export interface GroupReviewVerdict {
  archive_id: string
  keep: boolean
  reason: string
}

/** The AI reviewer's judgment of one suggestion; it can only reject members, never add. */
export interface GroupReview {
  status: GroupReviewStatus
  verdicts?: GroupReviewVerdict[]
  reason?: string
  judged?: string[]
  prompt_version: string
}

export interface AiGroupSuggestion {
  /** Additional archives only — existing members are never repeated. */
  archive_ids: string[]
  /** Present when adding to an existing Tankoubon instead of creating a new one. */
  existing_tankoubon_id?: string
  suggestion_id: string
  evidence: PairEvidence[]
  /** Present only when known without a provider call (settled or cached). */
  review?: GroupReview
}

/** What the server currently knows about the whole-library grouping pass. The pass is a detached
 * run on the server, so this is a state rather than the result of one request: `running` carries
 * its phase and progress, `ready` means a cached answer is available. */
export type AiGroupSuggestionsState =
  | { status: "idle" }
  | {
      status: "running"
      run_id?: string
      phase?: string
      done?: number
      total?: number
      elapsed_secs?: number
      /** The graph-only result, present once the grouping scan has finished. */
      suggestions?: AiGroupSuggestion[]
    }
  | {
      status: "ready"
      suggestions: AiGroupSuggestion[]
      reviewed?: boolean
      computed_at?: number
      duration_ms?: number
    }
  | { status: "error"; code?: string; message?: string; run_id?: string }

const AI_GROUP_SUGGESTIONS_KEY = ["tankoubons", "ai-group-suggestions", "state"] as const

/** Starts (or joins) the grouping run and follows it over SSE.
 *
 * This used to be a `useMutation` POSTing to an endpoint that ran the whole pass inside the
 * request. On a large library that pass outlives Cloudflare's ~100s origin limit, so the browser
 * only ever got a 524 while the server discarded the work along with the dropped request — and
 * since the cache was written at the very end, every retry started from zero. The POST now only
 * starts or joins the run; the answer arrives as `full`/`status`/`partial`/`done` events, and a
 * dropped connection costs nothing because re-mounting re-subscribes to the same run. */
export function useAiGroupSuggestions() {
  const queryClient = useQueryClient()
  const query = useQuery({
    queryKey: AI_GROUP_SUGGESTIONS_KEY,
    // The stream is authoritative; this exists so a blocked EventSource still has a way in.
    queryFn: () => fetchJson<AiGroupSuggestionsState>("/tankoubons/ai-group-suggestions/result"),
    enabled: false,
    staleTime: Infinity,
    gcTime: Infinity,
    retry: false,
  })

  useEffect(() => {
    const set = (state: AiGroupSuggestionsState) =>
      queryClient.setQueryData<AiGroupSuggestionsState>(AI_GROUP_SUGGESTIONS_KEY, state)

    const source = new EventSource("/api/tankoubons/ai-group-suggestions/stream")
    const onEvent = (event: Event) => {
      const raw = (event as MessageEvent<string>).data
      // A native connection failure fires `error` with no data; EventSource reconnects by itself
      // and the server answers every (re)connect with a fresh `full`, so nothing to do here.
      if (!raw) return
      const data = JSON.parse(raw) as Record<string, unknown>
      switch (event.type) {
        case "full":
          set(data as unknown as AiGroupSuggestionsState)
          break
        case "status":
          set((data.status ?? {}) as AiGroupSuggestionsState)
          break
        case "partial":
        case "done":
          set({
            status: "ready",
            suggestions: (data.suggestions as AiGroupSuggestion[] | undefined) ?? [],
            reviewed: data.reviewed as boolean | undefined,
          })
          break
        case "error":
          set({
            status: "error",
            code: data.code as string | undefined,
            message: data.message as string | undefined,
            run_id: data.run_id as string | undefined,
          })
          break
        // `cancelled` needs no handling: it only happens when a newer run supersedes this one, and
        // that run's own `status`/`full` follows immediately.
      }
    }
    for (const name of ["full", "status", "partial", "done", "error", "cancelled"]) {
      source.addEventListener(name, onEvent)
    }
    return () => source.close()
  }, [queryClient])

  // One POST in flight at a time: development StrictMode runs mount effects twice, which would
  // otherwise start the same run twice and report the same failure twice. Cleared once settled, so
  // "recheck" always sends a fresh one.
  const startInFlight = useRef<Promise<AiGroupSuggestionsState> | null>(null)
  const start = useCallback(() => {
    startInFlight.current ??= sendJson<AiGroupSuggestionsState>(
      "POST",
      "/tankoubons/ai-group-suggestions/run",
    )
      .then((state) => {
        queryClient.setQueryData<AiGroupSuggestionsState>(AI_GROUP_SUGGESTIONS_KEY, state)
        return state
      })
      .finally(() => {
        startInFlight.current = null
      })
    return startInFlight.current
  }, [queryClient])

  return { state: query.data, start }
}

export interface IgnoredGroupSuggestion {
  archive_ids: string[]
  existing_tankoubon_id?: string
  ignored_at: number
}

/** Reviews one suggestion on demand. Cached forever per suggestion id: the server caches by
 * content too, so a re-ask only costs a round trip. A suggestion that already carries a review
 * skips the request. */
export function useGroupSuggestionReview(suggestion: AiGroupSuggestion | undefined, enabled: boolean) {
  return useQuery({
    queryKey: ["tankoubons", "ai-group-suggestions", "review", suggestion?.suggestion_id],
    queryFn: async () =>
      (
        await sendJson<{ suggestion_id: string; review: GroupReview }>(
          "POST",
          "/tankoubons/ai-group-suggestions/review",
          {
            archive_ids: suggestion?.archive_ids ?? [],
            existing_tankoubon_id: suggestion?.existing_tankoubon_id,
          },
        )
      ).review,
    enabled: enabled && !!suggestion && !suggestion.review,
    initialData: suggestion?.review,
    staleTime: Infinity,
    gcTime: Infinity,
    retry: false,
  })
}

/** Records the user's choices on a created suggestion as grouping labels. */
export function useRecordGroupLabels() {
  const queryClient = useQueryClient()
  return useMutation({
    mutationFn: (body: {
      archive_ids: string[]
      existing_tankoubon_id?: string
      kept: string[]
      unticked: string[]
      reviewer_rejected_kept: string[]
    }) => sendJson("POST", "/tankoubons/ai-group-suggestions/labels", body),
    onSuccess: () => queryClient.invalidateQueries({ queryKey: ["tankoubons", "ai-group-suggestions", "labels"] }),
  })
}

export interface GroupLabelCounts {
  positive: number
  negative: number
  disagreements: number
}

export function useGroupLabelCounts(enabled = true) {
  return useQuery({
    queryKey: ["tankoubons", "ai-group-suggestions", "labels"],
    queryFn: () => fetchJson<GroupLabelCounts>("/tankoubons/ai-group-suggestions/labels"),
    enabled,
  })
}

export function useDeleteGroupLabels() {
  const queryClient = useQueryClient()
  return useMutation({
    mutationFn: () => sendJson("DELETE", "/tankoubons/ai-group-suggestions/labels"),
    onSuccess: () => queryClient.invalidateQueries({ queryKey: ["tankoubons", "ai-group-suggestions", "labels"] }),
  })
}

/** Raw dismissed-suggestion entries; titles resolved client-side. */
export function useIgnoredGroupSuggestions(enabled: boolean) {
  return useQuery({
    queryKey: ["tankoubons", "ai-group-suggestions", "ignored"],
    queryFn: () => fetchJson<{ ignored: IgnoredGroupSuggestion[] }>("/tankoubons/ai-group-suggestions/ignored"),
    enabled,
  })
}

/** Dismisses one suggestion by exact archive-id-set match. */
export function useIgnoreGroupSuggestion() {
  const queryClient = useQueryClient()
  return useMutation({
    mutationFn: (body: { archive_ids: string[]; existing_tankoubon_id?: string }) =>
      sendJson("POST", "/tankoubons/ai-group-suggestions/ignore", body),
    onSuccess: () => queryClient.invalidateQueries({ queryKey: ["tankoubons", "ai-group-suggestions", "ignored"] }),
  })
}

/** Re-enables a previously-ignored suggestion. */
export function useUnignoreGroupSuggestion() {
  const queryClient = useQueryClient()
  return useMutation({
    mutationFn: (body: { archive_ids: string[]; existing_tankoubon_id?: string }) =>
      sendJson("DELETE", "/tankoubons/ai-group-suggestions/ignore", body),
    onSuccess: () => queryClient.invalidateQueries({ queryKey: ["tankoubons", "ai-group-suggestions", "ignored"] }),
  })
}

/** `page` is the global page number across all member archives, stored on the Tankoubon itself. */
export function useUpdateTankoubonProgress(id: string | null) {
  const queryClient = useQueryClient()
  return useMutation({
    mutationFn: (page: number) => sendJson("PUT", `/tankoubons/${id}/progress/${page}`),
    onSuccess: (_data, page) => {
      // Same reasoning as `useUpdateProgress`: a Tankoubon turn must not refetch its metadata.
      if (id !== null) {
        queryClient.setQueryData<TankoubonMetadata>(["tankoubon", id], (previous) =>
          previous === undefined ? previous : { ...previous, progress: page },
        )
        queryClient.setQueryData<TankoubonFullResponse>(["tankoubon-full", id], (previous) =>
          previous === undefined
            ? previous
            : { ...previous, result: { ...previous.result, progress: page } },
        )
      }
    },
  })
}

/** Sets a Tankoubon's cover from a member-archive page, by *global* page number. */
export function useSetTankoubonThumbnail(id: string) {
  const queryClient = useQueryClient()
  return useMutation({
    mutationFn: (page: number) => sendJson("PUT", `/tankoubons/${id}/thumbnail?page=${page}`),
    onSuccess: () => {
      queryClient.invalidateQueries({ queryKey: ["tankoubon", id] })
      // Search results carry `cover_version`; the cards only ask for the new cover once they have it.
      queryClient.invalidateQueries({ queryKey: ["search"] })
    },
  })
}

export function useServerInfo() {
  return useQuery({
    queryKey: ["info"],
    queryFn: () => fetchJson<ServerInfo>("/info"),
  })
}

export interface UpdateCheckResult {
  latestVersion: string
  releaseUrl: string
  isUpstream: boolean
  upstreamPull: boolean
}

/** The raw `/api/version` payload, for the version dialog. `useUpdateCheck` below derives its
 * narrower view from this same query (same key *and* same `queryFn`, so the two share one request
 * and one cache entry): the dialog needs exactly the cases that hook collapses into `null` — up to
 * date, check disabled, GitHub unreachable — to be told apart. */
export function useVersionDetails() {
  return useQuery({
    queryKey: ["update-check"],
    queryFn: () => fetchJson<VersionCheckResponse>("/version"),
    staleTime: UPDATE_CHECK_STALE_TIME_MS,
    retry: false,
  })
}

/** Server-side version/update check (Zipline-style `/api/version`); resolves `null` when there is
 * nothing to advertise, mirroring the old client-side GitHub fetch behavior. */
export function useUpdateCheck() {
  return useQuery({
    queryKey: ["update-check"],
    queryFn: () => fetchJson<VersionCheckResponse>("/version"),
    staleTime: UPDATE_CHECK_STALE_TIME_MS,
    retry: false,
    select: (result): UpdateCheckResult | null => {
      if (!result.enabled || !result.data.latest || result.data.isLatest) return null
      return {
        latestVersion: result.data.latest.tag,
        releaseUrl: result.data.latest.url,
        isUpstream: result.data.isUpstream,
        upstreamPull: result.data.latest.commit?.pull ?? false,
      }
    },
  })
}

/**
 * Release notes for this browser's own upgrade, newest first, or `null` when there is nothing to
 * say.
 *
 * Costs nothing in the steady state: the running build is read off the already-fetched public
 * `useServerInfo`, and a request only goes out when the build this browser last saw differs from
 * it. That request is the whole of what this feature adds, and it happens once per upgrade per
 * browser.
 *
 * `null` covers every "nothing to show" case alike — a first visit, an unchanged build, a
 * deployment with `--disable-update-check` (the backend answers `enabled: false` and never calls
 * GitHub), GitHub unreachable, or genuinely no releases published in between.
 */
export function useReleaseNotes(enabled: boolean) {
  const info = useServerInfo()
  const running: BuildIdentity | null = info.data
    ? { version: info.data.version, sha: info.data.version_name ?? "" }
    : null

  /**
   * The upgrade window, resolved **once** as soon as the running build is known — not re-derived
   * on every query run.
   *
   * This is load-bearing rather than tidiness. Showing the notes moves the seen-build marker
   * forward, and the marker is what the window is derived from: re-deriving it on a routine
   * refetch (React Query does one on window focus) would answer "nothing to show" and the modal
   * would vanish under whoever was still reading it. Freezing the window here makes `queryFn`
   * idempotent, so a refetch reproduces exactly the same sections.
   *
   * Resolved during render, guarded on `undefined`, rather than from an effect — the same "adjust
   * state during render" pattern `SettingsPage`'s language sync already uses, which avoids both the
   * extra render pass an effect costs and the `set-state-in-effect` lint rule.
   */
  const [since, setSince] = useState<string | null | undefined>(undefined)
  if (since === undefined && running) {
    const seen = readSeenBuild()
    setSince(seen !== null && buildChanged(seen, running) ? sinceIdentity(seen) : null)
  }

  return useQuery({
    // Keyed by the frozen window, so a remount of the overlay that re-resolves to `null` (the
    // upgrade already acknowledged) gets its own cache entry rather than the previous sections.
    queryKey: ["release-notes", since ?? "none"],
    enabled: enabled && since !== undefined,
    retry: false,
    // A notice about an upgrade that already happened, not a live signal.
    staleTime: Infinity,
    queryFn: async (): Promise<ChangelogRelease[] | null> => {
      if (!running) return null
      if (!since) {
        // First visit, an unchanged build, or a build that cannot identify itself: remember where
        // we are so the *next* change has a "before" to compare against.
        writeSeenBuild(running)
        return null
      }
      const response = await fetchJson<VersionCheckResponse>(
        `/version?since=${encodeURIComponent(since)}`,
      )
      // An absent `changelog` means the backend could not reach GitHub, which is not the same as
      // "nothing was published in between": leave the marker alone so the next load asks again,
      // instead of silently spending this upgrade's one notice on a rate-limit error.
      if (!response.changelog) return null
      writeSeenBuild(running)
      return response.changelog.length > 0 ? response.changelog : null
    },
  })
}

export function useLogin() {
  const queryClient = useQueryClient()
  return useMutation({
    mutationFn: async (password: string) =>
      sendForm("POST", "/login", { password, ...(await collectClientReportedInfo()) }),
    // Refetch the single session source before the caller navigates. Without this, the
    // Login page could mount the library with the cached pre-login `logged_in:false` status and
    // bounce straight back; with it, the provider observes the new cookies first.
    onSuccess: async () => {
      // A guest-mode browser already populated identity-scoped caches with guest answers — notably
      // `["settings"]`, whose `theme` is the *guest* theme. Those stay fresh for their staleTime,
      // so the admin's own theme/settings were never fetched after logging in (the page kept the
      // guest theme until a reload). Dropping every identity-dependent result matches what logout
      // does; the session query is kept and invalidated below so guards still see it.
      queryClient.removeQueries({ predicate: (q) => q.queryKey[0] !== SESSION_QUERY_KEY[0] })
      await queryClient.invalidateQueries({ queryKey: SESSION_QUERY_KEY })
      // A browser that loaded the login page had no session, so the boot-time attempt found
      // capture disabled. This is what actually starts diagnostics for a fresh login.
      void startDiagnostics()
    },
  })
}

/** On top of the server-side session teardown, also clears local state that must not leak into
 * whatever session (a different admin login, or a guest) starts next on this browser: the
 * in-memory query cache (otherwise a page that doesn't remount — client-side `navigate`, not a
 * reload — keeps serving the outgoing session's cached `["settings"]`/etc. responses until each
 * query happens to refetch on its own), content-derived browsing state (last search, cross-archive
 * navigation). Deliberately leaves every
 * pure display-preference key alone (theme, sort order, reader layout, ...) — those aren't a
 * privacy or correctness concern, and wiping them would just make the next login worse for no
 * benefit. */
export function useLogout() {
  const queryClient = useQueryClient()
  return useMutation({
    mutationFn: async () => sendForm("POST", "/logout", { ...(await collectClientReportedInfo()) }),
    onSuccess: async () => {
      // Drop every identity-dependent cached result, but leave a deliberate logged-out session
      // status in place so route guards render the login page immediately instead of flashing the
      // outgoing admin chrome while the invalidated session query refetches.
      queryClient.removeQueries({ predicate: (q) => q.queryKey[0] !== SESSION_QUERY_KEY[0] })
      queryClient.setQueryData(SESSION_QUERY_KEY, {
        logged_in: false,
        using_default_password: false,
        guest_mode_enabled: false,
        first_run_wizard_available: false,
        first_run_wizard_pending: false,
      })
      await queryClient.invalidateQueries({ queryKey: SESSION_QUERY_KEY })
      clearSearchNavigationState()
      clearLastRefreshTimestamp()
      // The diagnostics device id is per login session, not per browser forever: a shared machine
      // must not hand the next admin the previous one's id.
      clearDiagnosticsDevice()
    },
  })
}

export function useChangePassword() {
  return useMutation({
    mutationFn: (password: string) => sendForm("POST", "/settings/password", { password }),
  })
}

// --- API token management (session-protected) ---

// ── Subscriptions (issue #55) ───────────────────────────────────────────────────────────────────

export function useSubscriptions() {
  return useQuery({
    queryKey: ["subscriptions"],
    queryFn: () =>
      fetchJson<{ subscriptions: Subscription[] }>("/subscriptions").then((r) => r.subscriptions),
  })
}

/** Only sources whose extension can actually discover appear here, each with the interval bounds it
 * declares — so the form can offer viable sources and show the bounds up front, rather than
 * teaching the user the rules through a rejection. */
export function useSubscriptionSources() {
  return useQuery({
    queryKey: ["subscription-sources"],
    queryFn: () =>
      fetchJson<{ sources: SubscriptionSource[] }>("/subscriptions/sources").then((r) => r.sources),
  })
}

export function useSubscriptionDetail(id: string | null) {
  return useQuery({
    queryKey: ["subscription", id],
    enabled: Boolean(id),
    queryFn: () =>
      fetchJson<{ subscription: Subscription; cycles: CheckCycle[] }>(
        `/subscriptions/${encodeURIComponent(id ?? "")}`,
      ),
  })
}

export function useCreateSubscription() {
  const queryClient = useQueryClient()
  return useMutation({
    mutationFn: (body: SubscriptionBody) =>
      sendJson<{ subscription: Subscription }>("POST", "/subscriptions", body),
    onSuccess: () => queryClient.invalidateQueries({ queryKey: ["subscriptions"] }),
  })
}

/** Natural-language condition generation. The backend owns the DSL→condition conversion, so this
 *  hook only transports the prompt and the source's available fields. */
export function useAiCondition() {
  return useMutation({
    mutationFn: (body: { prompt: string; fields: string[] }) =>
      sendJson<{ condition: Condition }>("POST", "/subscriptions/condition/ai", body),
  })
}

/** Parses pasted condition syntax through the same backend validator used for AI output. */
export function useParseCondition() {
  return useMutation({
    mutationFn: (body: { dsl: string; fields: string[] }) =>
      sendJson<{ condition: Condition }>("POST", "/subscriptions/condition/parse", body),
  })
}

export function useUpdateSubscription(id: string) {
  const queryClient = useQueryClient()
  return useMutation({
    mutationFn: (body: SubscriptionBody) =>
      sendJson<{ subscription: Subscription }>(
        "PUT",
        `/subscriptions/${encodeURIComponent(id)}`,
        body,
      ),
    onSuccess: () => {
      queryClient.invalidateQueries({ queryKey: ["subscriptions"] })
      queryClient.invalidateQueries({ queryKey: ["subscription", id] })
    },
  })
}

export function useDeleteSubscription() {
  const queryClient = useQueryClient()
  return useMutation({
    mutationFn: (id: string) =>
      sendJson<void>("DELETE", `/subscriptions/${encodeURIComponent(id)}`),
    onSuccess: () => queryClient.invalidateQueries({ queryKey: ["subscriptions"] }),
  })
}

/** `enable`/`disable` are the user's own switch; `resume` clears a pause the *system* applied, which
 * is why it is a separate action rather than another way to enable. */
export function useSetSubscriptionState() {
  const queryClient = useQueryClient()
  return useMutation({
    mutationFn: ({ id, action }: { id: string; action: "enable" | "disable" | "resume" }) =>
      sendJson<{ subscription: Subscription }>(
        "POST",
        `/subscriptions/${encodeURIComponent(id)}/${action}`,
      ),
    onSuccess: () => queryClient.invalidateQueries({ queryKey: ["subscriptions"] }),
  })
}

/** Previews what a check would catch, optionally against unsaved rules.
 *
 *  Works on a disabled subscription: tuning a rule is exactly when it is switched off. A mutation
 *  rather than a query because it contacts the source — it should run when asked, not on render. */
export function usePreviewSubscription() {
  return useMutation({
    // Without an id the draft is previewed on its own — which is the case when creating one, where
    // knowing what a rule catches matters most because nothing has been committed yet.
    mutationFn: ({ id, draft }: { id?: string; draft?: SubscriptionBody }) =>
      sendJson<SubscriptionPreview>(
        "POST",
        id ? `/subscriptions/${encodeURIComponent(id)}/preview` : "/subscriptions/preview",
        draft,
      ),
  })
}

/** Re-judges a listing already fetched, against changed conditions.
 *
 *  Only `criteria` shapes the request to the source, so a changed condition needs no new fetch. The
 *  judging still happens server-side: a second implementation of the condition tree in the browser
 *  would eventually disagree with the one that actually runs. */
export function useJudgePreview() {
  return useMutation({
    mutationFn: ({ subscription, listing }: { subscription: SubscriptionBody; listing: unknown }) =>
      sendJson<SubscriptionPreview>("POST", "/subscriptions/preview/judge", {
        subscription,
        listing,
      }),
  })
}

/** Runs a real check now instead of waiting for the schedule. The result lands in the history. */
export function useCheckSubscriptionNow() {
  const queryClient = useQueryClient()
  return useMutation({
    mutationFn: (id: string) =>
      sendJson<void>("POST", `/subscriptions/${encodeURIComponent(id)}/check`),
    onSuccess: (_d, id) => {
      queryClient.invalidateQueries({ queryKey: ["subscription", id] })
      queryClient.invalidateQueries({ queryKey: ["subscription-pending"] })
    },
  })
}

/** Makes a subscription reconsider works it already handled.
 *
 *  Being seen is otherwise permanent — correct for a work deliberately deleted, wrong for one deleted
 *  by mistake or for works rejected under a rule that has since been widened. */
/** The user's own "no" about a matched work: never downloaded by this subscription again, and only
 *  undoable on purpose (`useForgetSeen`). */
/** Live progress of subscription checks in flight, keyed by subscription id.
 *
 * The stream is only a display aid: the cycle record a finished check writes is the authority, so
 * a dropped connection (or a check started before this page opened) costs nothing.
 */
export function useSubscriptionCheckProgress() {
  const [progress, setProgress] = useState<Record<string, SubscriptionCheckProgress>>({})
  useEffect(() => {
    const source = new EventSource("/api/subscriptions/stream")
    source.addEventListener("progress", (e) => {
      const raw = (e as MessageEvent<string>).data
      if (!raw) return
      const data = JSON.parse(raw) as SubscriptionCheckProgress
      setProgress((old) => {
        const next = { ...old }
        // `done` removes the row rather than showing a finished counter; the history modal is
        // where a finished check is read.
        if (data.done) delete next[data.subscription_id]
        else next[data.subscription_id] = data
        return next
      })
    })
    // A native connection failure fires `error` with no data; EventSource reconnects by itself.
    return () => source.close()
  }, [])
  return progress
}

/** Puts skipped works back on the approval list, to be answered again. */
export function useUnskipSubscriptionSources() {
  const queryClient = useQueryClient()
  return useMutation({
    mutationFn: ({ id, sources, download = false }: { id: string; sources: string[]; download?: boolean }) =>
      sendJson<{ restored: number }>("POST", `/subscriptions/${encodeURIComponent(id)}/unskip`, {
        sources,
        download,
      }),
    onSuccess: () => {
      void queryClient.invalidateQueries({ queryKey: ["download-queue"] })
      void queryClient.invalidateQueries({ queryKey: ["subscription-pending"] })
      void queryClient.invalidateQueries({ queryKey: ["subscription-history"] })
    },
  })
}

export function useBlockSubscriptionSources() {
  const queryClient = useQueryClient()
  return useMutation({
    mutationFn: ({ id, sources }: { id: string; sources: string[] }) =>
      sendJson<{ blocked: number }>(
        "POST",
        `/subscriptions/${encodeURIComponent(id)}/block`,
        { sources },
      ),
    onSuccess: (_d, { id }) => {
      queryClient.invalidateQueries({ queryKey: ["subscription", id] })
      queryClient.invalidateQueries({ queryKey: ["subscription-blocked"] })
    },
  })
}

export function useForgetSeen() {
  const queryClient = useQueryClient()
  return useMutation({
    mutationFn: ({ id, sources, all }: { id: string; sources?: string[]; all?: boolean }) =>
      sendJson<{ forgotten: number | null }>(
        "POST",
        `/subscriptions/${encodeURIComponent(id)}/forget`,
        { sources: sources ?? [], all: all ?? false },
      ),
    onSuccess: (_d, { id }) => {
      queryClient.invalidateQueries({ queryKey: ["subscription", id] })
      queryClient.invalidateQueries({ queryKey: ["subscription-blocked"] })
    },
  })
}

/** Every subscription's recent candidates as one stream, newest first.
 *
 *  Separate from `useSubscriptionDetail`, which answers "what did this one rule do". The question
 *  usually being asked is the other one — what arrived lately, and why did something expected not. */
export function useSubscriptionHistory(limit = 300) {
  return useQuery({
    queryKey: ["subscription-history", limit],
    queryFn: () =>
      fetchJson<{ history: HistoryEntry[] }>(`/subscriptions/history?limit=${limit}`).then(
        (r) => r.history,
      ),
  })
}

/** One work the user has blocked, as `GET /subscriptions/blocked` reports it. */
export interface BlockedWork {
  subscription_id: string
  subscription_name: string
  source_url: string
  /** Epoch milliseconds, for ordering. */
  blocked_at: number
}

/** Everything the user has explicitly blocked, across every subscription, newest first.
 *
 *  Its own endpoint rather than a filter over the history: the history is a log of decisions that
 *  later cycles rewrite (a work queued and then catalogued reads `already_held` everywhere), while a
 *  block stays exactly as the user left it — which is what makes it worth listing and undoing. */
export function useBlockedWorks() {
  return useQuery({
    queryKey: ["subscription-blocked"],
    queryFn: () =>
      fetchJson<{ blocked: BlockedWork[] }>("/subscriptions/blocked").then((r) => r.blocked),
  })
}

export function usePendingApprovals() {
  return useQuery({
    queryKey: ["subscription-pending"],
    queryFn: () =>
      fetchJson<{ pending: PendingApproval[] }>("/subscriptions/pending").then((r) => r.pending),
  })
}

/** Approving puts the works in the normal download queue, so the Downloads page is where their
 *  progress is then followed — nothing further happens on the Subscriptions page. Takes a list
 *  because FR-007b requires approving individually *or* together; one item is a list of one. */
/** After switching a subscription to automatic download: the server checks it once more, then
 *  approves everything still waiting on it. Runs in the background; the queue shows the result. */
export function useApproveAllPending() {
  const queryClient = useQueryClient()
  return useMutation({
    mutationFn: (subscriptionId: string) =>
      sendJson<{ started: boolean }>("POST", `/subscriptions/${encodeURIComponent(subscriptionId)}/approve-pending`),
    onSuccess: () => {
      void queryClient.invalidateQueries({ queryKey: ["subscription-pending"] })
      void queryClient.invalidateQueries({ queryKey: ["download-queue"] })
    },
  })
}

/** Answered rows leave the approval list (and every count read from it) the moment the button is
 *  pressed, not as the server works through the batch. A row the server could not take comes back
 *  with the refetch that follows; a failed request puts the whole list back. */
function removePendingOptimistically(queryClient: ReturnType<typeof useQueryClient>) {
  return {
    onMutate: async (ids: string[]) => {
      await queryClient.cancelQueries({ queryKey: ["subscription-pending"] })
      const previous = queryClient.getQueryData<PendingApproval[]>(["subscription-pending"])
      const answered = new Set(ids)
      queryClient.setQueryData<PendingApproval[]>(["subscription-pending"], (list) =>
        list?.filter((p) => !answered.has(p.id)),
      )
      return { previous }
    },
    onError: (_error: unknown, _ids: string[], context: { previous?: PendingApproval[] } | undefined) => {
      if (context?.previous) queryClient.setQueryData(["subscription-pending"], context.previous)
    },
  }
}

export function useApprovePending() {
  const queryClient = useQueryClient()
  return useMutation({
    mutationFn: (ids: string[]) =>
      sendJson<{ approved: number; failures: { id: string; error: string }[] }>(
        "POST",
        "/subscriptions/pending/approve",
        { ids },
      ),
    ...removePendingOptimistically(queryClient),
    onSettled: () => {
      void queryClient.invalidateQueries({ queryKey: ["subscription-pending"] })
      void queryClient.invalidateQueries({ queryKey: ["download-queue"] })
    },
  })
}

/** Dismissing also marks the works seen, so the same question is not asked again on the next check. */
export function useDismissPending() {
  const queryClient = useQueryClient()
  return useMutation({
    mutationFn: (ids: string[]) =>
      sendJson<{ dismissed: number }>("POST", "/subscriptions/pending/dismiss", { ids }),
    ...removePendingOptimistically(queryClient),
    onSettled: () => queryClient.invalidateQueries({ queryKey: ["subscription-pending"] }),
  })
}

export function useReservations() {
  return useQuery({
    queryKey: ["reservations"],
    queryFn: () =>
      fetchJson<{ reservations: ReservationListItem[] }>("/reservations").then((r) => r.reservations),
  })
}

/** Subscription works that did not download: those that failed in the queue plus those that never
 *  reached it. One number, since to the reader both are "download failed". */
export function useSubscriptionFailedCount(): number {
  const reservations = useReservations()
  const queue = useDownloadQueue()
  const inQueue = (queue.data ?? []).filter((i) => i.subscription_id && i.state === "error").length
  return inQueue + (reservations.data?.length ?? 0)
}

/** Tries a work that never reached the download queue once more; on success it is queued. */
export function useRetryReservation() {
  const queryClient = useQueryClient()
  return useMutation({
    mutationFn: (id: string) =>
      sendJson<{ started: boolean; error?: string | null }>(
        "POST",
        `/reservations/${encodeURIComponent(id)}/retry`,
      ),
    onSettled: () => {
      void queryClient.invalidateQueries({ queryKey: ["reservations"] })
      void queryClient.invalidateQueries({ queryKey: ["download-queue"] })
      void queryClient.invalidateQueries({ queryKey: ["subscription-history"] })
    },
  })
}

export function useDiscardReservation() {
  const queryClient = useQueryClient()
  return useMutation({
    mutationFn: (id: string) =>
      sendJson<void>("POST", `/reservations/${encodeURIComponent(id)}/discard`),
    onSuccess: () => queryClient.invalidateQueries({ queryKey: ["reservations"] }),
  })
}

/** Per-feature model usage for the settings panel (`specs/014-ai-harness-hardening` US3). */
export function useLlmUsage(window: LlmUsageWindow) {
  return useQuery({
    queryKey: ["llm-usage", window],
    queryFn: () => fetchJson<LlmUsageResponse>(`/llm/usage?window=${window}`),
  })
}

export function useApiTokens() {
  return useQuery({
    queryKey: ["api-tokens"],
    queryFn: () => fetchJson<ApiToken[]>("/tokens"),
    // Every activity row reads it; with the default staleTime of 0 each newly mounted row refetched.
    staleTime: 60_000,
  })
}

/** The raw token is present in this one response only — show it to the user immediately.
 *  `expiresInSecs: undefined` issues a permanent token. */
export function useCreateApiToken() {
  const queryClient = useQueryClient()
  return useMutation({
    mutationFn: ({ name, role, expiresInSecs }: { name: string; role: TokenRole; expiresInSecs?: number }) =>
      sendJson<{ data: ApiTokenCreateResponse }>("POST", "/tokens", {
        name,
        role,
        expires_in_secs: expiresInSecs,
      }),
    onSuccess: () => queryClient.invalidateQueries({ queryKey: ["api-tokens"] }),
  })
}

export function useDeleteApiToken() {
  const queryClient = useQueryClient()
  return useMutation({
    mutationFn: (id: string) => sendJson("DELETE", `/tokens/${encodeURIComponent(id)}`),
    onSuccess: () => queryClient.invalidateQueries({ queryKey: ["api-tokens"] }),
  })
}

export function useRenameApiToken() {
  const queryClient = useQueryClient()
  return useMutation({
    mutationFn: ({ id, name }: { id: string; name: string }) =>
      sendJson<{ data: ApiToken }>("PATCH", `/tokens/${encodeURIComponent(id)}`, { name }),
    onSuccess: () => queryClient.invalidateQueries({ queryKey: ["api-tokens"] }),
  })
}

// --- LANraragi import rollback snapshots ---

export function useImportSnapshots() {
  return useQuery({
    queryKey: ["import-snapshots"],
    queryFn: () => fetchJson<ImportSnapshotMetadata[]>("/database/import-snapshots"),
  })
}

/** Completed-import count; the Backup page warns on a 2nd-or-later import. */
export function useImportLegacyCount() {
  return useQuery({
    queryKey: ["import-legacy-count"],
    queryFn: () => fetchJson<{ import_count: number }>("/database/import-legacy/count"),
  })
}

export function useDeleteImportSnapshot() {
  const queryClient = useQueryClient()
  return useMutation({
    mutationFn: (id: string) =>
      sendJson("DELETE", `/database/import-snapshots/${encodeURIComponent(id)}`),
    onSuccess: () => queryClient.invalidateQueries({ queryKey: ["import-snapshots"] }),
  })
}

export function useShinobuStatus() {
  return useQuery({
    queryKey: ["shinobu"],
    queryFn: () => fetchJson<ShinobuStatus>("/shinobu"),
    refetchInterval: POLL_INTERVAL_MS,
  })
}

export function useShinobuAction() {
  const queryClient = useQueryClient()
  return useMutation({
    mutationFn: (action: "stop" | "restart" | "rescan") => sendJson("POST", `/shinobu/${action}`),
    onSuccess: () => queryClient.invalidateQueries({ queryKey: ["shinobu"] }),
  })
}

export function useClearNewFlags() {
  return useMutation({
    mutationFn: () => sendJson("DELETE", "/database/isnew"),
  })
}

/** Clears one archive's "new" badge (fired on reader load, not on completion). */
export function useClearArchiveNew() {
  return useMutation({
    mutationFn: (id: string) => sendJson("DELETE", `/archives/${id}/isnew`),
  })
}

export function useRegenThumbnails() {
  return useMutation({
    mutationFn: (force: boolean) => sendJson("POST", `/regen_thumbs?force=${force}`),
  })
}

export function useDiscardSearchCache() {
  return useMutation({
    mutationFn: () => sendJson("DELETE", "/search/cache"),
  })
}

// --- Reader: stamps (page annotations) ---

export function useStampedPages(id: string | null) {
  return useQuery({
    queryKey: ["stamped-pages", id],
    queryFn: () => fetchJson<StampedPagesResponse>(`/archives/${id}/stamps`),
    enabled: id !== null,
  })
}

/** Parallel `useStampedPages` over a tankoubon's members; shares its query keys/cache. The
 * members' lists arrive in one request (`/tankoubons/{id}/stamped-pages`) written into each
 * member's entry, so the per-member queries only refetch a member invalidated on its own. Caller
 * converts local page numbers to Tankoubon-global numbering. */
export function useStampedPagesForArchives(tankId: string | null, ids: string[]) {
  const queryClient = useQueryClient()
  const batch = useQuery({
    queryKey: ["tankoubon-stamped-pages", tankId, ids.join(",")],
    queryFn: async () => {
      const result = await fetchJson<{ members: { id: string; result: string[] }[] }>(
        `/tankoubons/${tankId}/stamped-pages`,
      )
      for (const member of result.members) {
        queryClient.setQueryData<StampedPagesResponse>(["stamped-pages", member.id], { result: member.result })
      }
      return true
    },
    enabled: tankId !== null && ids.length > 0,
    staleTime: Infinity,
    retry: false,
  })
  // A failed batch (an older server) falls back to asking each member.
  const settled = batch.isSuccess || batch.isError
  return useQueries({
    queries: ids.map((id) => ({
      queryKey: ["stamped-pages", id],
      queryFn: () => fetchJson<StampedPagesResponse>(`/archives/${id}/stamps`),
      enabled: settled,
      staleTime: 5 * 60_000,
    })),
  })
}

/** `id` may be an archive id or `TANK_xxx`; the id decides which route the request takes. */
export function useStampsForPage(id: string | null, page: number) {
  return useQuery({
    queryKey: ["stamps", id, page],
    queryFn: () =>
      fetchJson<StampsByPageResponse>(
        id !== null && isTankoubonId(id)
          ? `/tankoubons/${id}/stamps/${page}`
          : `/archives/${id}/stamps/${page}`,
      ),
    enabled: id !== null && !isQuickViewId(id) && page > 0,
  })
}

export function useAddStamp(id: string) {
  const queryClient = useQueryClient()
  return useMutation({
    mutationFn: ({
      page,
      content,
      position,
      icon,
      rect,
    }: {
      page: number
      content: string
      position: string
      icon?: string
      rect?: string
    }) => {
      const params = new URLSearchParams({ content, position })
      if (icon) params.set("icon", icon)
      if (rect) params.set("rect", rect)
      const base = isTankoubonId(id) ? `/tankoubons/${id}/stamps` : `/archives/${id}/stamps`
      return sendJson<{ stamp_id: string }>("PUT", `${base}/${page}?${params.toString()}`)
    },
    onSuccess: (_data, { page }) => {
      queryClient.invalidateQueries({ queryKey: ["stamps", id, page] })
      queryClient.invalidateQueries({ queryKey: ["stamped-pages", id] })
      // Stamp adds can silently auto-bookmark the page server-side — keep bookmarks in sync.
      queryClient.invalidateQueries({ queryKey: ["bookmarks"] })
    },
  })
}

export function useUpdateStamp() {
  const queryClient = useQueryClient()
  return useMutation({
    mutationFn: ({
      stampId,
      content,
      position,
      icon,
      rect,
    }: {
      stampId: string
      content?: string
      position?: string
      icon?: string
      rect?: string
    }) => {
      const params = new URLSearchParams()
      if (content !== undefined) params.set("content", content)
      if (position !== undefined) params.set("position", position)
      if (icon !== undefined) params.set("icon", icon)
      if (rect !== undefined) params.set("rect", rect)
      return sendJson("PUT", `/stamps/${stampId}?${params.toString()}`)
    },
    onSuccess: () => queryClient.invalidateQueries({ queryKey: ["stamps"] }),
  })
}

export function useDeleteStamp() {
  const queryClient = useQueryClient()
  return useMutation({
    mutationFn: (stampId: string) => sendJson("DELETE", `/stamps/${stampId}`),
    onSuccess: () => {
      queryClient.invalidateQueries({ queryKey: ["stamps"] })
      queryClient.invalidateQueries({ queryKey: ["stamped-pages"] })
      // Deleting the last stamp can silently auto-remove the page's bookmark.
      queryClient.invalidateQueries({ queryKey: ["bookmarks"] })
    },
  })
}

// --- Reader: thumbnail generation trigger (completes synchronously; no job polling) ---

export function useGenerateThumbnails(id: string) {
  return useMutation({
    mutationFn: () => sendJson("POST", `/archives/${id}/files/thumbnails`),
  })
}

/** Unbound `useGenerateThumbnails` — for Tankoubon reads spanning N member archives. */
export function useGenerateThumbnailsForArchives() {
  return useMutation({
    mutationFn: (ids: string[]) =>
      Promise.all(ids.map((id) => sendJson("POST", `/archives/${id}/files/thumbnails`))),
  })
}

// --- Reader: random archive (not cached — every call must be fresh) ---
export async function fetchRandomArchiveId(): Promise<string | null> {
  const result = await fetchJson<RandomArchivesResponse>("/search/random?count=1")
  return result.data[0]?.arcid ?? null
}

// --- Reader: page-level bookmarks (all query keys share the "bookmarks" prefix) ---

/** This archive's bookmarked pages with resolved filenames. Always a real archive id. */
export function useBookmarksForArchive(archiveId: string | null) {
  return useQuery({
    queryKey: ["bookmarks", "archive", archiveId],
    queryFn: () => fetchJson<BookmarkedPageResponse[]>(`/archives/${archiveId}/bookmarks`),
    enabled: archiveId !== null,
  })
}

/** A Tankoubon's bookmarks merged across members, in global page numbering. */
export function useBookmarksForTankoubon(tankId: string | null) {
  return useQuery({
    queryKey: ["bookmarks", "tankoubon", tankId],
    queryFn: () => fetchJson<TankBookmarkedPageResponse[]>(`/tankoubons/${tankId}/bookmarks`),
    enabled: tankId !== null,
  })
}

/** Paginated `/bookmarks` listing; `sort`/`q` are in the query key. Caller must debounce `q` —
 * this hook does not. `enabled` lets guest-visible pages avoid fetching the admin-only aggregate
 * endpoint (the homepage carousel used to call it even for guests, which paired with the admin
 * nav shown during a slow login-status lookup to expose bookmarks to non-admin callers). */
export function useInfiniteBookmarks(sort: BookmarkSort, q?: string, enabled = true) {
  return useInfiniteQuery({
    queryKey: ["bookmarks", "page", sort, q ?? ""],
    queryFn: ({ pageParam }: { pageParam: string | undefined }) => {
      const params = new URLSearchParams({ sort })
      if (pageParam) params.set("cursor", pageParam)
      if (q) params.set("q", q)
      return fetchJson<BookmarksPageResponse>(`/bookmarks?${params.toString()}`)
    },
    initialPageParam: undefined as string | undefined,
    getNextPageParam: (last: BookmarksPageResponse) => last.next_cursor ?? undefined,
    enabled,
  })
}

/** `archiveId` may be an archive id or `TANK_xxx`; the id decides the route (Tankoubon-global
 * page is resolved to member+local page server-side). */
export function useAddBookmark() {
  const queryClient = useQueryClient()
  return useMutation({
    /** `quick` keeps only this page's bookmark (the server clears the rest first) — see the
     * route's own docs. Omitted, this is the ordinary many-bookmarks-per-archive write. */
    mutationFn: ({
      archiveId,
      page,
      quick = false,
    }: {
      archiveId: string
      page: number
      quick?: boolean
    }) => {
      const path = isTankoubonId(archiveId)
        ? `/tankoubons/${archiveId}/bookmarks/${page}`
        : `/archives/${archiveId}/bookmarks/${page}`
      return sendJson("POST", quick ? `${path}?quick=true` : path)
    },
    onSuccess: () => queryClient.invalidateQueries({ queryKey: ["bookmarks"] }),
  })
}

/** Same id-decides-the-route shape as `useAddBookmark`. */
export function useRemoveBookmark() {
  const queryClient = useQueryClient()
  return useMutation({
    mutationFn: ({
      archiveId,
      page,
      quick,
    }: {
      archiveId: string
      page: number
      quick?: boolean
    }) =>
      sendJson(
        "DELETE",
        `${
          isTankoubonId(archiveId)
            ? `/tankoubons/${archiveId}/bookmarks/${page}`
            : `/archives/${archiveId}/bookmarks/${page}`
        }${quick ? "?quick=true" : ""}`,
      ),
    onSuccess: () => queryClient.invalidateQueries({ queryKey: ["bookmarks"] }),
  })
}

/** Sets a bookmark's name; `null` or empty/whitespace clears it. */
export function useSetBookmarkName() {
  const queryClient = useQueryClient()
  return useMutation({
    mutationFn: ({
      archiveId,
      page,
      name,
      quick,
    }: {
      archiveId: string
      page: number
      name: string | null
      quick?: boolean
    }) =>
      sendJson(
        "PUT",
        `${
          isTankoubonId(archiveId)
            ? `/tankoubons/${archiveId}/bookmarks/${page}/name`
            : `/archives/${archiveId}/bookmarks/${page}/name`
        }${quick ? "?quick=true" : ""}`,
        { name },
      ),
    onSuccess: () => queryClient.invalidateQueries({ queryKey: ["bookmarks"] }),
  })
}

export function useCleanTempfolder() {
  return useMutation({
    mutationFn: () => sendJson("DELETE", "/tempfolder"),
  })
}

export function useCleanDatabase() {
  return useMutation({
    mutationFn: () => sendJson<{ deleted: number; unlinked: number }>("POST", "/database/clean"),
  })
}

/** Collapses duplicate tags across the whole library — idempotent, safe to run again any time. */
export function useTidyTags() {
  return useMutation({
    mutationFn: () =>
      sendJson<{ scanned: number; repaired: number }>("POST", "/database/tidy-tags"),
  })
}

/** 027: fills in the whole-file fingerprint of archives catalogued before it was recorded. */
export function useBlake3Backfill() {
  const queryClient = useQueryClient()
  return useMutation({
    mutationFn: () =>
      sendJson<{ job: string; already_running?: boolean }>("POST", "/database/blake3-backfill"),
    // The settings page only offers Stop while the job shows up as running, so the row has to see
    // the new job without waiting for the next poll.
    onSuccess: () => queryClient.invalidateQueries({ queryKey: ["jobs"] }),
  })
}

export function useStopBlake3Backfill() {
  const queryClient = useQueryClient()
  return useMutation({
    mutationFn: () => sendJson<{ stopped: boolean }>("DELETE", "/database/blake3-backfill"),
    // Cancellation lands at the end of the current batch, so the job stays active a little longer
    // and the row keeps its Stop control until it actually ends — which is what we want.
    onSuccess: () => queryClient.invalidateQueries({ queryKey: ["jobs"] }),
  })
}

/**
 * 031: start/stop the page fingerprint backfill. Same shape and same Jobs-page refresh as the
 * BLAKE3 backfill above.
 */
export function useFingerprintBackfill() {
  const path = "/database/fingerprint-backfill"
  const queryClient = useQueryClient()
  const refresh = () => queryClient.invalidateQueries({ queryKey: ["jobs"] })
  const start = useMutation({
    mutationFn: () => sendJson<{ job: string; already_running?: boolean }>("POST", path),
    onSuccess: refresh,
  })
  const stop = useMutation({
    mutationFn: () => sendJson<{ stopped: boolean }>("DELETE", path),
    onSuccess: refresh,
  })
  return { start, stop }
}

/** #292: the damaged-archive scan and its findings. Polled while a scan runs. */
export function useIntegrityScan(enabled = true) {
  return useQuery({
    queryKey: ["integrity-scan"],
    queryFn: () => fetchJson<IntegrityScanStatus>("/database/integrity-scan"),
    enabled,
    refetchInterval: (query) => (query.state.data?.running ? 2000 : false),
  })
}

export function useStartIntegrityScan() {
  const queryClient = useQueryClient()
  return useMutation({
    mutationFn: () =>
      sendJson<{ job: string; already_running?: boolean }>("POST", "/database/integrity-scan"),
    onSuccess: () => queryClient.invalidateQueries({ queryKey: ["integrity-scan"] }),
  })
}

export function useStopIntegrityScan() {
  const queryClient = useQueryClient()
  return useMutation({
    mutationFn: () => sendJson<{ stopped: boolean }>("DELETE", "/database/integrity-scan"),
    onSuccess: () => queryClient.invalidateQueries({ queryKey: ["integrity-scan"] }),
  })
}

/** Checks one damaged archive again; clears its mark when the file opens now (#291). */
/** Moves a damaged archive to the recycle bin and queues its source for download again. */
export function useRedownloadDamagedArchive() {
  const queryClient = useQueryClient()
  return useMutation({
    mutationFn: (id: string) =>
      sendJson<{ url: string; plugin: string; queue_item: string; start_error: string | null }>(
        "POST",
        `/database/integrity-scan/archives/${encodeURIComponent(id)}/redownload`,
      ),
    onSuccess: () => {
      void queryClient.invalidateQueries({ queryKey: ["integrity-scan"] })
      void queryClient.invalidateQueries({ queryKey: ["archives"] })
    },
  })
}

export function useRecheckArchive() {
  const queryClient = useQueryClient()
  return useMutation({
    mutationFn: (id: string) =>
      sendJson<{ damaged: boolean; finding: IntegrityFinding | null }>(
        "POST",
        `/database/integrity-scan/archives/${encodeURIComponent(id)}`,
      ),
    onSuccess: () => {
      void queryClient.invalidateQueries({ queryKey: ["integrity-scan"] })
      void queryClient.invalidateQueries({ queryKey: ["archives"] })
    },
  })
}

export function useDropDatabase() {
  return useMutation({
    mutationFn: () => sendJson("POST", "/database/drop"),
  })
}

export interface DuplicateListParams {
  reason: DuplicateReason | "all"
  status: "pending" | "handled"
  q: string
  /** One group only, by key or by any member id (#525's deep links). */
  group?: string
}

/**
 * Groups a page at a time; the next page loads as the list scrolls to its end. The cursor is the
 * previous page's last group id, not a count, so a scan rewriting the table mid-scroll cannot make
 * the next request overlap or skip groups.
 */
export function useDuplicateGroups(params: DuplicateListParams) {
  return useInfiniteQuery({
    queryKey: ["duplicates", "groups", params],
    queryFn: ({ pageParam }) => {
      const search = new URLSearchParams({ status: params.status, limit: "30" })
      // A string is a cursor from the server; a number is the count fallback for a backend that
      // predates cursors, so a stale dev server still pages instead of stopping at 30 groups.
      if (typeof pageParam === "string") search.set("cursor", pageParam)
      else if (typeof pageParam === "number" && pageParam > 0) search.set("offset", String(pageParam))
      if (params.reason !== "all") search.set("reason", params.reason)
      if (params.q.trim()) search.set("q", params.q.trim())
      // #525: a group deep link, by key or by any member id; the server resolves it.
      if (params.group) search.set("group", params.group)
      return fetchJson<DuplicateGroupsResponse>(`/database/duplicates/groups?${search}`)
    },
    initialPageParam: null as string | number | null,
    getNextPageParam: (last, pages) => {
      if (last.next_cursor) return last.next_cursor
      const loaded = pages.reduce((n, page) => n + page.groups.length, 0)
      return loaded < last.total ? loaded : undefined
    },
    // A new filter keeps the cards on screen until its first page arrives.
    placeholderData: keepPreviousData,
  })
}

/** Which archives and Tankoubons sit in a duplicate group that still awaits a decision (#525):
 * one index instead of a request per card. Rebuilt server-side only when a scan or a decision
 * changes it, so it is fetched once per session. A failure means "no mark", never an error toast. */
export interface PendingDuplicates {
  revision: number
  by_archive: Record<string, string>
  by_tankoubon: Record<string, string[]>
  groups: Record<string, { members: string[]; reason: string }>
}

export function usePendingDuplicates(enabled = true) {
  return useQuery({
    queryKey: ["duplicates", "pending"],
    queryFn: () => fetchJson<PendingDuplicates>("/database/duplicates/pending"),
    staleTime: Infinity,
    retry: false,
    enabled,
  })
}

/** Shared by the pair view and the anchor-vs-each multi view, so either reuses the other's result. */
export function duplicateCompareQuery(a: string | null, b: string | null) {
  return {
    queryKey: ["duplicates", "compare", a, b],
    queryFn: () =>
      fetchJson<DuplicateCompare>(
        `/database/duplicates/compare?a=${encodeURIComponent(a ?? "")}&b=${encodeURIComponent(b ?? "")}`,
      ),
  }
}

export function useDuplicateCompare(a: string | null, b: string | null) {
  return useQuery({ ...duplicateCompareQuery(a, b), enabled: a !== null && b !== null })
}

/** How far a running comparison has fingerprinted each side; polled only while it runs. */
export function useDuplicateCompareProgress(a: string | null, b: string | null, running: boolean) {
  return useQuery({
    queryKey: ["duplicates", "compare-progress", a, b],
    queryFn: () =>
      fetchJson<{ progress: { a: { done: number; total: number }; b: { done: number; total: number } } | null }>(
        `/database/duplicates/compare/progress?a=${encodeURIComponent(a ?? "")}&b=${encodeURIComponent(b ?? "")}`,
      ),
    enabled: running && a !== null && b !== null,
    refetchInterval: running ? 700 : false,
  })
}

export function useSaveDuplicateDecisions() {
  const queryClient = useQueryClient()
  return useMutation({
    mutationFn: (body: {
      group_key: string
      decisions: Record<string, "keep" | "discard" | "undecided">
      not_duplicate_pairs?: [string, string][]
    }) => sendJson("POST", "/database/duplicates/decisions", body),
    onSuccess: () => {
      queryClient.invalidateQueries({ queryKey: ["duplicates"] })
    },
  })
}

export function useCreateDuplicatePatch() {
  const queryClient = useQueryClient()
  return useMutation({
    mutationFn: (body: { target: string; source: string; pages: DuplicatePatchPick[] }) =>
      sendJson<{ result: DuplicatePatchResult }>("POST", "/database/duplicates/patch", body),
    onSuccess: (_data, body) => {
      queryClient.invalidateQueries({ queryKey: ["duplicates"] })
      queryClient.invalidateQueries({ queryKey: ["archive-pages", body.target] })
    },
  })
}

export function useScanDuplicates() {
  return useMutation({
    mutationFn: ({ threshold, deep }: { threshold: number; deep: boolean }) =>
      sendJson<{ job: string }>(
        "POST",
        `/database/duplicates/scan?threshold=${threshold}&mode=${deep ? "deep" : "cover"}`,
      ),
  })
}

export function useStopDuplicateScan() {
  return useMutation({
    mutationFn: () => sendJson<{ stopped: boolean }>("DELETE", "/database/duplicates/scan"),
  })
}

export function useClearDuplicates() {
  const queryClient = useQueryClient()
  return useMutation({
    mutationFn: () => sendJson("DELETE", "/database/duplicates"),
    onSuccess: () => queryClient.invalidateQueries({ queryKey: ["duplicates"] }),
  })
}

export const LOG_CATEGORIES = ["general", "shinobu", "plugins", "redis", "http"] as const

export type LogCategory = (typeof LOG_CATEGORIES)[number]

export function useLogLines(category: LogCategory, lines = 100) {
  return useQuery({
    queryKey: ["logs", category, lines],
    queryFn: () => fetchText(`/logs/${category}?lines=${lines}`),
    refetchInterval: POLL_INTERVAL_MS,
  })
}

// --- Background Job Console (native /api/jobs endpoints) ---

function jobsRefetchInterval(query: { state: { data?: JobsResponse } }) {
  const jobs = query.state.data?.jobs ?? []
  const active = jobs.some((job) => job.state === "active")
  return active ? DOWNLOAD_QUEUE_POLL_INTERVAL_MS : POLL_INTERVAL_MS
}

export function useJobs() {
  return useQuery({
    queryKey: ["jobs"],
    queryFn: () => fetchJson<JobsResponse>("/jobs"),
    select: (data) => data.jobs as JobRecord[],
    refetchInterval: jobsRefetchInterval,
    refetchIntervalInBackground: true,
  })
}

/** Multi-select clear — one `DELETE /jobs/{id}` per id; reports succeeded/failed counts. */
export function useClearJobs() {
  const queryClient = useQueryClient()
  return useMutation({
    mutationFn: async (ids: string[]) => {
      let succeeded = 0
      let failed = 0
      await Promise.all(
        ids.map(async (id) => {
          try {
            await sendJson("DELETE", `/jobs/${encodeURIComponent(id)}`)
            succeeded += 1
          } catch {
            failed += 1
          }
        }),
      )
      return { succeeded, failed }
    },
    onSuccess: () => queryClient.invalidateQueries({ queryKey: ["jobs"] }),
  })
}

/** Always clears the full server-side finished+failed set, ignoring client-side filters. */
export function useClearFinishedJobs() {
  const queryClient = useQueryClient()
  return useMutation({
    mutationFn: () => sendJson<{ cleared: number }>("DELETE", "/jobs?state=finished"),
    onSuccess: () => queryClient.invalidateQueries({ queryKey: ["jobs"] }),
  })
}

// --- Upload page's persistent download queue (SSE-updated, not polled) ---

/** Partial set-if-present patch for an `update` delta (flat, unlike `add`'s whole `item`). */
interface DownloadQueueItemPatch {
  id: string
  state?: DownloadQueueItem["state"]
  job_id?: string | null
  archive_ids?: string[] | null
  title?: string | null
  metadata_preview?: Record<string, unknown> | null
  error?: DownloadQueueItem["error"]
}

/** The `delta` event payload — `kind` decides how the client folds it into the cached list. */
type DownloadQueueDelta =
  | ({ kind: "update" } & DownloadQueueItemPatch)
  | { kind: "add"; item: DownloadQueueItem }
  | { kind: "remove"; id: string }
  | {
      kind: "progress"
      id: string
      job_id: string
      downloaded_bytes: number
      total_bytes: number | null
    }
  /** A share import's figures and archive list; merged into its `["share-import", id]` query. */
  | { kind: "share_import"; id: string; import: { id: string } & Record<string, unknown> }

/** SSE byte progress, keyed by job ID. Must stay OUTSIDE the `["jobs"]` query cache: writing
 * progress into it bumps `dataUpdatedAt` and starves the real `/jobs` poll for the whole download. */
const jobProgressOverrides = new Map<string, { downloaded_bytes: number; total_bytes?: number }>()
/** One listener set per job: a progress event for job A must not re-render every other active row. */
const jobProgressListeners = new Map<string, Set<() => void>>()

function setJobProgressOverride(jobId: string, downloaded_bytes: number, total_bytes?: number) {
  jobProgressOverrides.set(jobId, { downloaded_bytes, total_bytes })
  const listeners = jobProgressListeners.get(jobId)
  if (listeners) for (const listener of listeners) listener()
}

function subscribeJobProgress(jobId: string | undefined, onStoreChange: () => void) {
  if (!jobId) return () => undefined
  let listeners = jobProgressListeners.get(jobId)
  if (!listeners) {
    listeners = new Set()
    jobProgressListeners.set(jobId, listeners)
  }
  listeners.add(onStoreChange)
  return () => {
    listeners.delete(onStoreChange)
    if (listeners.size === 0) jobProgressListeners.delete(jobId)
  }
}

/** Latest SSE-pushed progress for one job; merged over `useJobs()`'s polled values at call site. */
export function useJobProgressOverride(jobId: string | undefined) {
  const subscribe = useCallback(
    (onStoreChange: () => void) => subscribeJobProgress(jobId, onStoreChange),
    [jobId],
  )
  return useSyncExternalStore(subscribe, () => (jobId ? jobProgressOverrides.get(jobId) : undefined))
}

/** The server's queue order (`queue_order` in `download_queue.rs`). */
function byQueuePosition(a: DownloadQueueItem, b: DownloadQueueItem): number {
  return (
    (a.position ?? a.created_at) - (b.position ?? b.created_at) ||
    a.created_at - b.created_at ||
    (a.id < b.id ? -1 : a.id > b.id ? 1 : 0)
  )
}

export function useDownloadQueue() {
  const queryClient = useQueryClient()

  // One-shot snapshot; live updates arrive over the SSE stream below.
  const query = useQuery({
    queryKey: ["download-queue"],
    queryFn: () => fetchJson<DownloadQueueListResponse>("/download_queue"),
    // Sorted here rather than kept in order by each delta: a move arrives as a `position` update.
    select: (data) => [...data.items].sort(byQueuePosition),
  })

  useEffect(() => {
    const source = new EventSource("/api/download_queue/stream")
    // Bulk adds and state transitions arrive as many separate deltas. Applying each one directly
    // made a 300-URL paste re-render the whole queue 300 times; coalescing per frame paints once.
    type QueueMutation =
      | { kind: "update"; patch: Record<string, unknown> & { id: string } }
      | { kind: "add"; item: DownloadQueueItem }
      | { kind: "remove"; id: string }
    const pendingMutations: QueueMutation[] = []
    let mutationFrame: number | null = null
    const flushMutations = () => {
      mutationFrame = null
      if (pendingMutations.length === 0) return
      const mutations = pendingMutations.splice(0)
      queryClient.setQueryData(["download-queue"], (old: DownloadQueueListResponse | undefined) => {
        if (!old) return old
        let items = old.items
        for (const mutation of mutations) {
          switch (mutation.kind) {
            case "update":
              items = items.map((it) => (it.id === mutation.patch.id ? { ...it, ...mutation.patch } : it))
              break
            case "add":
              items = items.some((it) => it.id === mutation.item.id)
                ? items.map((it) => (it.id === mutation.item.id ? mutation.item : it))
                : [...items, mutation.item]
              break
            case "remove":
              items = items.filter((it) => it.id !== mutation.id)
              break
          }
        }
        return { ...old, items }
      })
    }
    const scheduleMutations = () => {
      if (mutationFrame === null) mutationFrame = requestAnimationFrame(flushMutations)
    }
    const pendingProgress = new Map<string, { downloaded_bytes: number; total_bytes?: number }>()
    let progressFrame: number | null = null
    const flushProgress = () => {
      progressFrame = null
      for (const [jobId, progress] of pendingProgress) {
        setJobProgressOverride(jobId, progress.downloaded_bytes, progress.total_bytes)
      }
      pendingProgress.clear()
    }
    const cancelFrames = () => {
      if (mutationFrame !== null) cancelAnimationFrame(mutationFrame)
      if (progressFrame !== null) cancelAnimationFrame(progressFrame)
      mutationFrame = null
      progressFrame = null
    }
    source.addEventListener("full", (e) => {
      const data = JSON.parse((e as MessageEvent<string>).data) as {
        type: "full"
        items: DownloadQueueItem[]
      }
      if (data.type !== "full") return
      pendingMutations.length = 0
      cancelFrames()
      queryClient.setQueryData(["download-queue"], (old: DownloadQueueListResponse | undefined) => ({
        ...(old ?? { recordsTotal: 0, recordsFiltered: 0 }),
        items: data.items,
      }))
    })
    source.addEventListener("delta", (e) => {
      const data = JSON.parse((e as MessageEvent<string>).data) as {
        type: "delta"
      } & DownloadQueueDelta
      if (data.type !== "delta") return
      if (data.kind === "progress") {
        pendingProgress.set(data.job_id, {
          downloaded_bytes: data.downloaded_bytes,
          total_bytes: data.total_bytes ?? undefined,
        })
        if (progressFrame === null) progressFrame = requestAnimationFrame(flushProgress)
        return
      }
      if (data.kind === "share_import") {
        // Merged, not replaced: the stream never carries the share code the detail query holds.
        queryClient.setQueryData(["share-import", data.import.id], (old: object | undefined) =>
          old ? { ...old, ...data.import } : old,
        )
        return
      }
      switch (data.kind) {
        case "update": {
          const { type: _type, kind: _kind, ...patch } = data
          pendingMutations.push({ kind: "update", patch })
          break
        }
        case "add":
          pendingMutations.push({ kind: "add", item: data.item })
          break
        case "remove":
          pendingMutations.push({ kind: "remove", id: data.id })
          break
      }
      scheduleMutations()
    })
    return () => {
      cancelFrames()
      source.close()
    }
  }, [queryClient])

  return query
}

/** Counters shown in Settings → background programs (files on record, archives, patches). */
export function useLibraryStatus() {
  return useQuery({
    queryKey: ["library-status"],
    queryFn: () => fetchJson<LibraryStatus>("/settings/library-status"),
    staleTime: 30_000,
  })
}

/** 038: what `POST /quickview` answers. */
export interface QuickViewSession {
  id: string
  title: string
  pagecount: number
  plugin: string
  url: string
}

const quickViewKey = (url: string) => ["quick-view-open", url] as const

/** The session behind a `/quickview/<url>` address; opened on first visit, after a reload or a
 *  server restart alike. */
export function useQuickViewSession(url: string | null) {
  return useQuery({
    queryKey: quickViewKey(url ?? ""),
    queryFn: () => sendJson<QuickViewSession>("POST", "/quickview", { url }),
    enabled: !!url,
    staleTime: Infinity,
    gcTime: 5 * 60_000,
    retry: false,
  })
}

export function useAddToQueue() {
  const queryClient = useQueryClient()
  return useMutation({
    mutationFn: (items: AddToQueueItem[]) =>
      sendJson<AddToQueueResponse>("POST", "/download_queue", { items }),
    onSuccess: () => queryClient.invalidateQueries({ queryKey: ["download-queue"] }),
  })
}

/** Whether the source site has a newer revision of these archives. Asked once per page of ids and
 *  kept for an hour, matching the server's own cache; archives with nothing to check are absent. */
export function useArchiveUpdates(ids: string[], enabled = true, withHistory = false) {
  const queryClient = useQueryClient()
  const unique = [...new Set(ids)].sort()
  return useQuery({
    queryKey: ["archive-updates", withHistory ? "history" : "plain", unique.join(",")],
    queryFn: () =>
      sendJson<{ updates: Record<string, ArchiveUpdate> }>("POST", "/archives/check_updates", {
        ids: unique,
        ...(withHistory ? { with_history: true } : {}),
      }).then((r) => {
        if (withHistory && Object.values(r.updates).every((u) => !u.history_pending && !u.members?.some((m) => m.history_pending))) {
          // The background chain walk may have filled the archive's version chain; the history
          // popover reads `archive-revisions`.
          void queryClient.invalidateQueries({ queryKey: ["archive-revisions"] })
        }
        return r.updates
      }),
    enabled: enabled && unique.length > 0,
    // An answer with nothing in it is kept only a minute: a server just started can answer empty
    // while its plugins are still loading, and an hour of that hid the overview's update line
    // until a reload.
    staleTime: (query) =>
      query.state.data && Object.keys(query.state.data).length === 0 ? 60 * 1000 : 60 * 60 * 1000,
    refetchInterval: withHistory
      ? (query) => {
          const updates = query.state.data
          if (!updates) return false
          const pending = Object.values(updates).some((u) => u.history_pending || u.members?.some((m) => m.history_pending))
          return pending ? 3000 : false
        }
      : false,
    retry: false,
  })
}

/** Queues the newest revision an {@link ArchiveUpdate} names and starts it; the download plugin's
 *  overwrite policy then decides what happens to the archive it replaces. */
export function useDownloadNewerRevision() {
  const queryClient = useQueryClient()
  return useMutation({
    mutationFn: async (update: ArchiveUpdate) => {
      if (!update.newest) throw new Error("no newer revision")
      const added = await sendJson<AddToQueueResponse>("POST", "/download_queue", {
        items: [{ url: update.newest.url, plugin_namespace: update.plugin, auto_fetch_metadata: true }],
      })
      const item = added.added[0]
      if (!item) throw new Error(added.rejected[0]?.reason ?? "rejected")
      await sendJson("POST", `/download_queue/${encodeURIComponent(item.id)}/start`)
      return item
    },
    onSettled: () => {
      queryClient.invalidateQueries({ queryKey: ["download-queue"] })
      queryClient.invalidateQueries({ queryKey: ["jobs"] })
    },
  })
}

export function useAutoUpdates() {
  return useQuery({
    queryKey: ["auto-updates"],
    queryFn: () => fetchJson<{ auto_updates: AutoUpdate[] }>("/auto-updates").then((r) => r.auto_updates),
  })
}

export function useRevisionDiff(id: string, enabled = true) {
  return useQuery({
    queryKey: ["revision-diff", id],
    queryFn: () =>
      fetchJson<{ diff: RevisionDiff | null }>(`/archives/${encodeURIComponent(id)}/revision-diff`).then(
        (r) => r.diff,
      ),
    enabled,
    staleTime: Infinity,
  })
}

export function useArchiveAutoUpdate(id: string, enabled = true) {
  return useQuery({
    queryKey: ["auto-update", id],
    queryFn: () =>
      fetchJson<{ auto_update: AutoUpdate | null }>(`/archives/${encodeURIComponent(id)}/auto-update`).then(
        (r) => r.auto_update,
      ),
    enabled,
  })
}

export function useSetAutoUpdate() {
  const queryClient = useQueryClient()
  return useMutation({
    mutationFn: ({ id, at, every_hours }: { id: string; at: string; every_hours: number }) =>
      sendJson<{ auto_update: AutoUpdate }>("PUT", `/archives/${encodeURIComponent(id)}/auto-update`, {
        at,
        every_hours,
      }),
    onSuccess: (_, { id }) => {
      queryClient.invalidateQueries({ queryKey: ["auto-update", id] })
      queryClient.invalidateQueries({ queryKey: ["auto-updates"] })
    },
  })
}

export function useDeleteAutoUpdate() {
  const queryClient = useQueryClient()
  return useMutation({
    mutationFn: (id: string) => sendJson("DELETE", `/archives/${encodeURIComponent(id)}/auto-update`),
    onSuccess: (_, id) => {
      queryClient.invalidateQueries({ queryKey: ["auto-update", id] })
      queryClient.invalidateQueries({ queryKey: ["auto-updates"] })
    },
  })
}

export function useUpdateQueueItem() {
  const queryClient = useQueryClient()
  return useMutation({
    mutationFn: ({ id, ...update }: UpdateQueueItemBody & { id: string }) =>
      sendJson<{ item: DownloadQueueItem }>("PATCH", `/download_queue/${encodeURIComponent(id)}`, update),
    onSuccess: () => queryClient.invalidateQueries({ queryKey: ["download-queue"] }),
  })
}

/** Manual metadata preview; the updated item arrives via SSE delta, so no invalidation here. */
export function useFetchQueueItemMetadata() {
  return useMutation({
    mutationFn: (id: string) =>
      sendJson<{ success: number; metadata_preview?: Record<string, unknown> }>(
        "POST",
        `/download_queue/${encodeURIComponent(id)}/fetch-metadata`,
      ),
  })
}

export function useDeleteQueueItem() {
  const queryClient = useQueryClient()
  return useMutation({
    mutationFn: (id: string) => sendJson("DELETE", `/download_queue/${encodeURIComponent(id)}`),
    onSuccess: () => queryClient.invalidateQueries({ queryKey: ["download-queue"] }),
  })
}

export function useStartQueueItem() {
  const queryClient = useQueryClient()
  return useMutation({
    mutationFn: (id: string) =>
      sendJson<{ job: string }>("POST", `/download_queue/${encodeURIComponent(id)}/start`),
    onSuccess: () => {
      queryClient.invalidateQueries({ queryKey: ["download-queue"] })
      queryClient.invalidateQueries({ queryKey: ["jobs"] })
    },
    // A refused start (source already imported, same source already downloading) still rewrites
    // the item into its blocked/error state server-side. Refetching here keeps the row honest
    // even when the SSE delta is missed or the server predates it — otherwise the click just
    // looks dead.
    onError: () => queryClient.invalidateQueries({ queryKey: ["download-queue"] }),
  })
}

/** "Download anyway" for a row stopped by the source-URL guard: marks the item forced (so
 * "clear completed" leaves it alone) and starts it in one request. */
export function useForceDownloadQueueItem() {
  const queryClient = useQueryClient()
  return useMutation({
    mutationFn: (id: string) =>
      sendJson<{ job: string }>("POST", `/download_queue/${encodeURIComponent(id)}/force`),
    onSuccess: () => {
      queryClient.invalidateQueries({ queryKey: ["download-queue"] })
      queryClient.invalidateQueries({ queryKey: ["jobs"] })
    },
    onError: () => queryClient.invalidateQueries({ queryKey: ["download-queue"] }),
  })
}

/** Re-runs cataloguing over the bytes a failed ingest kept on disk. */
export function useReingestQueueItem() {
  const queryClient = useQueryClient()
  return useMutation({
    mutationFn: (id: string) =>
      sendJson<{ archive_ids: string[] }>(
        "POST",
        `/download_queue/${encodeURIComponent(id)}/reingest`,
      ),
    onSuccess: () => {
      queryClient.invalidateQueries({ queryKey: ["download-queue"] })
      queryClient.invalidateQueries({ queryKey: ["jobs"] })
      queryClient.invalidateQueries({ queryKey: ["archives"] })
    },
    onError: () => queryClient.invalidateQueries({ queryKey: ["download-queue"] }),
  })
}

/** Answers the older-revision prompt (issue #107). `proceed: false` abandons the item
 * (`cancelled`); `proceed: true` records the decision and restarts the download. */
export function useConfirmOlderRevision() {
  const queryClient = useQueryClient()
  return useMutation({
    mutationFn: ({ id, proceed }: { id: string; proceed: boolean }) =>
      sendJson<{ proceeded: boolean; job?: string }>(
        "POST",
        `/download_queue/${encodeURIComponent(id)}/confirm-older`,
        { proceed },
      ),
    onSuccess: () => {
      queryClient.invalidateQueries({ queryKey: ["download-queue"] })
      queryClient.invalidateQueries({ queryKey: ["jobs"] })
    },
  })
}

/** 039: what a waiting row offers to choose from. */
export function useHandoffSelection(id: string | null) {
  return useQuery({
    queryKey: ["handoff-selection", id],
    queryFn: () => fetchJson<HandoffSelection>(`/download_queue/${encodeURIComponent(id ?? "")}/selection`),
    enabled: !!id,
    staleTime: 0,
  })
}

/** 039: hands off the chosen items of a waiting row. */
export function useSubmitHandoffSelection() {
  const queryClient = useQueryClient()
  return useMutation({
    mutationFn: ({
      id,
      choices,
      makeTankoubon,
    }: {
      id: string
      choices: { item: string; source: string }[]
      makeTankoubon: boolean
    }) =>
      sendJson<{ group: string; children: string[] }>(
        "POST",
        `/download_queue/${encodeURIComponent(id)}/selection`,
        { choices, make_tankoubon: makeTankoubon },
      ),
    onSettled: () => {
      queryClient.invalidateQueries({ queryKey: ["download-queue"] })
      queryClient.invalidateQueries({ queryKey: ["upload-folders"] })
    },
  })
}

/** 039: a login plugin's "Test" button, run against its saved settings. */
/** 039: a handed-off group head asked again (it then waits for a choice), or put back. */
export function usePickMoreHandoffItems() {
  const queryClient = useQueryClient()
  return useMutation({
    mutationFn: ({ id, cancel = false }: { id: string; cancel?: boolean }) =>
      sendJson<{ id: string }>(
        cancel ? "DELETE" : "POST",
        `/download_queue/${encodeURIComponent(id)}/selection/more`,
      ),
    onSuccess: () => queryClient.invalidateQueries({ queryKey: ["download-queue"] }),
  })
}

export function useTestLogin() {
  return useMutation({
    mutationFn: (namespace: string) =>
      sendJson<TestLoginResult>("POST", `/plugins/test-login?namespace=${encodeURIComponent(namespace)}`),
  })
}

export function useStopQueueItem() {
  const queryClient = useQueryClient()
  return useMutation({
    mutationFn: (id: string) =>
      sendJson("POST", `/download_queue/${encodeURIComponent(id)}/stop`),
    // Optimistic flip: cancellation is cooperative server-side, so waiting felt laggy.
    onMutate: async (id: string) => {
      await queryClient.cancelQueries({ queryKey: ["download-queue"] })
      const previous = queryClient.getQueryData<DownloadQueueListResponse>(["download-queue"])
      queryClient.setQueryData<DownloadQueueListResponse>(["download-queue"], (data) =>
        data
          ? {
              items: data.items.map((item) =>
                item.id === id ? { ...item, state: "cancelled" } : item,
              ),
            }
          : data,
      )
      return { previous }
    },
    onError: (_err, _id, context) => {
      if (context?.previous) queryClient.setQueryData(["download-queue"], context.previous)
    },
    onSuccess: () => {
      queryClient.invalidateQueries({ queryKey: ["download-queue"] })
      queryClient.invalidateQueries({ queryKey: ["jobs"] })
    },
  })
}

/** Pause an in-flight transfer (issue #88). Cooperative like Stop, so the optimistic flip keeps
 *  the row from looking stale until the server confirms; the partial file is kept for a resume. */
/** Sends a download still waiting for its plugin's slot to the back of that line. The row keeps
 *  its place in the list (that is its creation order); only the order jobs start in changes. */
/** Where `useReorderQueueItems` puts the rows: either end of their group, or next to `anchor`. */
export type QueueMove =
  | { to: "top" | "bottom" }
  | { to: "before" | "after"; anchor: string }

/** Moves rows within their plugin's group without changing their state. The new order arrives over
 *  the queue's stream; this only applies it early. */
export function useReorderQueueItems() {
  const queryClient = useQueryClient()
  return useMutation({
    mutationFn: ({ ids, move }: { ids: string[]; move: QueueMove }) =>
      sendJson<{ positions: Record<string, number> }>("POST", "/download_queue/reorder", { ids, ...move }),
    onSuccess: ({ positions }) => {
      queryClient.setQueryData<DownloadQueueListResponse>(["download-queue"], (data) =>
        data
          ? { ...data, items: data.items.map((it) => (it.id in positions ? { ...it, position: positions[it.id] } : it)) }
          : data,
      )
    },
  })
}

export function usePauseQueueItem() {
  const queryClient = useQueryClient()
  return useMutation({
    mutationFn: (id: string) =>
      sendJson("POST", `/download_queue/${encodeURIComponent(id)}/pause`),
    onMutate: async (id: string) => {
      await queryClient.cancelQueries({ queryKey: ["download-queue"] })
      const previous = queryClient.getQueryData<DownloadQueueListResponse>(["download-queue"])
      queryClient.setQueryData<DownloadQueueListResponse>(["download-queue"], (data) =>
        data
          ? {
              items: data.items.map((item) =>
                item.id === id ? { ...item, state: "paused" } : item,
              ),
            }
          : data,
      )
      return { previous }
    },
    onError: (_err, _id, context) => {
      if (context?.previous) queryClient.setQueryData(["download-queue"], context.previous)
    },
    onSuccess: () => {
      queryClient.invalidateQueries({ queryKey: ["download-queue"] })
      queryClient.invalidateQueries({ queryKey: ["jobs"] })
    },
  })
}

/** Packs several installed plugins' `.ts` files into one `.zip`. */
export function useExportPluginsBatch() {
  return useMutation({
    mutationFn: (namespaces: string[]) => sendJsonForBlob("POST", "/plugins/export-batch", { namespaces }),
  })
}

export function useStartSelectedQueue() {
  const queryClient = useQueryClient()
  return useMutation({
    mutationFn: (ids: string[]) => sendJson("POST", "/download_queue/start_selected", { ids }),
    onSuccess: () => {
      queryClient.invalidateQueries({ queryKey: ["download-queue"] })
      queryClient.invalidateQueries({ queryKey: ["jobs"] })
    },
  })
}

export function useClearCompletedQueue() {
  const queryClient = useQueryClient()
  return useMutation({
    mutationFn: () => sendJson<{ cleared: number }>("POST", "/download_queue/clear_completed"),
    onSuccess: () => queryClient.invalidateQueries({ queryKey: ["download-queue"] }),
  })
}

export function useDeleteSelectedQueue() {
  const queryClient = useQueryClient()
  return useMutation({
    mutationFn: (ids: string[]) =>
      sendJson<{ deleted: string[] }>("POST", "/download_queue/delete_selected", { ids }),
    onSuccess: () => queryClient.invalidateQueries({ queryKey: ["download-queue"] }),
  })
}

/** Cursor-paginated; `keepPreviousData` avoids a flash between pages. */
export function useActivity(filter: ActivityFilter) {
  return useQuery({
    queryKey: ["activity", filter],
    queryFn: () => {
      const params = new URLSearchParams()
      if (filter.cursor) params.set("cursor", filter.cursor)
      if (filter.limit != null) params.set("limit", String(filter.limit))
      if (filter.start_ts != null) params.set("start_ts", String(filter.start_ts))
      if (filter.end_ts != null) params.set("end_ts", String(filter.end_ts))
      if (filter.actors && filter.actors.length > 0) params.set("actor", filter.actors.join(","))
      if (filter.actionTypes && filter.actionTypes.length > 0) {
        params.set("action_type", filter.actionTypes.join(","))
      }
      if (filter.outcomes && filter.outcomes.length > 0) params.set("outcome", filter.outcomes.join(","))
      if (filter.targetKind && filter.targetId) {
        params.set("target_kind", filter.targetKind)
        params.set("target_id", filter.targetId)
      }
      const path = filter.archived ? "/activity/archived" : "/activity"
      return fetchJson<ActivityPage>(`${path}?${params.toString()}`)
    },
    placeholderData: keepPreviousData,
  })
}

export function useActivityFacets() {
  return useQuery({
    queryKey: ["activity-facets"],
    queryFn: () => fetchJson<ActivityFacets>("/activity/facets"),
  })
}

export function useDeleteActivityEntry() {
  const queryClient = useQueryClient()
  return useMutation({
    mutationFn: (id: string) => sendJson("DELETE", `/activity/${encodeURIComponent(id)}`),
    onSuccess: () => {
      queryClient.invalidateQueries({ queryKey: ["activity"] })
      queryClient.invalidateQueries({ queryKey: ["activity-facets"] })
    },
  })
}

export function useBulkDeleteActivityEntries() {
  const queryClient = useQueryClient()
  return useMutation({
    mutationFn: (ids: string[]) =>
      sendJson<{ deleted_count: number }>("DELETE", "/activity", { ids }),
    onSuccess: () => {
      queryClient.invalidateQueries({ queryKey: ["activity"] })
      queryClient.invalidateQueries({ queryKey: ["activity-facets"] })
    },
  })
}

export function useActivityRetention() {
  return useQuery({
    queryKey: ["activity-retention"],
    queryFn: () => fetchJson<ActivityRetention>("/activity/retention"),
  })
}

export function useUpdateActivityRetention() {
  const queryClient = useQueryClient()
  return useMutation({
    mutationFn: (retentionSecs: number | null) =>
      sendJson("PUT", "/activity/retention", { retention_secs: retentionSecs }),
    onSuccess: () => queryClient.invalidateQueries({ queryKey: ["activity-retention"] }),
  })
}

export function useHoverPageOrder() {
  return useQuery({
    queryKey: ["bookmark-hover-page-order"],
    queryFn: () => fetchJson<HoverPageOrderResponse>("/bookmarks/hover-page-order"),
  })
}

export function useSetHoverPageOrder() {
  const queryClient = useQueryClient()
  return useMutation({
    mutationFn: (order: string) => sendJson("PUT", "/bookmarks/hover-page-order", { order }),
    onSuccess: () => queryClient.invalidateQueries({ queryKey: ["bookmark-hover-page-order"] }),
  })
}

export function useOnlyMatchingBookmarks() {
  return useQuery({
    queryKey: ["bookmark-only-matching"],
    queryFn: () => fetchJson<OnlyMatchingBookmarksResponse>("/bookmarks/only-matching"),
  })
}

export function useSetOnlyMatchingBookmarks() {
  const queryClient = useQueryClient()
  return useMutation({
    mutationFn: (onlyMatching: boolean) =>
      sendJson("PUT", "/bookmarks/only-matching", { only_matching: onlyMatching }),
    onSuccess: () => queryClient.invalidateQueries({ queryKey: ["bookmark-only-matching"] }),
  })
}


// --- Active login-device management (session-only backend routes) ---

export function useSessions() {
  return useQuery({
    queryKey: ["sessions"],
    queryFn: () => fetchJson<LoginSession[]>("/sessions"),
  })
}

/** Rename one login device. The server stores a custom label separately, so the auto-generated
 *  name remains available as `auto_name`. */
export function useRenameSession() {
  const queryClient = useQueryClient()
  return useMutation({
    mutationFn: ({ familyId, name }: { familyId: string; name: string }) =>
      sendJson<{ data: LoginSession }>("PATCH", `/sessions/${encodeURIComponent(familyId)}`, { name }),
    onSuccess: () => queryClient.invalidateQueries({ queryKey: ["sessions"] }),
  })
}

/** Revoke one login device. When the target is the current browser, the server clears both auth
 *  cookies, so also invalidate login status to let the route guard take over. */
export function useRevokeSession() {
  const queryClient = useQueryClient()
  return useMutation({
    mutationFn: (familyId: string) =>
      sendJson<{ operation: string; success: number }>("DELETE", `/sessions/${encodeURIComponent(familyId)}`),
    onSuccess: () => {
      void queryClient.invalidateQueries({ queryKey: ["sessions"] })
      void queryClient.invalidateQueries({ queryKey: ["login-status"] })
    },
  })
}


/** Public bridge configuration — used by `AuthBridgeGate` before any session exists. */
export function useAuthConfig() {
  return useQuery({
    queryKey: ["auth-config"],
    queryFn: () => fetchJson<AuthBridgeConfig>("/auth/config"),
    staleTime: 60_000,
  })
}

// --- specs/019 recycle bin & safety password ---------------------------------------------

export function useRecycleBin() {
  return useQuery({
    queryKey: ["recycle-bin"],
    queryFn: () => fetchJson<RecycleBinView>("/recycle-bin"),
  })
}

function invalidateAfterBinChange(queryClient: ReturnType<typeof useQueryClient>) {
  void queryClient.invalidateQueries({ queryKey: ["recycle-bin"] })
  void queryClient.invalidateQueries({ queryKey: ["deletions"] })
  void queryClient.invalidateQueries({ queryKey: ["archives"] })
  void queryClient.invalidateQueries({ queryKey: ["backups"] })
  void queryClient.invalidateQueries({ queryKey: ["bookmarks"] })
  void queryClient.invalidateQueries({ queryKey: ["tankoubon"] })
  void queryClient.invalidateQueries({ queryKey: ["stats"] })
}

/** Restore one entry. The response reports where the file actually landed (the original path may
 *  have been taken or gone). */
export function useRestoreFromBin() {
  const queryClient = useQueryClient()
  return useMutation({
    mutationFn: (id: string) =>
      sendJson<RestoreResult>("POST", `/recycle-bin/${encodeURIComponent(id)}/restore`),
    onSuccess: () => invalidateAfterBinChange(queryClient),
  })
}

/** Fold an entry into the library's copy of the same file; `queueItemId` is the upload row that
 *  offered it. */
export function useMergeFromBin() {
  const queryClient = useQueryClient()
  return useMutation({
    mutationFn: ({ id, queueItemId }: { id: string; queueItemId?: string }) =>
      sendJson<{ summary: RecycleMergeSummary }>(
        "POST",
        `/recycle-bin/${encodeURIComponent(id)}/merge`,
        queueItemId ? { queue_item_id: queueItemId } : {},
      ),
    onSuccess: () => {
      invalidateAfterBinChange(queryClient)
      void queryClient.invalidateQueries({ queryKey: ["download-queue"] })
    },
  })
}

/** Decline an upload row's offer; the bin entry stays. */
export function useDismissBinMerge() {
  const queryClient = useQueryClient()
  return useMutation({
    mutationFn: ({ id, queueItemId }: { id: string; queueItemId: string }) =>
      sendJson("POST", `/recycle-bin/${encodeURIComponent(id)}/merge/dismiss`, { queue_item_id: queueItemId }),
    onSuccess: () => void queryClient.invalidateQueries({ queryKey: ["download-queue"] }),
  })
}

/** Permanently delete one entry — requires the four-digit safety password. */
export function usePurgeEntry() {
  const queryClient = useQueryClient()
  return useMutation({
    mutationFn: ({ id, safetyPassword }: { id: string; safetyPassword: string }) =>
      sendJson<{ operation: string; success: number }>(
        "DELETE",
        `/recycle-bin/${encodeURIComponent(id)}`,
        { safety_password: safetyPassword },
      ),
    onSuccess: () => invalidateAfterBinChange(queryClient),
  })
}

/** Empty the whole bin — one safety-password verification covers every entry. */
export function useEmptyBin() {
  const queryClient = useQueryClient()
  return useMutation({
    mutationFn: (safetyPassword: string) =>
      sendJson<EmptyBinResult>("DELETE", "/recycle-bin", { safety_password: safetyPassword }),
    onSuccess: () => invalidateAfterBinChange(queryClient),
  })
}

export function useSafetyPasswordStatus() {
  return useQuery({
    queryKey: ["safety-password"],
    queryFn: () => fetchJson<SafetyPasswordStatus>("/safety-password"),
  })
}

export function useSetSafetyPassword() {
  const queryClient = useQueryClient()
  return useMutation({
    mutationFn: (body: { current_password?: string; new_password: string }) =>
      sendJson<SafetyPasswordStatus>("POST", "/safety-password", body),
    onSuccess: (status) => {
      queryClient.setQueryData(["safety-password"], status)
      void queryClient.invalidateQueries({ queryKey: ["recycle-bin"] })
    },
  })
}

export function useResetSafetyPassword() {
  const queryClient = useQueryClient()
  return useMutation({
    mutationFn: (loginPassword: string) =>
      sendJson<SafetyPasswordStatus>("POST", "/safety-password/reset", {
        login_password: loginPassword,
      }),
    onSuccess: (status) => {
      queryClient.setQueryData(["safety-password"], status)
      void queryClient.invalidateQueries({ queryKey: ["recycle-bin"] })
    },
  })
}

// --- specs/028 deletion safety net: automatic snapshots + deletion journal -----------------

/** Everything a restore can have changed — a database restore can touch any of these. */
export function invalidateAfterDataRestore(queryClient: ReturnType<typeof useQueryClient>) {
  void queryClient.invalidateQueries({ queryKey: ["archives"] })
  void queryClient.invalidateQueries({ queryKey: ["backups"] })
  void queryClient.invalidateQueries({ queryKey: ["bookmarks"] })
  void queryClient.invalidateQueries({ queryKey: ["categories"] })
  void queryClient.invalidateQueries({ queryKey: ["deletions"] })
  void queryClient.invalidateQueries({ queryKey: ["recycle-bin"] })
  void queryClient.invalidateQueries({ queryKey: ["library-status"] })
  void queryClient.invalidateQueries({ queryKey: ["stats"] })
  void queryClient.invalidateQueries({ queryKey: ["tankoubon"] })
}

export function useBackups() {
  return useQuery({
    queryKey: ["backups"],
    queryFn: () => fetchJson<BackupsResponse>("/backups"),
  })
}

/** Validation + the next five fire instants for a candidate cron. A POST because the expression
 *  can be far too long for a query string, but it is a pure preview — safe to cache per expression. */
export function useCronPreview(cron: string | null) {
  return useQuery({
    queryKey: ["cron-preview", cron],
    queryFn: () => sendJson<CronPreviewResponse>("POST", "/backups/schedule/preview", { cron }),
    enabled: cron !== null && cron.trim() !== "",
    retry: false,
    staleTime: 30_000,
  })
}

/** Both create actions return a job id; progress arrives over SSE, and the list refreshes once the
 *  job reports `done` (the component does that, not the mutation). */
export function useCreateBackup() {
  return useMutation({
    mutationFn: () => sendJson<BackupJobResponse>("POST", "/backups"),
  })
}

/** The JSON half of the manual actions — `POST /api/backups` now takes a full RDB snapshot. */
export function useCreateExport() {
  return useMutation({
    mutationFn: () => sendJson<BackupJobResponse>("POST", "/backups/export"),
  })
}

/** One-shot status read, used only as the fallback when the SSE stream cannot be established. */
export function fetchBackupJob(jobId: string) {
  return fetchJson<BackupJobStatus>(`/backups/jobs/${encodeURIComponent(jobId)}`)
}

/** Live progress for one backup job over SSE — the same pattern as this file's other stream hooks
 *  (`useSubscriptionCheckProgress`): the `EventSource` lives in the effect, named events update
 *  state, and the effect's cleanup closes it. When the stream cannot be established at all, one
 *  `GET /api/backups/jobs/{id}` fills in the last known state and `live` turns false.
 *
 *  `onTerminal` fires from the event/response callback (not from an effect), so callers can freeze
 *  their own result state without a state-in-effect round trip. */
const EMPTY_JOB_STATUS: BackupJobStatus = {
  state: "running",
  percent: 0,
  bytes_written: 0,
  bytes_expected: 0,
  started_at: null,
  finished_at: null,
  error: null,
  entry: null,
}

export function useBackupJobProgress(
  jobId: string | null,
  onTerminal?: (status: BackupJobStatus) => void,
) {
  const [stream, setStream] = useState<{
    jobId: string
    status: BackupJobStatus
    live: boolean
  } | null>(null)
  const terminalRef = useRef(onTerminal)
  terminalRef.current = onTerminal

  useEffect(() => {
    if (!jobId) return
    // Catch-up read on (re)connect: a panel switch closes the stream, and the job may have finished
    // while it was hidden. Cheap, and skipped whenever a stream status already exists.
    void fetchBackupJob(jobId)
      .then((status) => {
        setStream((old) => (old && old.jobId === jobId ? old : { jobId, status, live: true }))
        if (status.state === "done" || status.state === "failed") terminalRef.current?.(status)
      })
      .catch(() => undefined)
    const source = new EventSource(`/api/backups/jobs/${encodeURIComponent(jobId)}/events`)
    const onEvent = (event: Event) => {
      const raw = (event as MessageEvent<string>).data
      // A native connection failure fires `error` with no data; `onerror` below handles that.
      if (!raw) return
      const data = JSON.parse(raw) as Partial<BackupJobStatus>
      const next: BackupJobStatus = {
        state:
          event.type === "done"
            ? "done"
            : event.type === "error"
              ? "failed"
              : (data.state ?? "running"),
        percent: data.percent ?? 0,
        bytes_written: data.bytes_written ?? 0,
        bytes_expected: data.bytes_expected ?? 0,
        started_at: data.started_at ?? null,
        finished_at: data.finished_at ?? null,
        error: data.error ?? null,
        entry: data.entry ?? null,
      }
      setStream({ jobId, status: next, live: true })
      if (event.type === "done" || event.type === "error") {
        source.close()
        terminalRef.current?.(next)
      }
    }
    for (const name of ["progress", "done", "error"]) source.addEventListener(name, onEvent)
    source.onerror = () => {
      // `CONNECTING` means the browser is retrying by itself; only a closed stream falls back.
      if (source.readyState !== EventSource.CLOSED) return
      setStream((old) =>
        old && old.jobId === jobId ? { ...old, live: false } : { jobId, status: EMPTY_JOB_STATUS, live: false },
      )
      void fetchBackupJob(jobId)
        .then((status) => {
          setStream({ jobId, status, live: false })
          if (status.state === "done" || status.state === "failed") terminalRef.current?.(status)
        })
        .catch(() => undefined)
    }
    return () => source.close()
  }, [jobId])

  const current = stream && stream.jobId === jobId ? stream : null
  return { status: current?.status ?? null, live: current?.live ?? true }
}

/** Whole-database restore from one export; the server takes a `pre-restore` export first. */
export function useRestoreBackup() {
  const queryClient = useQueryClient()
  return useMutation({
    mutationFn: (name: string) =>
      sendJson<RestoreBackupResponse>("POST", `/backups/${encodeURIComponent(name)}/restore`),
    onSuccess: () => invalidateAfterDataRestore(queryClient),
  })
}

/** Remove one snapshot or export by name. The server refuses the newest usable one with a 409
 *  (`reason: "last_usable"`) — the guard that keeps at least one restorable file on disk. */
export function useDeleteBackup() {
  const queryClient = useQueryClient()
  return useMutation({
    mutationFn: (name: string) =>
      sendJson<DeleteBackupResponse>("DELETE", `/backups/${encodeURIComponent(name)}`),
    onSuccess: () => queryClient.invalidateQueries({ queryKey: ["backups"] }),
  })
}

/** Pin/unpin are both idempotent; a pinned file is skipped by the retention sweep. */
export function usePinBackup() {
  const queryClient = useQueryClient()
  return useMutation({
    mutationFn: (name: string) =>
      sendJson<PinBackupResponse>("POST", `/backups/${encodeURIComponent(name)}/pin`),
    onSuccess: () => queryClient.invalidateQueries({ queryKey: ["backups"] }),
  })
}

export function useUnpinBackup() {
  const queryClient = useQueryClient()
  return useMutation({
    mutationFn: (name: string) =>
      sendJson<PinBackupResponse>("DELETE", `/backups/${encodeURIComponent(name)}/pin`),
    onSuccess: () => queryClient.invalidateQueries({ queryKey: ["backups"] }),
  })
}

/** `PATCH /api/backups/{name}` — an alias lives beside the file, so the backup itself is untouched;
 *  `null` (or an empty string) clears it. Saving answers with the updated entry. */
export function useSetBackupNote() {
  const queryClient = useQueryClient()
  return useMutation({
    mutationFn: ({ name, note }: { name: string; note: string | null }) =>
      sendJson<BackupEntry>("PATCH", `/backups/${encodeURIComponent(name)}`, { note }),
    onSuccess: () => queryClient.invalidateQueries({ queryKey: ["backups"] }),
  })
}

export function useDeletions() {
  return useQuery({
    queryKey: ["deletions"],
    queryFn: () => fetchJson<DeletionsResponse>("/deletions"),
  })
}

export function useRestoreDeletion() {
  const queryClient = useQueryClient()
  return useMutation({
    mutationFn: (id: string) =>
      sendJson<RestoreDeletionResponse>("POST", `/deletions/${encodeURIComponent(id)}/restore`),
    onSuccess: () => invalidateAfterDataRestore(queryClient),
  })
}

/** Each entry is restored independently — one failure doesn't abort the rest. */
export function useRestoreAllDeletions() {
  const queryClient = useQueryClient()
  return useMutation({
    mutationFn: () => sendJson<RestoreAllDeletionsResponse>("POST", "/deletions/restore-all"),
    onSuccess: () => invalidateAfterDataRestore(queryClient),
  })
}

// 035: origins and reading statistics.

export function useArchiveOrigin(id: string | null) {
  return useQuery({
    queryKey: ["archive-origin", id],
    queryFn: () =>
      fetchJson<{
        origin: ArchiveOrigin | null
        refs?: { split_from_exists?: boolean; split_from_title?: string; subscription_exists?: boolean }
      }>(`/archives/${id}/origin`),
    enabled: id !== null,
  })
}

export function useTankoubonOrigins(id: string | null) {
  return useQuery({
    queryKey: ["tankoubon-origins", id],
    queryFn: () =>
      fetchJson<{ members: { id: string; title: string; origin: ArchiveOrigin | null }[] }>(
        `/tankoubons/${id}/origins`,
      ),
    enabled: id !== null,
  })
}

export function useArchiveStats(id: string, window: StatsWindow) {
  return useQuery({
    queryKey: ["archive-stats", id, window],
    // Switching the period keeps what is shown until the new figures arrive.
    placeholderData: (previous) => (previous?.id === id ? previous : undefined),
    queryFn: () =>
      fetchJson<ArchiveStats>(
        isTankoubonId(id) ? `/tankoubons/${id}/stats?window=${window}` : `/archives/${id}/stats?window=${window}`,
      ),
  })
}

export function useBatchStats(ids: string[], window: StatsWindow) {
  return useQuery({
    queryKey: ["batch-stats", ids, window],
    placeholderData: (previous) => previous,
    queryFn: () => sendJson<BatchStats>("POST", "/stats/archives", { ids, window }),
    enabled: ids.length > 0,
  })
}

export function useExportStats() {
  return useMutation({
    mutationFn: (body: {
      ids: string[]
      window: StatsWindow
      format: "csv" | "xlsx"
      labels: Record<string, string>
    }) =>
      sendJsonForBlob("POST", "/stats/export", body),
  })
}

export function useClearGuestStats() {
  const queryClient = useQueryClient()
  return useMutation({
    mutationFn: () => sendJson<{ archives: number }>("DELETE", "/stats/guests"),
    onSuccess: () => {
      queryClient.invalidateQueries({ queryKey: ["archive-stats"] })
      queryClient.invalidateQueries({ queryKey: ["batch-stats"] })
    },
  })
}
