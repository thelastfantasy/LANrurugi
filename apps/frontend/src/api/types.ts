// Shapes match lanrurugi-api's JSON responses, mirroring legacy's openapi.yaml schemas.

import type { ReservationEntry as GeneratedReservationEntry } from "./generated/ReservationEntry"

/** One table-of-contents entry. */
export interface TocEntry {
  name: string
  page: number
  /** `true` for auto-generated archive-boundary markers in Tankoubon mode — not real ToC
   *  data, not editable or deletable. */
  synthetic?: boolean
  /** Page identity recorded when the entry was added, used to follow the chapter across a
   *  revision update. Read-only for the UI. */
  anchor?: { name: string; size?: number; sha1?: string; phash?: string }
}

export interface ArchiveMetadata {
  arcid: string
  title: string
  filename: string
  tags: string
  summary: string | null
  isnew: boolean
  extension: string
  progress: number
  /** The furthest page ever reached; absent on a Tankoubon row. "Read" and "finished" go by it,
   *  so re-reading a finished work from page one leaves it finished; `progress` is where to resume. */
  furthest_page?: number
  pagecount: number
  lastreadtime: number
  size: number
  toc: TocEntry[]
  /** Only present on a synthetic Tankoubon entry (`arcid` starting with `TANK_`); `null`
   * otherwise. */
  archive_count: number | null
  /** LANrurugi-only: the hand-typed tags, comma-separated — every other tag on the record is
   * plugin output (or scanner bookkeeping). `GET /archives/{id}/metadata` fills it, and so do
   * list/search entries (so a card's tooltip can mark them); a synthetic Tankoubon has no record
   * of its own, and an entry with no hand-typed tag leaves it out entirely. */
  manual_tags?: string
  /** Whether a sidecar `.patch.zip` exists; not present on a synthetic Tankoubon entry. */
  has_patch?: boolean
  has_duplicate_pages?: boolean
  /** LANrurugi-only: automatic sources (plugins, batch scraping, a download's or share's metadata)
   *  leave a locked title alone; a hand edit still changes it. Absent on a synthetic Tankoubon. */
  title_locked?: boolean
  /** LANrurugi-only: names the current cover file; `null` while there is none. See `coverUrl`. */
  cover_version?: string | null
  /** LANrurugi-only: whether an Archive split suggestion exists for this archive. */
  has_split_suggestion?: boolean
  /** 038: set only for a quick-view gallery (`QV…` id): where it came from. */
  quick_view?: { url: string; plugin: string }
  /** LANrurugi-only, present only when `true`: the file is known to be unreadable (#291). */
  damaged?: boolean
  /** Only on a Tankoubon row that matched because of its members rather than its own record
   *  (see the search engine's `fold_tanks`): which members matched, so the card can say why it is
   *  in a result set its own tags do not explain. */
  match_reason?: {
    kind: "members"
    members: {
      arcid: string
      /** The volume's own title, so a chapter name never appears alone. */
      title?: string
      /** The name the tankoubon gives this volume, when it has one. */
      chapter?: string | null
      /** `chapter` when set, else `title` — kept for callers that only want one label. */
      name: string
    }[]
  }
}

/** `DELETE /archives` — per-id outcome of a batch delete. */
export interface BatchDeleteResult {
  id: string
  success: boolean
  filename?: string
  error?: string
}

export interface BatchDeleteArchivesResponse {
  deleted: number
  total: number
  results: BatchDeleteResult[]
}

export interface CategoryMetadata {
  id: string
  name: string
  pinned: number
  /** Whether a guest visitor can see this category's archives (`0`/`1`), when guest mode is on. */
  visible_to_guest: number
  search: string | null
  archives: string[]
  /** Its place in the category bar's arranged order (`PUT /categories/order`); null until it has one. */
  order?: number | null
}

export interface TankoubonMetadata {
  id: string
  name: string
  summary: string
  tags: string
  archives: string[]
  progress: number
  chapter_names: { id: string; name: string }[]
}

export interface TankoubonListResponse {
  result: TankoubonMetadata[]
  total: number
  filtered: number
}

/** `GET /tankoubons/{id}/full` — like `TankoubonMetadata` plus `full_data`. `full_data.length`
 * can be `< archives.length` (stale entries dropped); match by `arcid`, not index. */
export interface TankoubonFullResponse {
  result: TankoubonMetadata & { full_data: ArchiveMetadata[] }
  total: number
  filtered: number
}

/** The memory tier image work runs in (`GET /settings` `memory_mode`, #332). */
export interface MemoryMode {
  effective: "normal" | "low"
  reason: "forced" | "small_budget" | "large_budget" | "unknown"
  budget_bytes: number | null
  budget_source: "container" | "machine" | null
  thumbnail_concurrency: number
  page_concurrency: number
}

export interface Settings {
  theme: string
  /** Theme shown to an unauthenticated `guest_visitor`, independent of the admin's own `theme`. */
  guest_theme: string
  language: string
  htmltitle: string
  excludednamespaces: string
  /** `source:` hosts treated as the same site, one equivalence group per line, members comma
   * separated (`host` or `*.domain`). Defaults to `e-hentai.org, exhentai.org`. */
  source_equivalences: string
  tagrules: string
  /** IANA timezone id (e.g. `"Asia/Tokyo"`) used to render date-tag values and build
   *  same-day search URLs. */
  timezone: string
  /** How long a "new" badge stays visible: `until_opened`, `until_finished`, or `3d`/`7d`/`10d`. */
  newbadgemode: string
  /** Whether a DeepSeek API key is configured; the real key is never sent to the frontend. */
  llm_api_key_set: boolean
  /** Reader recommendation-cache precision (`"low"`/`"medium"`/`"high"`); changing it triggers
   *  a full background rebuild. */
  recommendprecision: string
  /** Empty = the kernel's own routing; otherwise the interface plugin downloads are bound to. */
  plugin_bind_interface: string
  /** 022 US4: whether plugin egress is actually pinned (`failed` = the name is set but the shim or
   * the interface is missing on this host). */
  egress_binding?: { state: "unpinned" | "bound" | "failed"; interface: string | null }
  direct_download_url: string
  /** Interface names this host exposes, for the picker above. */
  interfaces: string[]
  /** Interface the kernel currently routes internet traffic through, when it reports one. */
  default_interface?: string | null
  /** JWT access-token lifetime in seconds; an expired request transparently refreshes. */
  access_token_lifetime_secs: number
  /** Days a finished download-queue entry is kept; `0` keeps them all. Swept hourly by the
   *  subscription scheduler. */
  download_queue_retention_days: number
  /** Days a work skipped from the approval list keeps its "skipped" label; `0` keeps it forever. */
  skipped_retention_days: number
  /** Size cap for one category's active log file, in megabytes: past this it rolls over. */
  logmaxfilemb: number
  /** Files kept per log category, including the one currently being written. */
  logmaxfiles: number
  /** How long a recycled archive stays recoverable; `0` keeps it forever. */
  recycle_retention_days: number
  /** Recycle-bin size cap in GiB; `0` means unlimited. */
  recycle_max_size_gb: number
  /** specs/028: the whole snapshot plan list as a JSON array string (an empty string means the
   *  plans were never configured). Written whole by the backups page; `/api/backups` reports the
   *  same list with the instants computed from each plan's cron. */
  snapshot_schedules?: string
  /** Full snapshot backups kept per schedule (1-365). */
  snapshot_full_keep?: number
  /** Absolute refresh-token lifetime in seconds — an optional hard cap anchored to the original
   *  login; silent refreshes never extend it. `0` means no cap at all, so a session lives as long
   *  as it is used at least once per `refresh_token_idle_lifetime_secs`. */
  refresh_token_lifetime_secs: number
  /** Sliding refresh-token idle window in seconds — each successful rotation renews this, but it
   *  is always capped by `refresh_token_lifetime_secs`. */
  refresh_token_idle_lifetime_secs: number
  /** Maximum simultaneously active login families. `0` means unlimited; a new login evicts the
   *  oldest-seen family when this cap would be exceeded. */
  max_login_devices: number
  /** Newline/comma-separated exact peer origins trusted for one-time login handoff, e.g.
   *  `https://a.com` and `https://b.com`. Loopback aliases are built in and need not be listed. */
  trusted_origins: string
  /** Automatically start the SSO bridge when a trusted peer has no local session. */
  sso_auto_redirect: boolean
  pagesize: number
  tempmaxsize: number
  sizethreshold: number
  readerquality: number
  webpquality: number
  enablecors: boolean
  localprogress: boolean
  authprogress: boolean
  /** Placing a stamp on a not-yet-bookmarked page also bookmarks it. */
  stampautobookmark: boolean
  /** Removing a page's last stamp also removes its bookmark (only while `stampautobookmark` is on). */
  stampautounbookmark: boolean
  /** Master switch for the native "Subfolders to Tankoubons" maintenance action. */
  subfolders_to_tankoubons: boolean
  /** Master switch for archive split suggestions; disabled in the UI without an LLM key. */
  archive_split_suggestions_enabled: boolean
  /** Whether a successful split deletes the original archive/record. */
  archive_split_delete_original_enabled: boolean
  /** 027: read every block copied into the library back past the cache and compare. */
  ingest_strict_verify?: boolean
  /** 035: record guests' reading statistics. */
  guest_read_stats?: boolean
  /** #332: hold image work to the low-memory tier whatever the memory budget says. */
  force_low_memory?: boolean
  /** #332, read-only: the memory tier in effect and what decided it. */
  memory_mode?: MemoryMode | null
  /** Site-wide guest-mode master switch; see `Category.visible_to_guest` for the per-category half. */
  guestmode: boolean
  /** Background scanning yields to interactive traffic (default on). */
  idlescan: boolean
  enableresize: boolean
  enablewebp: boolean
  /** Generate thumbnail files as JPEG XL; non-JXL browsers fall back to on-demand WebP/JPEG. */
  jxlthumbpages: boolean
  /** Public one-field thumbnail format contract: "jxl", "webp", or "jpeg". */
  thumbnail_format: "jxl" | "webp" | "jpeg"
  replacedupe: boolean
  tagruleson: boolean
  usedatemodified: boolean
  replacetitles: boolean
  /** The first-run wizard has been finished or skipped on this instance; see
   *  `LoginStatus.first_run_wizard_pending` for the inverse the auto-open gate reads. */
  first_run_wizard_done: boolean
}

/** `PUT /settings`'s body — a partial update, so only the fields actually being changed need to
 *  be present. Deliberately a separate type from `Settings` (the GET response) because of
 *  `llm_api_key`: the real key is write-only, accepted here but never echoed back, so it has no
 *  place on the read shape. Omitting it from *this* type instead would push every caller that
 *  sets a key back onto the `...(value && { llm_api_key: value })` spread trick that only
 *  typechecks by accident. */
export type SettingsUpdate = Partial<Settings> & {
  /** Omit the field entirely to leave the stored key alone; an empty string *clears* it. */
  llm_api_key?: string
}

/** `GET /theme` — public, unauthenticated theme/language endpoint. `theme` is the effective
 * theme for the current request (the guest theme when the request is guest-eligible, otherwise
 * the admin theme). `admin_theme` is always the administrator's own theme and is exported for
 * screens like `/login` that should not follow the guest-theme setting. */
/** `GET/PUT /preferences` — account-scoped display preferences persisted in Redis. */
export interface UserPreferences {
  library_sortby: string
  library_sortdir: "asc" | "desc"
  /** Library layout, account-scoped (the sort above already was). `localStorage` only caches the
   *  last answer for the first paint; the account's value wins whenever the two disagree. */
  library_view_mode?: "thumbnail" | "compact"
  library_columns?: number
  library_crop_thumbs?: boolean
  library_hide_completed?: boolean
  library_group_tanks?: boolean
  /** External search pages offered next to each missing volume; `url` holds `{q}`. */
  missing_volume_search_sites?: SearchSite[]
  /** Searches kept as badges under the library's search bar, in the order arranged. */
  saved_searches?: SavedSearch[]
  /** After the pinned ones: as arranged, or most used first. */
  saved_search_order?: "manual" | "frequency"
  /** How many times each saved search's badge was clicked, by id. */
  saved_search_uses?: Record<string, number>
  /** Badge looks the user kept, to copy onto any saved search. */
  badge_styles?: NamedBadgeStyle[]
}

export interface NamedBadgeStyle {
  id: string
  name: string
  style: BadgeStyle
}

/** The read-only slice of `/preferences` a guest visitor may fetch: shared badges only. */
export interface SharedSavedSearches {
  saved_searches?: SavedSearch[]
  saved_search_order?: "manual" | "frequency"
  saved_search_uses?: Record<string, number>
  badge_styles?: NamedBadgeStyle[]
}

/** A colour a saved-search badge can take; each has a value per theme. Empty is the theme's own. */
export const SAVED_SEARCH_COLOURS = ["dynamic", "", "red", "orange", "yellow", "green", "teal", "blue", "purple", "gray"] as const

export type SavedSearchColour = (typeof SAVED_SEARCH_COLOURS)[number]

/** The display state a saved search can pin; every part is optional and absent means "leave the
 *  library as it is". */
export interface SavedSearchView {
  sortby?: string
  sortdir?: "asc" | "desc"
  mode?: "thumbnail" | "compact"
  columns?: number
  crop?: boolean
  hide_read?: boolean
  group_tanks?: boolean
}

export interface SavedSearch {
  id: string
  name: string
  /** The filter it applies. */
  search: string
  /** A preset (one class per theme); an older entry may hold a picked `#rrggbb` instead. */
  colour: SavedSearchColour | string
  /** Shown before the others, whatever the order. */
  pinned?: boolean
  /** A category the badge also switches to, so one click lands on that category's shelf. */
  category?: string
  /** The layout and sort it pins, one click landing on that shape of the shelf. */
  view?: SavedSearchView
  /** The user's own colours over the preset; anything unset comes from it. */
  style?: BadgeStyle
  /** Whether a guest visitor sees this badge on the library's search bar. Guests can run shared
   *  searches, never edit or save one. */
  visible_to_guest?: boolean
}

/** A saved-search badge's own look: `#rrggbb` colours for off and on, and a corner radius in px. */
export interface BadgeStyle {
  background?: string
  text?: string
  border?: string
  active_background?: string
  active_text?: string
  active_border?: string
  radius?: number
}

export interface SearchSite {
  name: string
  url: string
}

export interface PublicThemeSettings {
  theme: string
  admin_theme: string
  language: string
}

export interface ServerInfo {
  name: string
  version: string
  version_name: string
  /** Kept because `/api/info` still returns it for legacy parity (it is the project's own
   *  `package.json` description) — nothing in this app displays it any more. */
  version_desc: string
  /** Always `true` — password protection can no longer be disabled; kept for third-party clients. */
  has_password: boolean
  /** Reflects a deploy-time flag, not a Settings-page toggle. */
  debug_mode: boolean
  archives_per_page: number
  server_resizes_images: boolean
  server_tracks_progress: boolean
  authenticated_progress: boolean
  total_pages_read: number
  total_archives: number
  cache_last_cleared: number
  excluded_namespaces: string[]
  /** What the two interface settings can enforce on this host; the UI picks its wording from it. */
  interface_binding: {
    platform: string
    plugin: "full" | "rust-only" | "none"
    share: "full" | "none"
  }
}

export interface VersionCheckResponse {
  enabled: boolean
  details: {
    version: string
    sha: string | null
    /** Which published artifact this is: `ghcr`, `dockerhub`, `native`, `dev` or `unknown`. */
    channel: string
    /** Which release line the update check follows: `stable` or `beta`. Distinct from `channel`
     *  (where the artifact came from, not what it is allowed to be updated to). */
    track: string
  }
  data: {
    isUpstream: boolean
    isRelease: boolean
    isLatest: boolean
    version: {
      tag: string
      sha: string | null
      url: string | null
    } | null
    latest: {
      tag: string
      url: string
      commit?: {
        sha: string
        url: string
        pull: boolean
      }
    } | null
  }
  /** Present only for a `?since=` request, and only when GitHub could be asked — absent means
   *  "couldn't tell", which the release-notes overlay treats differently from an empty array. */
  changelog?: ChangelogRelease[]
  cached: boolean
}

/** One release inside `VersionCheckResponse.changelog`, newest first. */
export interface ChangelogRelease {
  /** The release tag, e.g. `v0.2.0`. */
  tag: string
  /** The commit the tag points at, or `null` when the tags list doesn't know this release. */
  sha: string | null
  /** RFC3339 publish timestamp. */
  published_at: string | null
  url: string | null
  /** The release body, as GitHub-flavored markdown. */
  body: string
}

/** `/api/settings/library-status` — the background-program section's own counters. */
export interface LibraryStatus {
  files_known: number
  archives: number
  patches: number
}

export interface ShinobuStatus {
  is_alive: 0 | 1
  pid: number
  /** Additive: the self-recovering watcher's state; `is_alive` is `state === "running"`. */
  state?: "running" | "recovering" | "stopped"
  /** Why it last failed (kept after a recovery, for the record). */
  last_error?: string | null
  /** Automatic recoveries since it was last started. */
  recoveries?: number
}

export interface PluginInfo {
  namespace: string
  type: "metadata" | "login" | "download" | "script" | "discovery"
  name: string
  author: string
  description: string
  version: string
  icon: string | null
  oneshot_arg: string | null
  /** The plugin's own `pluginInfo().namespace` — what a `login_from` refers to it by. `namespace`
   * above is its file path (`login/ehentai`), which is what every endpoint takes. */
  declared_namespace: string
  login_from: string | null
  /** Regex matched against a candidate URL to trigger a download/metadata fetch. Not for
   * domain-ownership lookups — see `domain_match`. */
  url_pattern: string | null
  /** Bare domains this plugin owns, used only for domain-ownership lookups, never dispatch. */
  domain_match: string[]
  /** Persisted display-order position within its `type` group; `null` when never set. */
  priority: number | null
  parameters: Array<{ name: string; desc: string; type?: string }>
  /** Optional calls it answers (`quick_view`, `test_login`, …). */
  capabilities?: string[]
  /** Self-declared by a wizard-generated plugin; absent/false for a hand-written one. */
  generated_by_wizard?: boolean
}

/** One `customargs` element's real type, per `PluginInfo.parameters[i].type`. */
export type CustomArgValue = string | boolean | number

/** `GET/PUT /api/plugins/settings` — a plugin's persisted custom-parameter values plus the
 * "Run Automatically" toggle. Distinct from the download-specific `PluginOptions` below. */
export interface PluginSettings {
  customargs: CustomArgValue[]
  enabled: boolean
}

/** `PUT`'s body is a partial update — an absent field leaves that stored value untouched. */
export interface PluginSettingsUpdate {
  customargs?: CustomArgValue[]
  enabled?: boolean
}

/** `GET/PUT/DELETE /api/plugins/options` — a download plugin's effective concurrency/rate-limit/
 * bundling settings. `source` on each field distinguishes default from user override. */
export type PluginOptionsSource = "plugin_default" | "user_override"

export interface EffectiveDomainRule {
  pattern?: string
  max_concurrent?: number
  max_bytes_per_sec?: number
  description?: string
  source: PluginOptionsSource
}

export interface EffectiveBundleAsArchive {
  value: boolean
  default: boolean
  description: string
  source: PluginOptionsSource
}

export interface EffectiveOverwriteOnDuplicate {
  value: boolean
  default: boolean
  description: string
  source: PluginOptionsSource
}

/** What to do when a download turns out to be a newer revision of an archive already in library. */
export type RelativeNewerPolicy = "always_overwrite" | "overwrite_if_same_name"

/** What to do when a download turns out to be an older revision than one already in library. */
export type RelativeOlderPolicy = "block" | "warn_then_conflict_menu" | "silent_then_conflict_menu"

export interface EffectiveRelativeNewerPolicy {
  value: RelativeNewerPolicy
  default: RelativeNewerPolicy
  description?: string
  source: PluginOptionsSource
}

export interface EffectiveRelativeOlderPolicy {
  value: RelativeOlderPolicy
  default: RelativeOlderPolicy
  description?: string
  source: PluginOptionsSource
}

export interface PluginOptions {
  namespace: string
  domain_rules: EffectiveDomainRule[]
  /** Absent for a single-resource-only plugin. */
  bundle_as_archive?: EffectiveBundleAsArchive
  /** Absent when the plugin has no opinion; falls back to `Settings.replacedupe`. */
  overwrite_on_duplicate?: EffectiveOverwriteOnDuplicate
  /** Both present exactly when `supports_version_history` is true. */
  relative_newer_policy?: EffectiveRelativeNewerPolicy
  relative_older_policy?: EffectiveRelativeOlderPolicy
  /** Whether this plugin's source shows it reports version history at all — derived server-side by
   * static analysis, so editing a plugin file is reflected on the next load with no download run. */
  supports_version_history: boolean
  /** 039: present for a plugin that declares `pluginOptions().handoff`. */
  handoff?: PluginHandoffOptions
}

/** 039: a hand-off plugin's sources (in the effective order, with their state) and its choices. */
export interface PluginHandoffOptions {
  sources: HandoffSourceState[]
  default_order: string[]
  auto_select: boolean
  volume_policy: HandoffVolumePolicy
}

/** `PUT /api/plugins/options`'s body — a partial update; an omitted field keeps its current value. */
export interface PluginOptionsUpdate {
  domain_rules?: Array<{
    pattern?: string
    max_concurrent?: number
    max_bytes_per_sec?: number
  }>
  bundle_as_archive?: boolean
  overwrite_on_duplicate?: boolean
  relative_newer_policy?: RelativeNewerPolicy
  relative_older_policy?: RelativeOlderPolicy
  handoff_source_order?: string[]
  handoff_auto_select?: boolean
  handoff_volume_policy?: HandoffVolumePolicy
}

// ── Subscriptions (issue #55) ───────────────────────────────────────────────────────────────────

export interface SubscriptionCriteria {
  creator?: string
  tags?: string[]
  /** A feed or index page the user supplied, for sources whose extension cannot search unaided. */
  listing_url?: string
}

/** The operators the host implements. Which ones apply to a field follows from that field's type on
 *  the SDK's own candidate interface, so a rule can never name an operator with no implementation. */
export type FieldOperator =
  | "gte"
  | "lte"
  | "eq"
  /** Published at least `value` seconds ago. A duration, not a timestamp: a subscription is a standing
   *  instruction, and a fixed date would mean something different every day it ran. */
  | "older_than"
  | "newer_than"
  | "equals"
  | "contains"
  | "in"
  | "not_in"
  | "includes_all"
  | "includes_none"
  /** The field carries no values at all — a work with no language tag, say. Not expressible with the
   *  two above: excluding specific values cannot say "none of this kind". */
  | "is_empty"
  | "is_not_empty"
  | "is"

export type RuleValue = boolean | number | string | string[]

/** One rule over a candidate field. The set of *available* fields is not stored — it is derived from
 *  the source's own candidate type plus which keys its extension writes. */
export interface FieldRule {
  field: string
  operator: FieldOperator
  value: RuleValue
}

/** One node of a subscription's condition tree.
 *
 * A tree rather than a flat list because real intent nests: "by this artist, AND (rated 4+ OR over 100
 * pages), AND NOT already translated" cannot be written as one list joined by a single connective. */
export type Condition =
  | { kind: "all"; children: Condition[] }
  | { kind: "any"; children: Condition[] }
  /** An exclusion. Its own node rather than a per-rule flag, so a whole group can be negated. */
  | { kind: "not"; child: Condition }
  | ({ kind: "rule" } & FieldRule)

export interface SubscriptionFilters {
  required_tags?: string[]
  excluded_tags?: string[]
  minimum_rating?: number
  excluded_categories?: string[]
  /** The condition a candidate must satisfy. Absent matches everything.
   *
   *  Rules over whatever fields this source's candidates actually carry — a page count, a publication
   *  date, an uploader — so a new source needs no host change to become filterable. */
  condition?: Condition
}

/** What a subscription does when a download fails for lack of source-side credit. Reactive: no
 * source exposes a balance to check beforehand, so the failure itself is the only trigger. */
export type CreditPolicy = "pause" | "continue_and_reserve"

/** What to do when a tracked work's title or tags change at the source.
 *
 * `refetch_metadata` re-runs the metadata capability rather than copying the listing's own tags onto
 * the archive: a listing truncates its tag list, so writing those would delete real tags. */
export type SourceChangePolicy = "notify_only" | "refetch_metadata" | "ignore"

/** What to do when a tracked work disappears from the listing. No option deletes a held archive —
 *  removal has innocent causes (a tag edited off, a takedown, a throttled partial listing) and
 *  deletion is irreversible. */
export type SourceRemovalPolicy = "mark_only" | "notify" | "ignore"

/** A matching work the source has withdrawn (E-Hentai's "expunged"): download it anyway, or skip it. */
export type WithdrawnPolicy = "download" | "skip"

export type SubscriptionState =
  | { state: "enabled" }
  | { state: "disabled" }
  /** Stopped by the system, which owes the user both a reason and a way back — unlike `disabled`,
   * which is the user's own choice. */
  | { state: "paused"; reason: "insufficient_credit" }

/** How far a check reads before it stops.
 *
 * `pages` is a hard page budget; `days` bounds the scan by publication date instead and pages until
 * the listing runs out, the date window closes, or it keeps meeting works it has already settled. */
export type ScanWindow = { mode: "pages"; pages: number } | { mode: "days"; days: number }

/** Live progress of a running subscription check, from `GET /subscriptions/stream`. */
export interface SubscriptionCheckProgress {
  subscription_id: string
  name: string
  pages_read: number
  candidates: number
  done: boolean
}

export interface Subscription {
  id: string
  name: string
  /** The extension namespace that discovers for this subscription. */
  source: string
  criteria: SubscriptionCriteria
  scan: ScanWindow
  filters: SubscriptionFilters
  interval_secs: number
  target_category?: string | null
  /** Extra tags merged onto every archive this subscription downloads. Omitted on records written
   *  before the field existed. */
  metadata_tags?: string[]
  enrich_metadata: boolean
  /** Off by default — a new subscription's rules are usually still being tuned, which is exactly
   * when an over-broad rule would spend real credit unattended. */
  auto_download: boolean
  credit_policy: CreditPolicy
  on_source_changed: SourceChangePolicy
  on_source_removed: SourceRemovalPolicy
  /** Absent on records written before the setting existed, which then download. */
  on_withdrawn?: WithdrawnPolicy
  state: SubscriptionState
  last_checked_at?: number | null
  created_at: number
  /** When its settings were last written. A short window after this, checks are held — a rule saved a
   *  moment ago is the one most likely to be wrong, and a check would otherwise already have queued
   *  downloads against it. */
  settings_changed_at?: number | null
}

/** How a check ended.
 *
 * `inconclusive` is NOT a synonym for failure: the check ran and saw real works, but without the
 * sign-in it needed — so it saw a smaller world than the one asked about. Its findings are shown,
 * but nothing is recorded as "seen", because works it had no access to must stay reconsiderable. */
export type CycleOutcome =
  | "completed"
  | { failed: { reason: string } }
  | { inconclusive: { reason: string } }

export type CandidateVerdict =
  | { verdict: "queued" }
  | { verdict: "awaiting_approval" }
  | { verdict: "reserved"; reason: string }
  /** Carries which rule rejected it, so a too-strict subscription is diagnosable. */
  | { verdict: "rejected"; rule: string }
  | { verdict: "already_held" }
  /** An older revision of a work the library already holds, decided from the revision chain stored
   *  with that work — no download, and no round trip to the source to find out. */
  | { verdict: "superseded"; newer_source: string }
  | { verdict: "already_seen" }
  /** Published before the subscription's time window. A check never acts on one; the preview keeps
   *  it so the pane explains its own count, and renders it greyed out. */
  | { verdict: "out_of_window" }
  /** Not settled yet. Deliberately not a rejection — it is reconsidered on a later check and is not
   *  recorded as seen, so it must never be shown as "already seen". `reason` is absent on records
   *  written before it existed. */
  | { verdict: "too_soon"; reason?: PendingReason }

/** Why a candidate is still waiting: the clock (an age rule that resolves itself) or the source (a
 *  field the condition needs was not in the listing at all, and may never be). */
export type PendingReason =
  | { kind: "age"; field: string; remaining_secs: number }
  | { kind: "unknown_field"; field: string }

/** A work's titles by language tag, plus `origin` for the source's own wording. */
export type Titles = Record<string, string>

export interface CandidateRecord {
  source_url: string
  /** Optional for the same reason as `tags`: records predating the map have no such field. */
  title?: Titles
  /** Who posted it, and what the listing tagged it — most of what a work is judged by at a glance.
   *  Absent for a source whose listing does not reveal them. */
  uploader?: string | null
  /** Source-side rating 0–5, when the listing exposes one. Optional because not every source rates
   *  works and older records predate the field. */
  rating?: number | null
  /** Publication time as Unix seconds, already timezone-normalised by the backend. Optional for
   *  old records and sources that do not expose a date. */
  posted_at?: number | null
  /** Optional on the wire: a record written before this field existed, or a source whose listing does
   *  not reveal tags, simply omits it. Declaring it required made the compiler vouch for something
   *  the server does not guarantee. */
  tags?: string[]
  verdict: CandidateVerdict
}

export interface CheckCycle {
  id: string
  subscription_id: string
  started_at: number
  finished_at: number
  outcome: CycleOutcome
  candidates_seen: number
  /** Position in the subscription's sequence; absent on cycles stored before summaries. */
  seq?: number
  /** Candidates per verdict tag. Absent on cycles stored before summaries. */
  verdict_counts?: Record<string, number>
  /** Always filled by the detail endpoint, rebuilt from the snapshot for a summary. */
  candidates: CandidateRecord[]
}

/** A source that can back a subscription, with the interval bounds it declares. */
/** What a check would do, without doing it. Nothing is queued or recorded. */
export interface SubscriptionPreview {
  outcome: CycleOutcome
  candidates: CandidateRecord[]
  /** The raw listing this preview read, replayed when only a condition changed — conditions are
   *  judged locally, so re-fetching the source would be wasted work and one more rate-limited hit. */
  listing?: unknown
  /** How many would actually be acted on — queued or sent for approval. */
  would_act_on: number
  /** Listing pages this preview read, and how many a scheduled check reads. A preview asks for
   *  less on purpose — fewer requests to the source — so the pane states the window instead of
   *  letting the shorter list look like everything the source has. */
  listing_pages?: number
}

/** One candidate as some subscription's check saw it, for the cross-subscription history. */
export interface HistoryEntry {
  subscription_id: string
  subscription_name: string
  checked_at: number
  outcome: CycleOutcome
  candidate: CandidateRecord
  /** The user skipped it from the approval list; the cycle's own verdict still reads "awaiting". */
  skipped?: boolean
  /** What became of it once queued. Absent for anything never queued — rejected, still waiting, or
   *  already held. A cycle records only the decision, so without this a download that later failed
   *  still reads as "queued". */
  download?: {
    id: string
    state: DownloadQueueState
    error?: unknown
    /** Whether the queue would accept starting it again. */
    can_retry: boolean
  } | null
  /** The work has since been deleted: `recycled` from the library (still restorable from the recycle
   *  bin) or `queue` (the user threw the queue row away before it arrived). The cycle's verdict is
   *  never rewritten, so without this a deleted work reads as "queued" for ever. */
  deleted?: {
    at: number
    kind: "recycled" | "queue"
  } | null
  /** No queue record is left to speak for this work, but the library holds an archive with its
   *  source: the finished queue rows are swept by the retention setting, and a deleted one leaves
   *  nothing behind — hence "已入库" in the library yet "added to the download queue" here. */
  held?: boolean
  /** When the library's own archive for this source entered the library (its `date_added:`).
   *  Present for every row the library still holds — a row the queue also reports on included,
   *  since a finished download is not when the work was catalogued. Absent when the work is gone
   *  from the library. */
  added_at?: number | null
  /** This subscription queued the work for download. The accepted tab's membership predicate, kept
   *  on the subscription's own record so a row only ever leaves that tab by expiring. */
  accepted?: boolean
}

export interface SubscriptionSource {
  namespace: string
  /** Which login plugin this source would use, and whether anything installed answers to it.
   *  `resolved: null` means the check runs signed out — which returns a *smaller* listing rather
   *  than failing, so it is worth saying before a subscription is created rather than after. */
  login_plugin?: { declared: string; resolved: string | null } | null
  /** Which download plugin matches this source's own domain. */
  download_plugin?: string | null
  /** Which candidate fields this source actually populates, so the form offers filters only over
   *  fields that will be there. Derived from the extension's own code, not configured. */
  candidate_fields?: string[]
  suggested_secs?: number | null
  /** A floor the server enforces — a shorter interval is refused, not silently raised. */
  minimum_secs?: number | null
  description?: string | null
}

// Generated from the Rust structs the API serializes (#284): a field change there fails `tsc` here.
export type { ReservationEntry } from "./generated/ReservationEntry"

/** As `GET /reservations` lists it: whether its failure reason is one a retry could change. */
export type ReservationListItem = GeneratedReservationEntry & { retryable: boolean }

/** A matched work waiting for the user's go-ahead, because its subscription has `auto_download`
 * off. Its `title` is a map by language; rendering it as a string blanked the settings page (#281). */
export type { PendingApproval } from "./generated/PendingApproval"

export interface SubscriptionBody {
  name: string
  source: string
  criteria: SubscriptionCriteria
  scan: ScanWindow
  filters: SubscriptionFilters
  interval_secs: number
  target_category?: string
  metadata_tags: string[]
  enrich_metadata: boolean
  auto_download: boolean
  credit_policy: CreditPolicy
  /** Whether it starts enabled. Defaults on — but a rule can be written now and switched on once its
   *  preview looks right. Only meaningful on create; an existing one is toggled from its row. */
  enabled?: boolean
  /** Cookies/headers for a source no login plugin covers. An escape hatch, not a replacement — a
   *  plugin refreshes its own session, a pasted cookie goes stale and the check then sees less. */
  credentials?: { cookies?: string; headers?: string }
  on_source_changed: SourceChangePolicy
  on_source_removed: SourceRemovalPolicy
  on_withdrawn: WithdrawnPolicy
}

export interface StatTag {
  namespace: string | null
  text: string
  weight: number
}

/** `GET /stats/overview` — one aggregated snapshot behind the `/stats` page's dashboard. Every
 *  field is derived server-side from the archive records, the activity log, and two additive
 *  reading counters; see `crates/lanrurugi-api/src/stats.rs` for how each is computed. */
export interface StatsOverview {
  generated_at: number
  totals: StatsTotals
  size_buckets: StatsSizeBucket[]
  formats: StatsFormat[]
  ingest: StatsIngest
  reading: StatsReading
  preferences: StatsPreferences
  /** Machine-readable reason the reading sections are empty, when they are. */
  note?: "no_server_side_reading"
}

export interface StatsTotals {
  archives: number
  tankoubons: number
  categories: number
  storage_bytes: number
  average_bytes: number
  largest_bytes: number
  pages: number
  average_pages: number
  pages_read: number
  unread: number
  reading: number
  finished: number
  new: number
  rated: number
  bookmarks: number
}

/** `key` is the stable identifier the frontend localizes (`lt_1mb` … `gte_2gb`). */
export interface StatsSizeBucket {
  key: string
  min_bytes: number
  max_bytes?: number
  archives: number
  bytes: number
}

export interface StatsFormat {
  extension: string
  mime: string
  archives: number
  bytes: number
  pages: number
}

export interface StatsIngest {
  /** Closed taxonomy, zero-filled: `download`, `scanner`, `upload_browser`, `upload_token` always
   *  appear in that order, plus any further key the server actually saw. */
  sources: { source: string; archives: number }[]
  sources_sampled: number
  /** True when only the newest sample of the activity log was tallied. */
  sources_sampled_only: boolean
  recent: StatsArchiveCard[]
}

export interface StatsArchiveCard {
  id: string
  title: string
  timestamp: number
  bytes: number
  pages: number
  extension: string
}

export interface StatsReading {
  progress: { key: string; archives: number }[]
  ratings: { stars: number; archives: number }[]
  recent: StatsRecentRead[]
  most_reread: StatsRereadArchive[]
}

export type StatsTimelineMetric = "ingest" | "reading"

/** Which chart a drill-down belongs to. `ingest`/`read` are time buckets (addressed by a day
 *  range); `size`/`rating`/`progress` are addressed by the bucket's own key. */
export type StatsBucketMetric = "ingest" | "read" | "size" | "rating" | "progress"

/** `GET /stats/bucket` — the archives behind one bar of one chart. */
export interface StatsBucketArchives {
  metric: StatsBucketMetric
  /** Every archive in the bucket, not just the returned page of them. */
  total: number
  truncated: boolean
  archives: StatsArchiveCard[]
}

/** `GET /stats/timeline` — one metric's **daily** series over the whole available range. Daily
 *  rather than pre-bucketed so the page can re-bucket (day/week/month) and zoom/pan entirely
 *  locally: changing granularity or range costs no request. */
export interface StatsTimelineResponse {
  metric: "ingest" | "reading"
  /** First and last day actually returned (`YYYY-MM-DD`). */
  from: string
  to: string
  /** Where the data really starts — earlier than `from` when the server capped the span. */
  available_from: string
  available_to: string
  /** Reading only: the day the per-day page counter started recording. */
  pages_since?: string
  points: { date: string; archives?: number; bytes?: number; pages?: number; last_read?: number }[]
}

export interface StatsRecentRead {
  id: string
  title: string
  last_read: number
  page: number
  pages: number
  extension: string
}

export interface StatsRereadArchive {
  id: string
  title: string
  reads: number
  page: number
  pages: number
  extension: string
}

export interface StatsNamespaceTags {
  namespace: string
  weight: number
  tags: { text: string; weight: number; archives: number }[]
}

export interface StatsPreferences {
  read_archives: number
  namespaces: { namespace: string; weight: number; archives: number }[]
  /** Top tags per namespace: the promoted axes (`language`, `artist`, `circle`, `cosplayer`) first,
   *  in that order however low they rank, then the highest-weighted of the rest. */
  by_namespace: StatsNamespaceTags[]
  /** Read archives per rating, `stars: 0` meaning unrated. */
  ratings: { stars: number; archives: number }[]
  categories: { id: string; name: string; total: number; read: number; weight: number }[]
  categories_truncated: boolean
}

export interface JobStatus {
  task: string
  state: "inactive" | "active" | "finished" | "failed"
  /** 0–1, best effort. */
  progress?: number
  /** The step it is on, for a job that reports phases. */
  phase?: string | null
  notes: unknown
  error: string | null
}

/** Native job-console shape, distinct from the legacy-mimicking `JobStatus` above. */
export type JobRecordState = "queued" | "active" | "finished" | "failed"

/** One entry of a job's own phase timeline (029, `contracts/jobs-phases.md`). Epoch milliseconds. */
export interface JobPhase {
  name: DownloadPhaseName
  started_at: number
  ended_at?: number | null
}

/** The fixed vocabulary shared with the server: anything else is a bug, not a future phase. */
export type DownloadPhaseName =
  | "queued"
  | "negotiate"
  | "waiting"
  | "transfer"
  | "ingest"
  | "publish"
  /** 039 */
  | "resolve"
  | "unpack"

export interface JobRecord {
  id: string
  name: string
  state: JobRecordState
  progress: number
  /** Present only once a download job's byte transfer has started. */
  downloaded_bytes?: number
  /** May stay absent even with `downloaded_bytes` present — render indeterminate, not 0/NaN. */
  total_bytes?: number
  /** Average rate over the transfer itself (first byte onward), excluding time spent waiting for
   *  the server and bytes already present from a resumed transfer. Absent for non-download jobs and
   *  until a window exists — do not fall back to a whole-job average, it is what this replaces. */
  average_bytes_per_sec?: number
  /** When the job actually started working, and when it reached a terminal state (epoch ms). Both
   *  absent until they happen; the second stays absent while the job runs, which is how a row tells
   *  "still going" from "finished" when it wants to show an elapsed time rather than a duration. */
  started_at?: number
  finished_at?: number
  /** Absent means unlimited (or non-download job). */
  rate_limit_bytes_per_sec?: number
  rate_limit_matched_pattern?: string
  /** Fixed phase timeline of a download task (029). Absent — the whole key, not `[]` — for every
   *  job that never reports phases, which is also the fallback the queue row uses to show a single
   *  total instead of a breakdown. At most one entry is still open (`ended_at` absent) while it runs;
   *  a finished/failed job has them all closed. */
  phases?: JobPhase[]
  /** The whole process's allocated bytes while the job ran. Absent for jobs that never became
   *  active, and from servers that do not count allocations. */
  memory?: JobMemory
  result: unknown | null
  /** `true` when the result exceeded the server's size cap and was dropped (not partially kept). */
  result_truncated: boolean
  error: string | null
}

export interface JobMemory {
  start_bytes: number
  peak_bytes: number
  end_bytes?: number
  /** Another job was active at some point during this one, so its memory is in these numbers too. */
  overlapped: boolean
}

export interface JobsResponse {
  jobs: JobRecord[]
}

/** Upload page's persistent download queue, backed by Redis so items survive a page refresh. */
export type DownloadQueueState =
  | "queued"
  | "starting"
  | "waiting"
  | "downloading"
  | "done"
  | "error"
  | "cancelled"
  /** Interrupted by Pause (issue #88): resumable, and the row keeps the partial file's last known
   *  progress. Start resumes it over `Range`. */
  | "paused"
  /** Parked before any bytes transferred: the download is an older revision than an archive already
   * in the library, and the plugin's `relative_older_policy` asks the user first (issue #107).
   * Resolved via `POST /download_queue/{id}/confirm-older`, not the ordinary Start button. */
  | "awaiting_revision_confirmation"
  /** 039: the plugin offered items and sources to choose from; continued via
   * `POST /download_queue/{id}/selection`. */
  | "awaiting_selection"
  /** 039: the head of a hand-off group, once its items are queued. Display only. */
  | "handed_off"

/** An interpolation value in a `QueueError`'s `data` map. */
export type PluginErrorValue = string | number

/** Every structured download-queue failure the backend can produce, tagged by `kind` so
 * `QueueErrorText` can map it to a translated, interpolated string. */
export type QueueError =
  | {
      kind: "plugin_reported"
      plugin: string
      error_code: string
      data: Record<string, PluginErrorValue>
      /** The plugin says this is fixed in settings: its own (`self`) or its login plugin's. */
      settings?: "self" | "login"
    }
  | { kind: "plugin_execution_failed"; plugin: string }
  | { kind: "malformed_plugin_response"; plugin: string }
  | { kind: "empty_plugin_result"; plugin: string }
  | { kind: "invalid_url"; url: string }
  | { kind: "invalid_http_method"; method: string }
  | { kind: "http_request_failed"; url: string }
  | { kind: "http_status"; url: string; status: number }
  | { kind: "write_failed" }
  | { kind: "bundle_failed" }
  | { kind: "duplicate_archive"; existing_id: string; reason: "content_hash" | "filename" }
  | { kind: "duplicate_filename"; existing_id: string; filename: string }
  | { kind: "duplicate_filename_cleaned"; existing_id: string; filename: string }
  | { kind: "internal" }
  | { kind: "stale_after_restart" }
  | { kind: "already_patched"; existing_id: string; filename: string }
  | { kind: "superseded_by_newer_revision"; archive_id: string }
  | { kind: "share_import"; reason: string }
  | { kind: "truncated_download"; expected: number; got: number }
  | { kind: "egress_unavailable"; interface: string }
  | { kind: "source_already_imported"; existing_id: string }
  | { kind: "source_download_in_progress" }
  /** The bytes arrived but cataloguing them failed; the file is kept, so retrying can re-ingest
   *  it instead of downloading the archive again. */
  | { kind: "ingest_failed"; reason: string }
  /** 027: copying into the library came out a different length; the source is kept. */
  | { kind: "copy_length_mismatch"; path: string; expected: number; copied: number; dest_len: number }
  /** 027: flushing the copy to disk failed; the source is kept. */
  | { kind: "durability_failed"; path: string; os_error: string }
  /** 027: the staged file no longer matches the fingerprint taken when it arrived. */
  | { kind: "staged_content_corrupted"; path: string; expected_blake3: string; actual_blake3: string }
  /** 027: strict verification read a block back that differs from what was written. */
  | { kind: "verify_readback_mismatch"; path: string; offset: number; len: number }
  /** #300: not an archive with pages — usually a web page the server sent instead of the file. */
  | { kind: "downloaded_not_archive"; detail: string; page_excerpt?: string | null }
  /** 039: hand-off and extraction failures. */
  | { kind: "no_plugin_for_url"; url: string }
  | { kind: "handoff_too_deep"; plugin: string }
  | { kind: "handoff_item_gone"; item: string }
  | { kind: "handoff_source_unusable"; source: string }
  | { kind: "archive_password_required" }
  | { kind: "archive_password_wrong" }
  | { kind: "unpack_failed"; detail: string }
  | { kind: "unpack_no_images" }
  | { kind: "unpack_no_space"; needed: number; available: number }
  | { kind: "unpack_tool_missing" }

/** One raw archive entry (file or directory) from a header-only walk — powers the tree-structure
 * popover in the comparison modal. */
export interface ArchiveEntryInfo {
  name: string
  is_regular_file: boolean
  is_page: boolean
}


/** `GET /archives/{id}/split-tree` — viewer-only recursive archive tree. Nested archives are
 * expanded into synthetic directories, so the returned `entries` can be rendered by the same
 * tree component used by the comparison UI. */
export interface ArchiveSplitTreeResponse {
  archive_name: string
  entries: ArchiveEntryInfo[]
}

/** Why a duplicate-page group was formed: identical bytes, or the same picture at another
 * resolution/encoding. */
export type DuplicatePageReason = "identical_bytes" | "same_picture"

/** One page in a duplicate group (see `GET /archives/{id}/duplicate-pages`). */
export interface DuplicatePageInfo {
  page: number
  name: string
  size: number
  crc32?: number | null
  sha1: string
  width?: number
  height?: number
  format?: string
  color_space?: string
  bit_depth?: number
  sharpness?: number
  noise?: number
  contrast?: number
  dpi_x?: number
  dpi_y?: number
  scan_like?: boolean
}

export interface DuplicatePageGroup {
  reason: DuplicatePageReason
  /** The first occurrence in page order — the page the check suggests keeping. */
  keep: DuplicatePageInfo
  duplicates: DuplicatePageInfo[]
}

export interface ArchiveDuplicatePagesReport {
  archive_id: string
  title: string
  page_count: number
  duplicate_group_count: number
  extra_page_count: number
  extra_bytes: number
  total_bytes: number
  groups: DuplicatePageGroup[]
}

/** `GET /archives/{id}/duplicate-pages` — for a TANK_ id each member archive is checked on its own. */
export interface ArchiveDuplicatePagesResponse {
  archives: ArchiveDuplicatePagesReport[]
  /** Archives with no earlier result, when asked with `scan=false`. */
  unchecked?: { archive_id: string; title: string }[]
  total_groups: number
  total_extra_pages: number
  total_extra_bytes: number
  /** A batch delete is still running on the server for this archive or Tankoubon. */
  running?: boolean
  /** The background job handling the running batch, for resuming its progress after a reload. */
  running_job_id?: string | null
}

export interface DeleteDuplicatePagesResponse {
  archive_id: string
  previous_archive_id: string
  page_count: number
  removed_page_count: number
  removed_pages: number[]
}

export interface DeleteDuplicatePagesBatchEvent {
  progress: number
  stage:
    | "started"
    | "inspecting"
    | "rewriting"
    | "ingesting"
    | "finishing"
    | "archive_done"
    | "archive_failed"
    | "finished"
  done?: number
  total?: number
  archive_id?: string
  title?: string
  new_archive_id?: string
  error?: string
  success?: boolean
  results?: DeleteDuplicatePagesResponse[]
  errors?: { archive_id: string; error: string }[]
}

/** Absent on records written before this field existed, which always means `'download'`. */
export type QueueItemOrigin = "download" | "local_upload" | "share_import"

export interface DownloadQueueItem {
  id: string
  /** A downloaded file kept after a failed cataloguing attempt — see `download_queue/{id}/reingest`. */
  staged?: { path: string; filename: string } | null
  origin?: QueueItemOrigin
  /** Which subscription queued this item, when one did — absent for a manual add or an upload. */
  subscription_id?: string | null
  /** 017: the share import this row runs, for `origin === "share_import"`. */
  share_import_id?: string | null
  /** Source URL for a download, or the uploaded filename for a local upload. */
  url: string
  /** Resolved once at add-to-queue time. `'local_upload'` placeholder for a local upload. */
  plugin_namespace: string
  /** Known at creation for a local upload; a download reports size via the linked job instead. */
  file_size?: number | null
  /** The transfer-window average rate (bytes/second), persisted when the download completes so a
   *  finished row keeps its rate after the job's in-memory record is gone. Absent for rows that
   *  completed before the field existed. */
  average_bytes_per_sec?: number | null
  /** The job's phase timeline, persisted when the download completes for the same reason as the
   *  rate above: without it a finished row whose job record is gone has to report its whole elapsed
   *  time, waiting included, and cannot show the queue/transfer/ingest split. Absent for rows that
   *  completed before the field existed. */
  phases?: JobPhase[] | null
  /** Whether the server actually serving this download honours `Range`, learned from a real resume
   *  attempt (or a previous download behind the same domain rule). `false` means pausing and
   *  continuing restarts the transfer; absent means nothing has been observed yet. */
  resume_support?: boolean | null
  category: string | null
  auto_fetch_metadata: boolean
  overwrite_on_duplicate: boolean
  state: DownloadQueueState
  /** When this item's download began and finished (epoch ms), persisted rather than only held on
   *  the job — a finished job is dropped when the process restarts, and a finished row still owes
   *  the reader its duration. Re-stamped on every (re)start, so a retry reports its own attempt. */
  started_at?: number | null
  finished_at?: number | null
  job_id: string | null
  /** Set once a managed download completes, so the reader link survives a server restart. */
  archive_ids?: string[] | null
  title: string | null
  /** The metadata plugin's full response, untyped since `tags` vocabulary varies per plugin. */
  metadata_preview: Record<string, unknown> | null
  metadata_preview_at: number | null
  error: QueueError | null
  /** Set alongside state `awaiting_revision_confirmation` — which in-library archive is the newer
   * revision, so the row can name and link to it (issue #107). */
  pending_revision_confirmation?: PendingRevisionConfirmation | null
  /** The user answered "download it anyway" for the run currently starting. Server-owned and
   * scoped to that single run; the UI has no reason to act on it, but the field is serialized so
   * the type reflects what the API actually sends. */
  revision_confirmed?: boolean
  /** True only while this item's bytes are moving — cleared once the file is fully downloaded and
   *  the backend moves on to bundling/cataloguing it. `downloading` covers both, so anything that
   *  needs "actually transferring right now" (the per-group count in the queue header) reads this,
   *  not the state alone. */
  transferring?: boolean
  /**
   * Which queue this row is waiting in while `state` is "waiting": the plugin's own job slot
   * ("slot", the queue order) or a free transfer permit on the site it fetches from ("site", that
   * domain's own line). Absent on rows written before the distinction existed.
   */
  waiting_on?: "slot" | "site"
  /** The recycle bin still held this same file's record when it was catalogued: a download folds
   *  it in by itself (`restored`), an upload offers it on the row (`offered`). */
  recycle_match?: RecycleMatch | null
  created_at: number
  /** Place in its plugin's group, lowest first: the list's order, and the order waiting downloads
   *  take a free slot in. `created_at` until the row is moved. */
  position: number
  /** The dropped folder a local upload came from and its place in it (`/upload-folders`); for a
   *  039 hand-off, its group (the head's `index` is the group's size). */
  upload_folder?: { id: string; index: number } | null
  /** 039: while `awaiting_selection`, what is waiting to be chosen; the choices themselves come
   *  from `GET /download_queue/{id}/selection`. */
  selection_summary?: { title: string; items: number } | null
  /** 039: set on a row another download plugin handed off. */
  handoff?: HandoffChild | null
}

/** 039: where a handed-off row came from and its files. */
export interface HandoffChild {
  parent_id: string
  source: string
  item_key: string
  label: string
  /** The download source it goes through ("via …"). */
  source_id: string
  parts: { url: string; mirrors?: string[]; mirror_index?: number; size?: number | null; done: boolean }[]
  has_password: boolean
  fallback_sources?: string[]
}

/** 039: one download source's state, as the host reads it. */
export interface HandoffSourceState {
  id: string
  name: string
  status: "ready" | "needs_account" | "no_plugin"
  plugin?: string
  login_plugin?: string
}

export type HandoffVolumePolicy = "missing" | "all" | "latest"

/** 039: `GET /download_queue/{id}/selection`. */
export interface HandoffSelection {
  title: string
  url: string
  plugin: string
  /** In the user's order, best first. */
  sources: HandoffSourceState[]
  items: {
    key: string
    label: string
    volumes?: { from: number; to: number } | null
    variant: boolean
    owned: boolean
    /** An earlier hand-off of this page already queued it (and it has not failed). */
    queued?: boolean
    sources: Record<string, { parts: number; size?: number | null }>
    /** The source the dialog starts with; `null` = not ticked. */
    suggested: string | null
  }[]
  auto_select: boolean
  volume_policy: HandoffVolumePolicy
  make_tankoubon: boolean
  error?: QueueError | null
}

/** 039: a login plugin's `testLogin` answer. */
export interface TestLoginResult {
  ok: boolean
  message?: string
  details?: { label: string; value: string }[]
}

export interface RecycleMatch {
  archive_id: string
  state: "offered" | "restored" | "dismissed"
  summary: RecycleMergeSummary
}

/** What folding a recycled record into the library's copy of the same file brings back. */
export interface RecycleMergeSummary {
  deleted_at: number
  tags_added: string[]
  /** The old title, when it replaces one that was only the file name. */
  title?: string
  /** The old record's `source:` tag when the new record names a different one (the new one stays). */
  replaced_source?: string
  bookmarks: number
  categories: number
  stamps: number
  progress?: number
  patch: boolean
}

/** Why an item is parked in `awaiting_revision_confirmation`. */
export interface PendingRevisionConfirmation {
  newer_archive_id: string
  /** Revisions between this download and that archive (1 = directly adjacent). */
  hops: number
}

export interface DownloadQueueListResponse {
  items: DownloadQueueItem[]
}

/** `POST /archives/check_updates`: what the source site says about one archive's revisions. */
export interface ArchiveUpdate {
  /** `unknown`: the site could not answer, which is never "up to date". */
  state: "current" | "outdated" | "newer_in_library" | "unknown"
  checked_source: string
  /** The download plugin that answered; what a queued download of `newest.url` goes through. */
  plugin: string
  newest?: { source: string; url: string; posted_at?: string | null; title?: string | null }
  /** The library archive already holding `newest`, for `newer_in_library`. */
  newer_archive?: string
  /** The gallery has earlier or later revisions on record; one that never had any is treated as
   *  not updatable unless the site reports a newer one. */
  versioned?: boolean
  /** The reader asked for the revision chain; it is being walked in the background and its popover
   *  should show a loading state until `/archives/{id}/revisions` has it. */
  history_pending?: boolean
  /** A tankoubon card asks about its members in one request: each answer that had a checkable
   *  source, tagged with the member's id. */
  members?: (ArchiveUpdate & { id: string })[]
  /** A tankoubon's count of members with a newer revision, and how many were checkable. */
  outdated_count?: number
  member_count?: number
}

/** One archive's line in a "check version chains" job result (`POST /archives/version-chains`).
 *  Archives with no other revision are only counted, never listed. */
export interface VersionChainResult {
  id: string
  title?: string
  status: "filled" | "present" | "unsupported" | "error" | "missing"
  /** Revisions in the chain now; `null` when the site has others but did not list them. */
  revisions?: number | null
  /** Revisions just added to the library's record (`filled`). */
  added?: number
  error?: string
  auto_update: boolean
}

export interface VersionChainSummary {
  results: VersionChainResult[]
  cancelled: boolean
  filled: number
  present: number
  none: number
  unsupported: number
  error: number
}

/** One archive in a missing-volume report (`/archives/missing-volumes`). `unclassified`: the model
 *  left it out, so the server put it with the non-series works. */
export interface MissingVolumeArchive {
  id: string
  title: string
  unclassified?: boolean
}

export interface MissingVolumeRange {
  from: number
  to: number
  /** `gap`: between owned volumes (or before the first); `tail`: after the highest owned one. */
  kind: "gap" | "tail"
  /** A tail is certain only when the hint, a page or the titles say how far the series goes. */
  certain: boolean
}

export interface MissingVolumeSeries {
  name: string
  /** `volume_to`: the last volume of an archive that holds several (an omnibus). */
  volumes: { volume: number; volume_to?: number; label?: string; archives: MissingVolumeArchive[] }[]
  extras: MissingVolumeArchive[]
  missing: MissingVolumeRange[]
  latest: { volume: number; source: "hint" | "page" | "title" | "guess"; url?: string } | null
  confidence: "high" | "medium" | "low"
  reason: string
}

export interface MissingVolumePage {
  url: string
  status: "ok" | "truncated" | "failed" | "refused"
  detail?: string
  chars: number
}

/** The missing-volume analysis's result, carried on its job (`GET /jobs/{id}`). */
/** Another series of the same work that none of the selection belongs to (a sequel, side story…). */
export interface MissingVolumeRelated {
  name: string
  /** Volumes it has in all, when known. */
  volumes: number | null
  source: "hint" | "page" | "title" | "guess" | null
  url?: string
  confidence: "high" | "medium" | "low"
  reason: string
}

export interface MissingVolumeReport {
  series: MissingVolumeSeries[]
  /** Absent in reports from before it existed. */
  related?: MissingVolumeRelated[]
  standalone: MissingVolumeArchive[]
  pages: MissingVolumePage[]
  /** Web searches the model ran (only with search allowed). */
  searches?: { query: string; results: number; error?: string }[]
  skipped: string[]
  total: number
}

/** What a newer revision changed against the one it replaced (`/archives/{id}/revision-diff`). */
export interface RevisionDiff {
  from: string
  from_title: string
  from_pages: number
  pages: number
  /** 1-based pages with no byte-identical page in the old revision, whatever their name or order. */
  changed: number[]
  /** Old pages with no byte-identical page in this revision. */
  removed: number
  /** Unix seconds. */
  at: number
}

/** An archive's automatic update (`/archives/{id}/auto-update`, `/auto-updates`). */
export interface AutoUpdate {
  archive_id: string
  /** Only in the list. */
  title?: string | null
  /** Local `HH:MM` in the settings' timezone. */
  at: string
  every_hours: number
  /** Unix seconds. */
  next_run: number | null
  last_checked_at: number | null
  last_state: ArchiveUpdate["state"] | "missing" | null
  last_queued: string | null
  last_queued_at: number | null
  last_error: string | null
  /** The queued update is still downloading. */
  pending: boolean
  /** Recent runs, newest first (at most 10). */
  history: AutoUpdateHistoryItem[]
}

export interface AutoUpdateHistoryItem {
  /** Unix seconds; for folded repeated checks, the latest. */
  at: number
  kind: "checked" | "missing" | "queued" | "queue_failed" | "done" | "failed" | "cancelled"
  /** The check's state, the queued revision's title, or why queueing failed. */
  detail?: string
  error?: QueueError
  /** Identical checks in a row are one item. */
  count: number
}

export interface AddToQueueItem {
  url: string
  plugin_namespace: string
  category?: string
  auto_fetch_metadata: boolean
  /** Ignored since 020 (archives are addressed by content, never by name); kept for older clients. */
  overwrite_on_duplicate?: boolean
}

export interface AddToQueueResponse {
  added: DownloadQueueItem[]
  rejected: Array<{ url: string; reason: string }>
}

export interface UpdateQueueItemBody {
  title?: string
  metadata_preview?: Record<string, unknown>
  auto_fetch_metadata?: boolean
  overwrite_on_duplicate?: boolean
}

export interface ArchivePage {
  url: string
  is_patch: boolean
}

/**
 * Why an archive's `.patch.zip` could not be used, reported by `/files` the first time it happens.
 * The archive itself still reads (the patch's pages are simply gone), so this is a warning, not an
 * error: `pages` are the 1-based merged-list positions those pages used to occupy, which is what
 * the reader uses to hide the bookmarks and stamps sitting on them.
 */
export interface PatchDamage {
  reason: string
  pages: number[]
  sources: PatchSource[]
  /** The progress/chapter adjustment did not complete yet; the next open retries it. */
  pending?: boolean
}

/** One archive whose pages a patch was built from, snapshotted when the patch was created. */
export interface PatchSource {
  archive_id: string
  name: string
  title: string
  blake3: string
  /** Only on records made before patches named their sources by BLAKE3. */
  crc32?: string
  sites: string[]
}

export interface ArchiveFilesResponse {
  job: number
  pages: ArchivePage[]
  patch_damage?: PatchDamage | null
}

export interface PageDimensionsResponse {
  dimensions: ({ width: number; height: number } | null)[]
}

export interface SearchResponse {
  data: ArchiveMetadata[]
  recordsTotal: number
  recordsFiltered: number
}

export type StorageWarning =
  | "library_unmounted"
  | "thumbnails_unmounted"
  | "cache_unmounted"
  | "database_unmounted"
  | "library_missing"

/** `GET /login/status` — deliberately not a field on `ServerInfo`, which mirrors legacy's
 * third-party OpenAPI schema and has no place for "am I logged in right now". */
export interface LoginStatus {
  /** Means "a valid administrator session exists" — password login can't be disabled. */
  logged_in: boolean
  /** Drives the homepage's "you're using the default password" warning toast. */
  using_default_password: boolean
  /** Start-up storage problems (unmounted volumes, a library whose files are all gone); empty for
   *  anyone but a logged-in admin. Optional so a cached payload from an older server still reads. */
  storage_warnings?: StorageWarning[]
  /** The cache directory is unmounted and the administrator has not said to go ahead: no page
   *  fingerprints are computed (`POST /storage/cache-unmounted` releases it). */
  cache_work_held?: boolean
  /** Whether guest mode is on; doesn't alone guarantee a guest sees anything (needs a
   *  `visible_to_guest` category too). */
  guest_mode_enabled: boolean
  /** The first-run wizard is not switched off for this deployment (`--disable-first-run-wizard` /
   *  `LANRURUGI_DISABLE_FIRST_RUN_WIZARD`). Always `false` for a caller who isn't a logged-in
   *  admin. */
  first_run_wizard_available: boolean
  /** The instance has never had its first-run wizard finished or skipped. Implies
   *  `first_run_wizard_available`. */
  first_run_wizard_pending: boolean
}

/** First-party API token management, replacing legacy's single fixed `apikey`. Never carries the
 * token's raw value except immediately after creation (`ApiTokenCreateResponse` below). */
export type TokenRole = "admin" | "guest"

export interface ApiToken {
  id: string
  name: string
  created_at: number
  role: TokenRole
  /** Absolute Unix timestamp this token stops working, or `null` for a permanent token. */
  expires_at: number | null
  last_used_at: number | null
  last_used_ip: string | null
}

/** `POST /api/tokens`'s response — same as `ApiToken` plus the raw token value, present only once. */
export interface ApiTokenCreateResponse extends ApiToken {
  token: string
}

/** `position` is a single "x,y" string, not a pre-split pair, matching legacy's storage shape. */
export interface StampJson {
  id: string
  position: string
  content: string
  /** A literal emoji, or a Font Awesome class prefixed `fa:`. Empty means no custom icon. */
  icon: string
  /** `"x,y,width,height,anchor,color"` (percent x/y/w/h, 8-way anchor, outline color); empty
   * means a plain point with no selection rectangle. */
  rect: string
}

export interface StampedPagesResponse {
  result: string[]
}

export interface StampsByPageResponse {
  result: StampJson[]
}

export interface RandomArchivesResponse {
  data: ArchiveMetadata[]
  recordsTotal: number
}

/** `pages` is ascending; the first entry is treated as the cover-aligned thumbnail. */
export interface BookmarkedArchiveResponse {
  archive: ArchiveMetadata
  pages: number[]
}

export type BookmarkSort = "bookmarked_at" | "title" | "date_added"

/** Paginated envelope; `next_cursor: null` means this was the last page. */
export interface BookmarksPageResponse {
  entries: BookmarkedArchiveResponse[]
  next_cursor: string | null
}

/** `GET /archives/{id}/bookmarks` — one archive's bookmarked pages, `filename: null` if the page
 * no longer corresponds to a real entry. */
export interface BookmarkedPageResponse {
  page: number
  filename: string | null
  /** Unix seconds this page was bookmarked. */
  bookmarked_at: number
  /** How many stamps currently sit on this page — `0` when none. */
  stamp_count: number
  /** Optional user-given name; `null` if never named. */
  name: string | null
  /** The archive's one "quick bookmark" (written by the `PUT` route, which replaces the previous
   * one) rather than one of several ordinary bookmarks. */
  quick: boolean
}

/** `GET /tankoubons/{id}/bookmarks` — every bookmark across every member archive, translated
 * into the Tankoubon's global page numbering. */
export interface TankBookmarkedPageResponse {
  /** Tankoubon-global page number, not this member's local page. */
  page: number
  /** This member archive's local page number that `page` resolves to. */
  local_page: number
  local_pagecount: number
  /** 0-based position of the member archive in the Tankoubon's reading order. */
  archive_index: number
  archive_id: string
  filename: string | null
  bookmarked_at: number
  stamp_count: number
  /** Optional user-given name; `null` if never named. */
  name: string | null
  /** See `BookmarkedPageResponse.quick`. */
  quick: boolean
}

/** Structured, persisted operator activity records, distinct from the unstructured request log. */
export type ActivityActorKind = "session" | "token" | "system" | "anonymous"

export interface ActivityActor {
  kind: ActivityActorKind
  id: string | null
  display_name: string | null
}

export interface ActivityTarget {
  id: string | null
  label: string | null
  kind: string | null
  /** Whether this target still exists (checked live); only set for `archive`/`tankoubon` kinds.
   * `false` renders the row's title struck through and no longer a live link. */
  exists?: boolean
}

export interface ActivityCausedBy {
  reason: string
  source_entry_id: string | null
  description: string
}

/** A discriminated union on `status` — `reason` is only reachable after narrowing to `"failure"`. */
export type ActivityOutcome = { status: "success" } | { status: "failure"; reason: string }

/** Parsed from the request's own `User-Agent` header (`woothee`) — `category` is e.g. "pc" /
 * "smartphone" / "tablet" / "crawler", not a closed set the frontend should switch on exhaustively. */
export interface ActivityUserAgentInfo {
  category: string
  os: string
  os_version: string
  browser: string
  browser_version: string
  browser_type: string
  vendor: string
}

/** MaxMind GeoLite2-City lookup of `client_ip` — every field `null` if the database isn't
 * installed server-side, or has no coverage for this specific IP (private/reserved ranges). */
export interface ActivityGeoInfo {
  country_code: string | null
  country_name: string | null
  city_name: string | null
  subdivision_name: string | null
}

/** Client-reported browser/environment facts — `login`/`refresh`'s optional form fields
 * (`collectClientReportedInfo`). `null` for any request shape that doesn't carry these (every
 * `guest_visitor` request, or a pre-upgrade frontend build's login/refresh call). */
export interface ActivityClientReportedInfo {
  screen_width: number | null
  screen_height: number | null
  screen_avail_width: number | null
  screen_avail_height: number | null
  window_outer_width: number | null
  window_outer_height: number | null
  window_inner_width: number | null
  window_inner_height: number | null
  device_pixel_ratio: number | null
  color_depth: number | null
  pixel_depth: number | null
  screen_orientation: string | null
  language: string | null
  languages: string | null
  timezone: string | null
  timezone_offset_minutes: number | null
  platform: string | null
  uach_platform: string | null
  uach_platform_version: string | null
  uach_brands: string | null
  uach_full_version_list: string | null
  uach_mobile: boolean | null
  hardware_concurrency: number | null
  device_memory_gib: number | null
  touch_support: boolean | null
  max_touch_points: number | null
  connection_type: string | null
  connection_downlink_mbps: number | null
  connection_rtt_ms: number | null
  connection_save_data: boolean | null
  cookie_enabled: boolean | null
  pdf_viewer_enabled: boolean | null
  prefers_dark_color_scheme: boolean | null
  prefers_reduced_motion: boolean | null
  probably_incognito: boolean | null
}

export interface ActivityDeviceInfo {
  user_agent: ActivityUserAgentInfo | null
  geo: ActivityGeoInfo | null
  client_reported: ActivityClientReportedInfo | null
}

export interface ActivityEntry {
  id: string
  timestamp: number
  actor: ActivityActor
  auto_or_manual: "manual" | "automatic"
  action_type: string
  target: ActivityTarget
  outcome: ActivityOutcome
  client_ip: string | null
  device_info: ActivityDeviceInfo | null
  /** Session-actor only: effective login-device name at write time (custom name if set, otherwise
   *  the auto-generated UA/language label). `null` for token/guest/system/anonymous entries. */
  device_name: string | null
  before: unknown | null
  after: unknown | null
  caused_by: ActivityCausedBy | null
}

export interface ActivityPage {
  entries: ActivityEntry[]
  next_cursor: string | null
  total_estimate: number | null
  /** On the live list's last page: older entries were moved to the on-disk archive. */
  has_archive?: boolean
}

export interface ActivityFacetActionType {
  value: string
  count: number
}

export interface ActivityFacetActor {
  kind: ActivityActorKind
  id: string | null
  display_name: string
  count: number
}

export interface ActivityFacets {
  action_types: ActivityFacetActionType[]
  actors: ActivityFacetActor[]
}

export interface ActivityFilter {
  cursor?: string
  limit?: number
  start_ts?: number
  end_ts?: number
  /** OR'd together — a single entry has exactly one actor. */
  actors?: string[]
  /** OR'd together. */
  actionTypes?: string[]
  /** `"success"` | `"failure"`, OR'd together. */
  outcomes?: string[]
  /** Restrict to entries naming one resource (e.g. `archive`/`tankoubon` + its id). */
  targetKind?: string
  targetId?: string
  /** Read the on-disk archive (`/activity/archived`) instead of the live list. */
  archived?: boolean
}

export interface ActivityRetention {
  retention_secs: number | null
  /** Whether an admin has saved this setting. `false` means the install-wide default window is
   *  in effect (30 days) — `retention_secs: null` alone would otherwise look like "keep forever". */
  configured: boolean
}

export interface HoverPageOrderResponse {
  order: string | null
}

export interface OnlyMatchingBookmarksResponse {
  only_matching: boolean
}

/** How to reconcile an archive already present with its record in the imported backup JSON;
 *  `"merge"` is the default (least information loss). */
export type ImportConflictMode = "overwrite" | "merge" | "skip"

/** Response shape for `POST /database/import-legacy`, a real file upload not a remote Redis
 *  connection (the official LANraragi Docker image never exposes Redis externally). */
export interface ImportLegacyResult {
  archives_updated: number
  archives_skipped_already_exists: number
  archives_skipped_no_match: number
  /** A legacy record's basename matched more than one archive — excluded rather than guessed. */
  archives_ambiguous_match: number
  /** More than one distinct legacy record resolved to the same archive — informational only. */
  archives_multiple_legacy_records_same_target: number
  titles_mojibake_repaired: number
  categories_restored: number
  categories_skipped_already_exists: number
  tankoubons_restored: number
  tankoubons_skipped_already_exists: number
  stamps_restored: number
  stamps_skipped_already_exists: number
  /** ids of brand-new records this import created — the rollback snapshot can't undo these. */
  new_category_ids: string[]
  new_tankoubon_ids: string[]
  new_stamp_ids: string[]
  /** Absent when nothing was written — the backend skips the rebuild in that case. */
  rebuild?: {
    rekeyed: number
    unchanged: number
    missing_file: number
    scanned: number
    newly_catalogued: number
    errors: number
    pagecount_heal: {
      checked: number
      healed: number
      failed: number
      skipped_known_failed: number
    }
  }
  /** `true` if the import failed partway through and this reflects a partial result. */
  partial?: boolean
  /** Running count of LANraragi imports this instance has ever completed, including this one. */
  import_count: number
}

/** One row of `GET /database/import-snapshots` — an automatic rollback point capturing the
 *  pre-write state of every overwritten record, listed newest first. */
export interface ImportSnapshotMetadata {
  id: string
  created_at: number
  archive_count: number
  category_count: number
  tankoubon_count: number
  stamp_count: number
}


/** One active login device/family as returned by `GET /api/sessions`. */
export interface LoginSession {
  family_id: string
  /** Effective display name: `custom_name` when set, otherwise the auto-generated name. */
  name: string
  /** The auto-generated initial label, e.g. `"Linux x86_64 Chrome 152 + zh-CN"`. */
  auto_name: string
  custom_name: string | null
  ip: string | null
  created_at: number
  last_seen_at: number
  /** Sliding idle deadline; renewed on every successful refresh. */
  idle_expires_at: number
  /** Absolute hard deadline, anchored to the original login, or `null` when the instance
   *  configures no absolute cap (`refresh_token_lifetime_secs = 0`). */
  expires_at: number | null
  /** Whether this is the family behind the browser's current access cookie. */
  current: boolean
}


/** Public `GET /api/auth/config` response — safe before login. */
export interface AuthBridgeConfig {
  sso_enabled: boolean
  /** Computed by the server: true only when this origin is a trusted peer, not the auth origin,
   *  and the user has enabled auto-redirect. */
  auto_redirect: boolean
  auth_origin: string
  current_origin: string | null
  current_origin_trusted: boolean
  current_origin_is_auth_origin: boolean
}

/** `GET /api/llm/usage` — per-feature model usage over a window. */
export type LlmUsageWindow = "day" | "week"

/** Token figures are absent (never `0`) when no call in the window reported them. */
export interface LlmUsageTokens {
  prompt?: number
  completion?: number
  total?: number
  cache_hit?: number
  cache_miss?: number
  reasoning?: number
  /** Calls whose provider response carried no usage block; non-zero means the figures undercount. */
  unreported_calls: number
}

export type LlmUsageFeatureRow =
  | { feature: string; status: "no_data" }
  | {
      feature: string
      status: "reported"
      /** Calls that reached the provider; may be 0 when every answer came from a local cache. */
      requests: number
      /** Answers the feature served from its own result cache instead of calling the provider. */
      local_cache_hits: number
      elapsed_ms: number
      tokens: LlmUsageTokens
      cancelled: number
      /** Conversation rounds that did not extend the previous request (prompt cache missed). */
      prefix_breaks: number
      failures: Record<string, number>
    }

export interface LlmUsageResponse {
  window: LlmUsageWindow
  features: LlmUsageFeatureRow[]
}


// --- specs/019 recycle bin & safety password ---------------------------------------------

export type RecycleConflict =
  | "identical_archive_exists"
  | "payload_missing"
  | "payload_size_mismatch"
  | "unsupported_schema"

export type RecycleKind = "archive" | "tankoubon"

export interface RecycleMember {
  id: string
  title: string
  size: number
  page_count: number
  restorable: boolean
  conflict: RecycleConflict | null
}

export interface RecycleEntry {
  kind: RecycleKind
  member_count: number
  members: RecycleMember[]
  id: string
  title: string
  name: string
  original_path: string
  file_name: string
  size: number
  page_count: number
  deleted_at: number
  deleted_by: { kind: string; label: string }
  expires_at: number | null
  remaining_seconds: number | null
  restorable: boolean
  conflict: RecycleConflict | null
  /** The library holds this same file again, so the record can be folded into it. */
  mergeable: boolean
  has_thumbnail: boolean
}

export interface RecycleBinView {
  entries: RecycleEntry[]
  usage: { count: number; bytes: number }
  limits: { retention_days: number; max_bytes: number }
  leftovers: { count: number }
  safety_password: { configured: boolean }
}

export interface RestoreResult {
  operation: string
  success: number
  id: string
  /** Archive restores carry `path`/`renamed`; a Tankoubon restore reports its member count. */
  kind?: RecycleKind
  path?: string
  renamed?: boolean
  name?: string
  members?: number
}

export interface EmptyBinResult {
  operation: string
  success: number
  deleted: number
  failed: { id: string; error: string }[]
}

export interface SafetyPasswordStatus {
  configured: boolean
  locked: boolean
  locked_until: number | null
  attempts_remaining: number | null
}

/** One member row of a duplicate group (spec 024). */
export interface DuplicateMember {
  id: string
  title: string
  size: number
  pages: number
  cover: string
  /** Every tag on the archive, `language:…` included — the card shows that one as a chip. */
  tags: string[]
  decision: "keep" | "discard" | "undecided"
  recommended: boolean
  /** Pages this member's `.patch.zip` adds; already included in `pages`. */
  patch_pages?: number
  /** The member that wins the most pairwise comparisons (FR-003's "best copy"). */
  best?: boolean
}

export interface DuplicatePairEvidence {
  a: string
  b: string
  similarity: number
  distance: number
  title_similarity: number
  /** Found through the covers, or proven page by page by a deep scan. */
  method?: "cover" | "pages"
  pages_matched?: number | null
  /** `pages_matched` over each side's page count. */
  coverage_a?: number | null
  coverage_b?: number | null
  /** Containment: the archive holding (nearly) all of the other's pages. */
  contains?: string | null
}

export interface DuplicateReview {
  verdict: "same_work" | "different_versions" | "adjacent_volumes" | "unrelated" | "patched"
  keep: string[]
  discard: string[]
  reason: string
  confidence: number
  fallback: boolean
  /** The model's one-line note per member, by archive id. */
  notes?: Record<string, string>
}

export interface DuplicateGroupView {
  key: string
  /** Why its members are alike (absent from a single group's detail). */
  reason?: DuplicateReason
  /** Every member was explicitly kept: handled, and listed apart from the groups still to decide. */
  resolved?: boolean
  chained: boolean
  middle: string | null
  members: DuplicateMember[]
  pairs: DuplicatePairEvidence[]
  review: DuplicateReview | null
  matrix?: number[][]
  /** `target`'s patch was built from `source` (matched by the source file's CRC32). */
  patch_links?: { target: string; source: string }[]
  /** One member holds the other's pages: not a duplicate, nothing to delete. */
  containment?: boolean
  /** The cover-distance threshold the scan that built this group used. */
  threshold?: number
}

/** A duplicate scan's state, from `GET /database/duplicates/events` and the groups listing. */
export interface DuplicateScanStatus {
  /** A scan is queued or running; the stored groups are what it has found so far. */
  scanning: boolean
  /** The running scan's progress, 0–1. */
  progress: number
  /** Changes whenever the stored groups do; the page refetches them only then. */
  revision: number
  phase:
    | "preparing"
    | "covers"
    | "fingerprints"
    | "verify"
    | "grouping"
    | "patches"
    | "reviewing"
    | "cleanup"
    | null
  /** Covers hashed / groups reviewed so far, and of how many; both 0 in phases that do not count. */
  done: number
  total: number
  /** A scan was cut short by a restart and has not started again yet: the groups are incomplete. */
  interrupted: boolean
  /** Archives the last scan could not compare because they have no cover thumbnail. */
  no_cover: number
  /** The running (or cut-short) scan's own settings; null when none is. */
  threshold: number | null
  mode: "cover" | "deep" | null
}

/** Why a group's members are alike; each group has one. */
export type DuplicateReason = "contains" | "language" | "pages" | "quality" | "same"

/** One page of groups (`GET /database/duplicates/groups`), with the counts the filters show. */
export interface DuplicateGroupsResponse {
  status?: DuplicateScanStatus
  scanned_at: number
  algorithm: string
  chained_groups: number
  /** Every group with two or more members, before any filter. */
  all_groups: number
  /** Groups the filters leave; `groups` is the page from `cursor` (or `offset`). */
  total: number
  offset: number
  /** First member id of the next page's first group; `null` on the last page. */
  next_cursor?: string | null
  /** Groups per reason, with the status and text filters applied. */
  reasons: Record<DuplicateReason, number>
  /** Groups to decide and groups already decided, with the reason and text filters applied. */
  pending: number
  handled: number
  groups: DuplicateGroupView[]
}

export interface DuplicateDecisions {
  group_key: string
  decisions: Record<string, "keep" | "discard" | "undecided">
  not_duplicate_pairs: [string, string][]
  updated_at: number
}

export interface DuplicateCompareSample {
  a_page_index: number
  b_page_index: number
  a_sharpness: number
  b_sharpness: number
  a_width: number
  a_height: number
  b_width: number
  b_height: number
  /** The page's entry path inside its archive (what `/archives/{id}/page?path=` takes). */
  a_filename: string
  b_filename: string
  a_file_size: number
  b_file_size: number
  crop_alignment: CropAlignment
  /** The page comes from the archive's `.patch.zip` (served with `source=patch`). */
  a_from_patch?: boolean
  b_from_patch?: boolean
}

/** Maps a point in A to B in normalized per-dimension coordinates: `b_u = a_u * scale + offset_x`,
 * `b_v = a_v * scale + offset_y`. Identity when no reliable alignment was found. */
export interface CropAlignment {
  scale: number
  offset_x: number
  offset_y: number
}

export type ComparisonSide = "a" | "b"

export interface DuplicateCompare {
  a: { id: string; title: string; size: number; pages: number }
  b: { id: string; title: string; size: number; pages: number }
  aligned_pairs: number
  likely_different_language: boolean
  recommendation: "a" | "b" | null
  samples: DuplicateCompareSample[]
  a_unmatched_pages: { page_index: number; default_insert_after: number | null }[]
  b_unmatched_pages: { page_index: number; default_insert_after: number | null }[]
  a_entries: ArchiveEntryInfo[]
  b_entries: ArchiveEntryInfo[]
  /** Indexes (into the patch-merged page list) that come from each side's `.patch.zip`. */
  a_patch_pages?: number[]
  b_patch_pages?: number[]
  /** Every aligned `[a_page_index, b_page_index]` pair, in order. */
  aligned?: [number, number][]
}

/** One page to copy into the target's patch; both indexes are patch-merged page indexes. */
export interface DuplicatePatchPick {
  source_page: number
  /** Target position the page lands before; past the end appends. */
  insert_before: number
}

export interface DuplicatePatchResult {
  added: number
  skipped: number
  renamed: number
  patch_pages: number
}

/** #292: why a scan flagged an archive's file. */
export type IntegrityProblem = "missing" | "unreadable" | "no_pages"

export interface IntegrityFinding {
  problem: IntegrityProblem
  /** Untranslated reader-facing error text. */
  detail: string
  checked_at: number
  size_on_disk: number | null
}

export interface DamagedArchive {
  id: string
  title: string
  file: string
  arcsize: number
  /** Set when the archive's self-heal already failed — known broken without a scan. */
  heal_failed_at: number | null
  finding: IntegrityFinding | null
  /** The archive's `source:` tags, as URLs. Absent when the server answering is older than the
   * field (a rebuild in progress) — callers must treat a missing list as empty. */
  sources?: string[]
  /** The one source it is known to be downloadable from (where it was downloaded, or what its
   * metadata plugin vouched for); preferred by "delete and download again". */
  primary_source: string | null
  /** What "delete and download again" would fetch: the `source:` tag taken by the
   * highest-priority download plugin. `null` when no source matches one. */
  redownload: { url: string; plugin: string } | null
}

export interface IntegrityScanStatus {
  running: { job: string; done: number; total: number } | null
  last_run: { finished_at: number; checked: number; damaged: number; cancelled: boolean } | null
  archives: DamagedArchive[]
}

// --- specs/028 deletion safety net: automatic snapshots & deletion journal ----------------

/** What one snapshot contains — the counts the dashboard reads off the snapshot's own document,
 *  plus the file's size on disk. `null` on a snapshot the server could not read (or one taken by
 *  an older server that did not record a summary). */
export interface BackupSummary {
  archives: number
  archives_with_tags: number
  categories: number
  tankoubons: number
  stamps: number
  bookmarks: number
  bytes: number
}

/** One plan in the automatic snapshot schedule (`GET /api/backups`'s `schedule.items`). The cron
 *  string is the source of truth; `next_runs` is what the server computed from it. Editing writes
 *  the whole list as JSON into the `snapshot_schedules` setting — this shape is read-only. */
export interface BackupScheduleItem {
  /** Stable short id, generated by the page when the plan is added (`plan-…`). */
  id: string
  /** User-editable; may be empty, in which case the page shows a positional fallback name. */
  label: string
  enabled: boolean
  /** `hourly` | `daily` | `weekly` | `monthly` | `monthly-first-weekday` | `custom`. */
  preset: string
  /** 6–7 fields (`second minute hour day month weekday [year]`). */
  cron: string
  /** RFC 3339 instant of the last automatic run, or `null` before the first one. */
  last_fire_at: string | null
  /** The next five fire instants, RFC 3339, empty when the plan is off or the cron never fires. */
  next_runs: string[]
}

/** The automatic snapshot schedule as the server has it (`GET /api/backups`). Every plan is
 *  evaluated in `timezone`; the list itself lives in the `snapshot_schedules` setting. */
export interface BackupSchedule {
  /** Display label for the zone the crons are evaluated in, e.g. `Asia/Tokyo (+09:00)`. */
  timezone: string
  /** The bare IANA id (`Asia/Tokyo`) — what `Intl.DateTimeFormat` accepts. */
  timezone_name?: string
  items: BackupScheduleItem[]
}

/** `POST /api/backups/schedule/preview` — validation + the next five runs for a candidate cron. */
export interface CronPreviewResponse {
  valid: boolean
  error?: string | null
  next_runs: string[]
}

/** One file under `<library>/.lanrurugi-backups/` (`GET /api/backups`), newest first.
 *  `"backup"` is a full Redis RDB dump (only an operator can put it back, by replacing the file and
 *  restarting Redis); `"export"` is a JSON document this page can restore by itself. */
export interface BackupEntry {
  name: string
  created_at: string
  reason: string
  size_bytes: number
  /** `false` means the file exists but isn't a parseable backup document (for a `backup` entry: an
   *  unreadable RDB) — the restore action is offered for exports only. */
  usable: boolean
  /** `"backup"` | `"export"`; absent while a server that predates the split answers. */
  kind?: string
  /** Kept forever regardless of the daily/weekly/`pre-*` retention windows. */
  pinned?: boolean
  /** The plan that produced this file, or `null` for a manual/`pre-*` one. Optional (and
   *  `null`-able) so a server that predates the field reads as "no plan". */
  schedule_id?: string | null
  /** That plan's label at the time the file was recorded; the page prefers its own live list. */
  schedule_label?: string | null
  /** A user-supplied alias for this file, at most 200 characters. The field is omitted when empty. */
  note?: string
  /** Absent as well as `null` while a server that predates the field answers — the page renders
   *  both as an unknown summary rather than crashing. Only JSON exports carry one. */
  summary?: BackupSummary | null
}

export interface BackupsResponse {
  operation: string
  success: number
  daily_keep: number
  week_keep: number
  /** Full backups kept per schedule (`snapshot_full_keep`); the snapshot list's own budget. */
  full_keep?: number
  entries: BackupEntry[]
  /** Optional for the same reason as `BackupEntry.summary`: an older server simply omits it. */
  schedule?: BackupSchedule | null
}

/** `POST /api/backups` / `POST /api/backups/export` — both start an asynchronous job. */
export interface BackupJobResponse {
  job_id: string
}

/** `GET /api/backups/jobs/{id}` and the SSE stream's event payloads. */
export interface BackupJobStatus {
  /** `queued` | `running` | `done` | `failed` (a newer server may add states). */
  state: string
  /** 0–100, one-decimal precision. */
  percent: number
  bytes_written: number
  bytes_expected: number
  started_at: string | null
  finished_at: string | null
  error?: string | null
  /** Present once the job is done. */
  entry?: BackupEntry | null
  /** The legacy import's summary object, when the job carries one. */
  notes?: unknown
}

export interface DeleteBackupResponse {
  operation: string
  success: number
  deleted: string
}

/** `POST`/`DELETE /api/backups/{name}/pin` — both idempotent, both answer with the resulting state. */
export interface PinBackupResponse {
  operation: string
  success: number
  name: string
  pinned: boolean
}

export interface RestoreBackupResponse {
  operation: string
  success: number
  restored_from: string
  /** The `pre-restore` snapshot taken before this restore ran. */
  safety: string
  /** The asynchronous restore job to follow over `/api/backups/jobs/{id}/events`. */
  job_id: string
}

/** One journal entry that can still be restored (`GET /api/deletions`). */
export interface DeletionEntry {
  id: string
  title: string
  deleted_at: string
  /** What removed the record: `clean` | `single` | `superseded` | `split` | `other`. */
  source: string
  path: string
  /** A `stat` at read time — false means restoring leaves the record without its file. */
  file_exists: boolean
  /** The record is back already (a recycle-bin restore, a rescan); restoring would be refused. */
  record_exists: boolean
  /** For `superseded`: the revision that replaced it and the plugin policy that retired it.
   *  Absent on entries written before this was recorded. */
  replaced_by?: {
    archive_id: string
    title?: string | null
    source?: string | null
    plugin?: string | null
    policy?: string | null
  } | null
}

export interface DeletionsResponse {
  operation: string
  success: number
  retention_days: number
  total: number
  entries: DeletionEntry[]
}

export interface RestoreDeletionResponse {
  operation: string
  success: number
  id: string
  restored: number
  file_missing: boolean
}

export interface RestoreAllDeletionsResponse {
  operation: string
  success: number
  restored: number
  skipped: number
  missing_files: number
  failed: number
}

/** How an archive came into the library (035). */
export type OriginKind = "upload" | "download" | "subscription" | "share_import" | "scan" | "split" | "deduplicated"

export interface ArchiveOrigin {
  kind: OriginKind
  at: number
  url?: string
  plugin?: string
  queued_at?: number
  subscription_id?: string
  subscription_name?: string
  filename?: string
  share_import_id?: string
  share_label?: string
  split_from?: string
  backfilled?: boolean
  updates?: { at: number; kind: OriginKind; url?: string }[]
}

export type StatsWindow = "7d" | "30d" | "all"

export interface StatsIdentity {
  key: string
  kind: "session" | "token" | "guest" | "guest_other"
  label: string | null
  status: "active" | "revoked" | "gone"
  views: number
  dwell_ms: number
}

export interface StatsPage {
  page: number
  views: number
  dwell_ms: number
}

/** An archive's file facts (a tankoubon's are its members' summed). Absent values are null. */
export interface ArchiveInfo {
  format?: string
  file_size: number | null
  file_created?: number | null
  file_modified: number | null
  date_added: number | null
  published?: number | null
  replaced_at: number | null
  last_read: number | null
  entries: number | null
  image_entries: number | null
  other_entries: number | null
  folders: number | null
  /** The images' uncompressed bytes together; null when the format does not record sizes. */
  image_bytes: number | null
  /** By image type, most common first. */
  image_types: { mime: string; count: number; bytes: number | null }[] | null
  /** Page sizes over the pages measured (a batch counts only sizes already known). */
  dimensions?: {
    measured: number
    pages: number
    avg_width?: number
    avg_height?: number
    common_width?: number | null
    common_height?: number | null
    common_count?: number | null
  }
}

export interface ArchiveStats {
  id: string
  kind: "archive" | "tankoubon"
  window: StatsWindow
  title: string
  size: number
  pagecount: number
  chapters: number
  /** Every chapter, pages in this subject's own numbering. */
  toc: { page: number; name: string }[]
  info: ArchiveInfo
  views: number
  dwell_ms: number
  identities: StatsIdentity[]
  pages: StatsPage[]
  members?: { id: string; title: string; size: number; pagecount: number; page_offset: number; chapters: number; info: ArchiveInfo }[]
}

export type StatsByKind = Partial<Record<"session" | "token" | "guest", number>>

export interface BatchStatsItem {
  id: string
  kind: "archive" | "tankoubon"
  title: string
  views: number
  dwell_ms: number
  size: number
  pagecount: number
  chapters: number
  by_kind: StatsByKind
  info: ArchiveInfo
}

export interface BatchStats {
  window: StatsWindow
  total: Omit<BatchStatsItem, "id" | "kind" | "title" | "info"> & { count: number }
  items: BatchStatsItem[]
}
