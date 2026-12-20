import type { TFunction } from "i18next"
import type { ReactNode } from "react"
import { useTranslation } from "react-i18next"
import { Link } from "react-router-dom"

import type { ActivityEntry } from "@/api/types"
import { Tooltip } from "@/components/common-ui/Display"
import { StarRatingDisplay } from "@/components/common-ui/Form"
import { NamespacedTagGroups } from "@/components/Display/TagChips"
import { useIsNarrowViewport } from "@/hooks"
import { parseRating } from "@/lib/utils/rating"
import { displayTocName } from "@/lib/utils/tocValidation"

import {
  actionTypeLabel,
  hasNoTarget,
  isDeletionActionType,
  PLUGIN_TYPE_LABEL_KEYS,
  replacedRevisions,
  targetLink,
} from "./activityTarget"

/** `action_type` values whose `before`/`after` share a unified `{ name: string }` shape — these
 * get the "将 A 重命名为 B" two-value treatment instead of a plain single-title-link. */
const RENAME_ACTION_TYPES = new Set([
  "archive.rename",
  "tankoubon.rename",
  "token.rename",
  "download_queue.rename",
])

function readName(value: unknown): string | undefined {
  if (value && typeof value === "object" && "name" in value) {
    const name = (value as { name: unknown }).name
    return typeof name === "string" ? name : undefined
  }
  return undefined
}

function readMemberArchiveId(value: unknown): string | undefined {
  if (value && typeof value === "object" && "archive" in value) {
    const archive = (value as { archive: unknown }).archive
    return typeof archive === "string" ? archive : undefined
  }
  return undefined
}

function readMemberArchiveTitle(value: unknown): string | undefined {
  if (value && typeof value === "object" && "title" in value) {
    const title = (value as { title: unknown }).title
    return typeof title === "string" && title !== "" ? title : undefined
  }
  return undefined
}


function readNumber(value: unknown, key: string): number | undefined {
  if (!value || typeof value !== "object") return undefined
  const record = value as Record<string, unknown>
  return typeof record[key] === "number" ? record[key] : undefined
}

function readStringArray(value: unknown): string[] {
  return Array.isArray(value) ? value.filter((item): item is string => typeof item === "string") : []
}

/** `download_queue.add`/`download_queue.start`'s own `after.url` — shown alongside `target.label`
 * so a bare URL doesn't lose the human-readable name once one's known. */
function readUrl(value: unknown): string | undefined {
  if (value && typeof value === "object" && "url" in value) {
    const url = (value as { url: unknown }).url
    return typeof url === "string" ? url : undefined
  }
  return undefined
}

const DOWNLOAD_QUEUE_URL_ACTION_TYPES = new Set(["download_queue.add", "download_queue.start"])

/** `download_queue.add`/`download_queue.start`'s own plugin identity — the human-readable
 * `after.plugin.name` when the record carries it (always for an add; patched onto a start once
 * `start_download` has resolved the plugin), falling back to the raw namespace so even a
 * mid-download entry still says which plugin will handle it. */
function readPluginLabel(value: unknown): string | undefined {
  if (!value || typeof value !== "object") return undefined
  const record = value as { plugin?: unknown; plugin_namespace?: unknown }
  if (record.plugin && typeof record.plugin === "object") {
    const plugin = record.plugin as { name?: unknown; namespace?: unknown }
    if (typeof plugin.name === "string" && plugin.name) return plugin.name
    if (typeof plugin.namespace === "string" && plugin.namespace) return plugin.namespace
  }
  return typeof record.plugin_namespace === "string" && record.plugin_namespace ? record.plugin_namespace : undefined
}

/** `bookmark.add`/`bookmark.remove`'s own `after.page` — which specific page the bookmark was on. */
function readPage(value: unknown): number | undefined {
  if (value && typeof value === "object" && "page" in value) {
    const page = (value as { page: unknown }).page
    return typeof page === "number" ? page : undefined
  }
  return undefined
}

const BOOKMARK_ACTION_TYPES = new Set(["bookmark.add", "bookmark.remove"])

/** A ToC activity entry's `{ page, name }` side — `name` is the stored preset code
 *  (`characters2`), translated for display by the caller. */
function readTocPoint(value: unknown): { page: number; name: string } | undefined {
  if (!value || typeof value !== "object") return undefined
  const record = value as { page?: unknown; name?: unknown }
  if (typeof record.page !== "number" || typeof record.name !== "string") return undefined
  return { page: record.page, name: record.name }
}

const TOC_ACTION_TYPES = new Set([
  "archive.toc_add",
  "archive.toc_update",
  "archive.toc_remove",
])

/** `translation.settings_update`'s own `after.{provider,targetLanguage,lookaheadPages}` — never
 * the stored credential itself (FR-006), just the non-secret fields worth surfacing. */
function readTranslationSettingsSummary(
  t: TFunction,
  value: unknown,
): string | undefined {
  if (!value || typeof value !== "object") return undefined
  const a = value as { provider?: unknown; targetLanguage?: unknown; lookaheadPages?: unknown }
  const parts: string[] = []
  if (typeof a.provider === "string" && a.provider) parts.push(a.provider)
  if (typeof a.targetLanguage === "string" && a.targetLanguage) parts.push(a.targetLanguage)
  if (typeof a.lookaheadPages === "number") {
    parts.push(t("activity.translationLookaheadPages", { count: a.lookaheadPages }) ?? `预取 ${a.lookaheadPages} 页`)
  }
  return parts.length > 0 ? parts.join(" · ") : undefined
}

/** `translation.glossary_capture`/`glossary_edit`'s own `after.{sourceTerm,translation}`. */
function readGlossaryTranslation(value: unknown): string | undefined {
  if (!value || typeof value !== "object") return undefined
  const translation = (value as { translation?: unknown }).translation
  return typeof translation === "string" && translation ? translation : undefined
}

/** `translation.llm_call`'s own `after` (issue #100) — provider/model/page/token-usage/estimated
 * cost, everything `record_llm_call` (Rust) writes. */
export interface LlmCallAfter {
  provider?: string
  model?: string
  page?: number
  targetLanguage?: string
  promptTokens?: number
  cachedPromptTokens?: number
  cacheCreationTokens?: number
  completionTokens?: number
  totalTokens?: number
  providerLatencyMs?: number
  estimatedCostUsd?: number
}

export function readLlmCallAfter(value: unknown): LlmCallAfter | undefined {
  if (!value || typeof value !== "object") return undefined
  return value as LlmCallAfter
}

/** "deepseek · deepseek-v4-flash · en · 1,240 tokens (860 cached) · $0.0012" — every part is
 * independently optional since not every provider reports every field (see
 * `ActivityClientReportedInfo`'s own "not every provider reports the same shape" precedent). */
function llmCallSummary(t: TFunction, after: LlmCallAfter): string {
  const parts: string[] = []
  if (after.provider) parts.push(after.model ? `${after.provider} · ${after.model}` : after.provider)
  if (after.targetLanguage) parts.push(after.targetLanguage)
  if (typeof after.totalTokens === "number") {
    const cachedSuffix =
      typeof after.cachedPromptTokens === "number" && after.cachedPromptTokens > 0
        ? ` (${t("activity.llmCallCachedTokens", { count: after.cachedPromptTokens }) ?? `${after.cachedPromptTokens} 缓存`})`
        : ""
    parts.push(`${after.totalTokens.toLocaleString()} tokens${cachedSuffix}`)
  }
  if (typeof after.estimatedCostUsd === "number") {
    parts.push(`$${after.estimatedCostUsd.toFixed(4)}`)
  }
  return parts.join(" · ")
}

/** `archive.rating_update`'s own `before.rating`/`after.rating` — a bare `"rating:X"` tag string
 * or `null` (cleared/absent). */
function readRatingTag(value: unknown): string | null | undefined {
  if (value && typeof value === "object" && "rating" in value) {
    const rating = (value as { rating: unknown }).rating
    return typeof rating === "string" ? rating : null
  }
  return undefined
}

function readMemberTitles(value: unknown): Record<string, string> | undefined {
  if (!isRecord(value)) return undefined
  const titles: Record<string, string> = {}
  for (const [id, title] of Object.entries(value)) {
    if (typeof title === "string") titles[id] = title
  }
  return Object.keys(titles).length > 0 ? titles : undefined
}

/** One archive title in an activity description. On desktop the archive id lives in a tooltip;
 *  on phone the title is often truncated to nothing, so the id is shown underneath on its own
 *  line instead of behind a hard-to-discover long-press tooltip. */
function MemberTitle({ archiveId, title }: { archiveId: string; title?: string }) {
  const narrow = useIsNarrowViewport()
  if (!title) {
    return (
      <span className="activity-member-title">
        <span className="activity-member-hash">{archiveId}</span>
      </span>
    )
  }
  if (narrow) {
    return (
      <span className="activity-member-title">
        <span className="activity-member-title-text">{title}</span>
        <span className="activity-member-hash">{archiveId}</span>
      </span>
    )
  }
  return (
    <span className="activity-member-title">
      <Tooltip
        label={<span className="activity-member-hash">{archiveId}</span>}
        wrapperStyle={{ display: "inline-flex", maxWidth: "100%" }}
      >
        <span className="activity-member-title-text">{title}</span>
      </Tooltip>
    </span>
  )
}

/** Structured tag/member/title details for a metadata update or a create-with-members request. */
function MetadataChangeDetails({
  before,
  after,
  archiveTitles,
}: {
  before?: unknown
  after: unknown
  archiveTitles?: ReadonlyMap<string, string>
}) {
  const { t } = useTranslation()
  if (!isRecord(after)) return null
  const a = after
  const b = isRecord(before) ? before : {}
  const details: ReactNode[] = []

  const oldTitle =
    typeof b.title === "string" ? b.title : typeof b.name === "string" ? b.name : undefined
  const newTitle =
    typeof a.title === "string" ? a.title : typeof a.name === "string" ? a.name : undefined
  const titleChanged =
    (typeof a.title === "string" && typeof b.title === "string" && a.title !== b.title) ||
    (typeof a.name === "string" && typeof b.name === "string" && a.name !== b.name)
  if (titleChanged) {
    details.push(
      <div className="activity-change-line" key="title">
        <span className="activity-change-label">
          {t("activity.metadataTitleChanged", { from: oldTitle ?? "", to: newTitle ?? "" }) ??
            `标题：${oldTitle ?? ""} → ${newTitle ?? ""}`}
        </span>
      </div>,
    )
  }

  const memberTitles = readMemberTitles(a.member_titles)
  const memberTitle = (id: string) => memberTitles?.[id] ?? archiveTitles?.get(id)
  const addedTags = readStringArray(a.tags_added)
  const removedTags = readStringArray(a.tags_removed)
  if (addedTags.length > 0) {
    details.push(
      <div className="activity-change-line" key="tags-added">
        <span className="activity-change-label">
          {t("activity.metadataTagsAdded", { count: addedTags.length }) ?? `添加了 ${addedTags.length} 个标签`}
        </span>
        <NamespacedTagGroups tags={addedTags} />
      </div>,
    )
  }
  if (removedTags.length > 0) {
    details.push(
      <div className="activity-change-line" key="tags-removed">
        <span className="activity-change-label">
          {t("activity.metadataTagsRemoved", { count: removedTags.length }) ??
            `移除了 ${removedTags.length} 个标签`}
        </span>
        <NamespacedTagGroups tags={removedTags} />
      </div>,
    )
  }

  const membersAdded = readStringArray(a.members_added)
  const membersRemoved = readStringArray(a.members_removed)
  const memberLine = (ids: string[], key: string, kind: "added" | "removed") => {
    if (ids.length === 0) return null
    return (
      <div className="activity-change-line" key={key}>
        <span className="activity-change-label">
          {kind === "added"
            ? (t("activity.metadataMembersAdded", { count: ids.length }) ?? `添加了 ${ids.length} 个成员`)
            : (t("activity.metadataMembersRemoved", { count: ids.length }) ?? `移除了 ${ids.length} 个成员`)}
        </span>
        <span className="activity-member-list">
          {ids.map((id) => (
            <span className="activity-member" key={id}>
              <MemberTitle archiveId={id} title={memberTitle(id)} />
            </span>
          ))}
        </span>
      </div>
    )
  }
  const addedMembersLine = memberLine(membersAdded, "members-added", "added")
  if (addedMembersLine) details.push(addedMembersLine)
  const removedMembersLine = memberLine(membersRemoved, "members-removed", "removed")
  if (removedMembersLine) details.push(removedMembersLine)

  const chapterChanges = Array.isArray(a.chapter_names_changed)
    ? (a.chapter_names_changed as Array<{ id?: unknown; title?: unknown; from?: unknown; to?: unknown }>)
    : []
  if (chapterChanges.length > 0) {
    details.push(
      <div className="activity-change-line" key="chapters">
        <span className="activity-change-label">
          {t("activity.metadataChaptersChangedCount", { count: chapterChanges.length }) ??
            `修改了 ${chapterChanges.length} 个章节名`}
        </span>
        <span className="activity-member-list activity-change-list-stack">
          {chapterChanges.map((change, index) => {
            const id = typeof change.id === "string" ? change.id : undefined
            const title =
              (typeof change.title === "string" && change.title !== "" ? change.title : undefined) ??
              (id ? archiveTitles?.get(id) : undefined)
            const from =
              typeof change.from === "string" && change.from !== "" ? change.from : "—"
            const to = typeof change.to === "string" ? change.to : ""
            return (
              <span className="activity-change-item" key={`${id ?? "chapter"}-${index}`}>
                {id && <MemberTitle archiveId={id} title={title} />}
                <span className="activity-chapter-change">
                  {from} → {to}
                </span>
              </span>
            )
          })}
        </span>
      </div>,
    )
  }

  if (details.length === 0) return null
  return <div className="activity-metadata-details">{details}</div>
}

/** `metadata_plugin.autorun`'s per-plugin runs: which plugins ran, their arguments and outcome. */
function metadataPluginsSummary(t: TFunction, after: unknown): string | undefined {
  if (!isRecord(after) || !Array.isArray(after.plugins)) return undefined
  const rows = after.plugins.filter(isRecord)
  if (rows.length === 0) return undefined
  const parts = rows.map((run) => {
    const name = String(run.name ?? run.namespace ?? "?")
    const args = isRecord(run.customargs)
      ? Object.entries(run.customargs)
          .filter(([, value]) => value !== null && value !== undefined && value !== "")
          .map(([key, value]) => `${key}=${typeof value === "string" ? value : JSON.stringify(value)}`)
      : []
    const argsSuffix = args.length > 0 ? ` (${args.join(", ")})` : ""
    const outcome = String(run.outcome ?? "ok")
    const state =
      outcome === "ok"
        ? ""
        : ` [${outcome}${typeof run.error === "string" && run.error ? `: ${run.error}` : ""}]`
    return `${name}${argsSuffix}${state}`
  })
  return t("activity.metadataPluginsRun", { plugins: parts.join("; ") }) ?? `已运行元数据插件：${parts.join("; ")}`
}

/** A resource title, linked to its real page when `targetLink` has one, plain text otherwise. */
function isRecord(value: unknown): value is Record<string, unknown> {
  return typeof value === "object" && value !== null && !Array.isArray(value)
}

/** The library check's report (spec 036): how much it put right, summed over every index. */
function libraryReconcileSummary(t: TFunction, after: unknown): string | undefined {
  if (!isRecord(after)) return undefined
  let missing = 0
  let extra = 0
  const diffs = [
    ...(isRecord(after.per_index) ? Object.values(after.per_index) : []),
    after.reverse_index,
  ]
  for (const diff of diffs) {
    if (!isRecord(diff)) continue
    if (typeof diff.missing === "number") missing += diff.missing
    if (typeof diff.extra === "number") extra += diff.extra
  }
  const dangling = Array.isArray(after.dangling_removed) ? after.dangling_removed.length : 0
  return t("activity.libraryReconcileSummary", { fixed: missing + extra, missing, extra, dangling })
}

function TargetTitle({ entry, title }: { entry: ActivityEntry; title: string }) {
  const narrow = useIsNarrowViewport()
  if (isDeletionActionType(entry.action_type)) return <>{title}</>
  const href = targetLink(entry.target.kind, entry.target.id, entry.target.label, entry.after, entry.action_type)
  if (!href) return <>{title}</>
  // `target.exists === false`: keep the real `<Link>`/`href` (hover/copy-link still work), just
  // suppress the click's navigation — a deleted target would only ever 404.
  const link = (
    <Link
      to={href}
      style={{ textDecoration: entry.target.exists === false ? "line-through" : undefined }}
      onClick={(e) => {
        e.stopPropagation()
        if (entry.target.exists === false) e.preventDefault()
      }}
    >
      {title}
    </Link>
  )
  const targetId =
    (entry.target.kind === "archive" || entry.target.kind === "tankoubon") && entry.target.id
      ? entry.target.id
      : null
  if (!targetId) return link
  return (
    <span className="activity-target-title">
      {narrow ? (
        <>
          {link}
          <span className="activity-member-hash">{targetId}</span>
        </>
      ) : (
        <Tooltip
          label={<span className="activity-member-hash">{targetId}</span>}
          wrapperStyle={{ display: "inline-flex", maxWidth: "100%" }}
        >
          {link}
        </Tooltip>
      )}
    </span>
  )
}

/** `settings.update`/`plugin.*` entries have no per-resource title — these get the action's own
 * translated name linked to the specific accordion `targetLink` resolves for it. */
const SECTION_LINK_ONLY_KINDS = new Set(["settings", "plugin"])

function SectionLink({ entry }: { entry: ActivityEntry }) {
  const { t } = useTranslation()
  const label = actionTypeLabel(t, entry.action_type)
  const href = targetLink(entry.target.kind, entry.target.id, entry.target.label, entry.after)
  if (!href) return <>{label}</>
  return (
    <Link to={href} onClick={(e) => e.stopPropagation()}>
      {label}
    </Link>
  )
}

/** Bulk queue actions whose stored target label is the server's English `"<n> items"`. */
const BULK_QUEUE_ACTION_TYPES = new Set(["download_queue.delete", "download_queue.bulk_start"])

/** What the "操作内容" column shows for one entry: a fixed description for whole-database actions,
 * "A 重命名为 B" for renames, "已删除 X" for deletions, else the target's title, linked if possible. */
export function OperationDescription({
  entry,
  archiveTitles,
}: {
  entry: ActivityEntry
  /** Resolved titles for member archive ids referenced by a Tankoubon history entry. */
  archiveTitles?: ReadonlyMap<string, string>
}) {
  const { t } = useTranslation()

  if (hasNoTarget(entry.action_type)) {
    return <>{t(`activity.operationFixed.${entry.action_type}`, { defaultValue: entry.action_type }) ?? entry.action_type}</>
  }

  const rawTitle = entry.target.label ?? entry.target.id
  const queueItemCount = BULK_QUEUE_ACTION_TYPES.has(entry.action_type) ? rawTitle?.match(/^(\d+) items$/)?.[1] : undefined
  const title = queueItemCount
    ? (t("activity.queueItemCount", { count: Number(queueItemCount) }) ?? rawTitle)
    : entry.target.kind === "plugin" && rawTitle && rawTitle in PLUGIN_TYPE_LABEL_KEYS
      ? (t(PLUGIN_TYPE_LABEL_KEYS[rawTitle]) ?? rawTitle)
      : rawTitle
  if (!title) {
    if (entry.target.kind && SECTION_LINK_ONLY_KINDS.has(entry.target.kind)) return <SectionLink entry={entry} />
    return <>—</>
  }

  if (RENAME_ACTION_TYPES.has(entry.action_type)) {
    const oldName = readName(entry.before)
    const newName = readName(entry.after) ?? title
    if (oldName && oldName !== newName) {
      return (
        <>
          {t("activity.renamePrefix", { from: oldName })}
          <TargetTitle entry={entry} title={newName} />
        </>
      )
    }
    return <TargetTitle entry={entry} title={newName} />
  }

  if (isDeletionActionType(entry.action_type)) {
    return <>{t("activity.deletedTarget", { title }) ?? `已删除 ${title}`}</>
  }

  const replaced = replacedRevisions(entry)
  if (replaced.length > 0) {
    return (
      <>
        <TargetTitle entry={entry} title={title} />
        <span style={{ opacity: 0.7 }}>
          {" — "}
          {t("activity.replacedRevisions", {
            titles: replaced
              .map((r) => (r.source ? `${r.title ?? r.archive_id} (${r.source})` : (r.title ?? r.archive_id)))
              .join("、"),
          })}
        </span>
      </>
    )
  }

  if (DOWNLOAD_QUEUE_URL_ACTION_TYPES.has(entry.action_type)) {
    const url = readUrl(entry.after)
    const pluginLabel = readPluginLabel(entry.after)
    const pluginSuffix = pluginLabel ? <span style={{ opacity: 0.55 }}> · {pluginLabel}</span> : null
    if (url && url !== title) {
      return (
        <>
          <TargetTitle entry={entry} title={title} />{" "}
          <a href={url} target="_blank" rel="noreferrer" onClick={(e) => e.stopPropagation()} style={{ opacity: 0.65 }}>
            ({url})
          </a>
          {pluginSuffix}
        </>
      )
    }
    if (pluginSuffix) {
      return (
        <>
          <TargetTitle entry={entry} title={title} />
          {pluginSuffix}
        </>
      )
    }
  }

  if (entry.action_type === "archive.read_state") {
    const state = (entry.after as { state?: string } | null)?.state
    const before = entry.before as { progress?: number } | null
    if (state === "read" || state === "unread" || state === "restart") {
      return (
        <>
          <TargetTitle entry={entry} title={title} />
          {": "}
          {t(`activity.readState.${state}`, { page: before?.progress ?? 0 })}
        </>
      )
    }
  }

  if (entry.action_type === "archive.rating_update" || entry.action_type === "tankoubon.rating_update") {
    const newRatingTag = readRatingTag(entry.after)
    const oldRatingTag = readRatingTag(entry.before)
    const newRating = newRatingTag ? parseRating(newRatingTag.slice("rating:".length)) : null
    const oldRating = oldRatingTag ? parseRating(oldRatingTag.slice("rating:".length)) : null
    if (newRating != null || oldRating != null) {
      return (
        <span style={{ display: "inline-flex", alignItems: "center", gap: 6 }}>
          <TargetTitle entry={entry} title={title} />
          {": "}
          {oldRating != null && (
            <>
              <StarRatingDisplay rating={oldRating} size={14} />
              <i className="fa fa-arrow-right" aria-hidden="true" style={{ fontSize: "0.75em", opacity: 0.65 }}></i>
            </>
          )}
          {newRating != null ? (
            <StarRatingDisplay rating={newRating} size={14} />
          ) : (
            t("activity.ratingRemoved") ?? "移除了评分"
          )}
        </span>
      )
    }
  }

  if (entry.action_type === "tankoubon.member_split") {
    const sourceId = readMemberArchiveId(entry.after) ?? readMemberArchiveId(entry.before)
    const source =
      readMemberArchiveTitle(entry.after) ?? (sourceId ? archiveTitles?.get(sourceId) : undefined) ?? sourceId ?? ""
    const after = (entry.after ?? {}) as { members_added?: unknown; member_titles?: unknown }
    const added = Array.isArray(after.members_added)
      ? after.members_added.filter((id): id is string => typeof id === "string")
      : []
    const titles = (after.member_titles && typeof after.member_titles === "object"
      ? after.member_titles
      : {}) as Record<string, unknown>
    const volumes = added
      .map((id) => (typeof titles[id] === "string" ? (titles[id] as string) : archiveTitles?.get(id) ?? id))
      .join("、")
    return (
      <>
        <TargetTitle entry={entry} title={title} />
        {" — "}
        {t("activity.tankoubonMemberSplit", { archive: source, count: added.length, volumes })}
      </>
    )
  }

  if (
    entry.action_type === "archive.duplicate_pages_delete" ||
    entry.action_type === "tankoubon.member_replace"
  ) {
    const beforePages = readNumber(entry.before, "page_count")
    const afterPages = readNumber(entry.after, "page_count")
    const removed = readNumber(entry.after, "removed_page_count")
    if (entry.action_type === "archive.duplicate_pages_delete") {
      return (
        <>
          <TargetTitle entry={entry} title={title} />
          {" — "}
          {t("activity.duplicatePagesDeleted", {
            pages: removed ?? 0,
            before: beforePages ?? 0,
            after: afterPages ?? 0,
          })}
        </>
      )
    }
    const payload = entry.after
    const archiveId = readMemberArchiveId(payload) ?? readMemberArchiveId(entry.before)
    const archiveLabel =
      readMemberArchiveTitle(payload) ??
      readMemberArchiveTitle(entry.before) ??
      (archiveId ? archiveTitles?.get(archiveId) : undefined) ??
      archiveId ??
      ""
    if (removed !== undefined) {
      return (
        <>
          <TargetTitle entry={entry} title={title} />
          {" — "}
          {t("activity.tankoubonMemberDuplicatePagesDeleted", {
            archive: archiveLabel,
            pages: removed,
            before: beforePages ?? 0,
            after: afterPages ?? 0,
          })}
        </>
      )
    }
    return (
      <>
        <TargetTitle entry={entry} title={title} />
        {" — "}
        {t("activity.tankoubonMemberReplaced", {
          archive: archiveLabel,
          before: beforePages ?? 0,
          after: afterPages ?? 0,
        })}
      </>
    )
  }

  if (
    entry.action_type === "archive.metadata_update" ||
    entry.action_type === "tankoubon.metadata_update" ||
    entry.action_type === "tankoubon.create"
  ) {
    const details =
      isRecord(entry.after) &&
      (entry.action_type !== "tankoubon.create" ||
        Array.isArray(entry.after.members_added) ||
        Array.isArray(entry.after.tags_added)) ? (
        <MetadataChangeDetails before={entry.before} after={entry.after} archiveTitles={archiveTitles} />
      ) : null
    if (details) {
      return (
        <>
          <TargetTitle entry={entry} title={title} />
          {details}
        </>
      )
    }
  }

  if (BOOKMARK_ACTION_TYPES.has(entry.action_type)) {
    const page = readPage(entry.after)
    if (page != null) {
      return (
        <>
          <TargetTitle entry={entry} title={title} />
          {" — "}
          {t("bookmarks.pageLabel", { page })}
        </>
      )
    }
  }

  if (entry.action_type === "library.reconcile") {
    const summary = libraryReconcileSummary(t, entry.after)
    if (summary) return <>{summary}</>
  }

  if (entry.action_type === "library.missing_volumes" && isRecord(entry.after)) {
    const after = entry.after
    const count = (v: unknown) => (Array.isArray(v) ? v.length : 0)
    if (typeof after.missing_total === "number") {
      return (
        <>
          {t("activity.missingVolumesSummary", {
            total: after.total,
            series: count(after.series),
            missing: after.missing_total,
            searches: count(after.searches),
            pages: count(after.pages),
          })}
        </>
      )
    }
    return <>{t("activity.missingVolumesFailedSummary", { total: after.total })}</>
  }

  if (entry.action_type === "library.upgrade_036" && isRecord(entry.after)) {
    const hidden = typeof entry.after.previously_hidden === "number" ? entry.after.previously_hidden : 0
    const file = typeof entry.after.backup_file === "string" ? entry.after.backup_file : ""
    return <>{t("activity.libraryUpgradeSummary", { hidden, file })}</>
  }

  if (entry.action_type === "translation.settings_update") {
    const summary = readTranslationSettingsSummary(t, entry.after)
    if (summary) return <>{summary}</>
  }

  if (entry.action_type === "translation.llm_call") {
    const after = readLlmCallAfter(entry.after)
    if (after) {
      const pageTitle =
        typeof after.page === "number" ? t("bookmarks.pageLabel", { page: after.page }) : title
      return (
        <>
          <TargetTitle entry={entry} title={pageTitle ?? title} />
          {" — "}
          {llmCallSummary(t, after)}
        </>
      )
    }
  }

  if (
    entry.action_type === "translation.glossary_capture" ||
    entry.action_type === "translation.glossary_edit"
  ) {
    const translation = readGlossaryTranslation(entry.after)
    if (translation) {
      return (
        <>
          <TargetTitle entry={entry} title={title} />
          {" → "}
          {translation}
        </>
      )
    }
  }

  if (
    entry.action_type === "tankoubon.member_add" ||
    entry.action_type === "tankoubon.member_remove"
  ) {
    const payload =
      entry.action_type === "tankoubon.member_add" ? entry.after : entry.before
    const archiveId = readMemberArchiveId(payload)
    const archiveLabel =
      readMemberArchiveTitle(payload) ??
      (archiveId ? archiveTitles?.get(archiveId) : undefined) ??
      archiveId
    if (archiveLabel) {
      return (
        <>
          <TargetTitle entry={entry} title={title} />
          {" — "}
          {entry.action_type === "tankoubon.member_add"
            ? t("activity.tankoubonMemberAddedPrefix") ?? "添加了成员 "
            : t("activity.tankoubonMemberRemovedPrefix") ?? "移除了成员 "}
          {archiveId ? (
            <MemberTitle
              archiveId={archiveId}
              title={
                readMemberArchiveTitle(payload) ?? archiveTitles?.get(archiveId) ?? undefined
              }
            />
          ) : (
            archiveLabel
          )}
        </>
      )
    }
  }

  if (entry.action_type === "metadata_plugin.autorun") {
    const summary = metadataPluginsSummary(t, entry.after)
    if (summary) return <>{summary}</>
  }

  if (TOC_ACTION_TYPES.has(entry.action_type)) {
    const before = readTocPoint(entry.before)
    const after = readTocPoint(entry.after)
    const point = after ?? before
    if (point) {
      const name = displayTocName(point.name, t)
      const pageLabel = (page: number) => t("bookmarks.pageLabel", { page })
      // A move is a single `toc_update` with both sides; add/remove only carry one.
      const detail =
        before && after && before.page !== after.page
          ? `${name} · ${pageLabel(before.page)} → ${pageLabel(after.page)}`
          : `${name} · ${pageLabel(point.page)}`
      return (
        <>
          <TargetTitle entry={entry} title={title} />
          {" — "}
          {detail}
        </>
      )
    }
  }

  return <TargetTitle entry={entry} title={title} />
}
