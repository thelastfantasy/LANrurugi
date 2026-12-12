import type { TFunction } from "i18next"
import type { MouseEvent } from "react"
import { useState } from "react"
import { useTranslation } from "react-i18next"
import { FaCircleInfo } from "react-icons/fa6"

import type { ArchiveMetadata } from "@/api/types"
import { ImagePlaceholder, Tooltip } from "@/components/common-ui/Display"
import { isPlainLinkClick,Link } from "@/components/common-ui/Link"
import { FormatBadge, StatusIcon, UpdateBadge } from "@/components/Display"
import { fullTitleOverlayStyle, useFullTitle } from "@/hooks/useFullTitle"
import { useLongPress } from "@/hooks/useLongPress"
import { routes } from "@/lib/routes"
import { manualTagSet } from "@/lib/tagFormat"
import { isBookExtension } from "@/lib/utils/bookFormats"
import { coverUrl } from "@/lib/utils/coverUrl"
import { highlightText } from "@/lib/utils/highlightText"
import { isTankoubonId } from "@/lib/utils/isTankoubonId"

import { type MatchReasonMember,memberLabel, memberParts } from "./matchReason"
import { TagLine } from "./TagLine"
import type { ContextMenuTrigger } from "./types"



/** File format (e-books only) and status badges — new and read are mutually exclusive (a
 * Tankoubon can show both plus its own mark); read threshold is >85%. */
function StatusIcons({ archive }: { archive: ArchiveMetadata }) {
  const { t } = useTranslation()
  const isTank = isTankoubonId(archive.arcid)
  // The furthest page, not the current one: re-reading a finished work from the start keeps it read.
  const furthest = Math.max(archive.furthest_page ?? 0, archive.progress)
  const isRead = archive.pagecount > 0 && furthest / archive.pagecount > 0.85
  const showNew = archive.isnew
  const showCrown = isRead && (isTank || !showNew)
  // No legacy equivalent, so no mutual-exclusion with the other badges.
  const showPatch = archive.has_patch === true
  const damaged = archive.damaged === true

  const isBook = isBookExtension(archive.extension)
  if (!showNew && !showCrown && !isTank && !showPatch && !isBook && !damaged) return null
  return (
    <>
      {damaged && <StatusIcon kind="damaged" title={t("library.damaged") ?? undefined} />}
      {isBook && <FormatBadge extension={archive.extension} />}
      {showNew && <StatusIcon kind="new" title={t("library.new") ?? undefined} />}
      {showCrown && <StatusIcon kind="read" title={t("common.read") ?? undefined} />}
      {isTank && <StatusIcon kind="tankoubon" title={t("library.tankoubon") ?? undefined} />}
      {showPatch && <StatusIcon kind="patch" title={t("library.hasAPagePatch") ?? undefined} />}
    </>
  )
}

/** A Tankoubon shows the 3-part `progress/pagecount/archive_count` form; a plain archive shows
 * the 2-part form. */
function PageCountBadge({ archive }: { archive: ArchiveMetadata }) {
  const { t } = useTranslation()
  if (archive.pagecount <= 0) return null
  const isTank = isTankoubonId(archive.arcid) && archive.archive_count != null
  return (
    <div className="isnew">
      <sup title={(isTank ? t("library.tankoubonPageCount") : t("library.pageCount")) ?? undefined}>
        {isTank
          ? `${archive.progress}/${archive.pagecount}/${archive.archive_count}`
          : `${archive.progress}/${archive.pagecount}`}
      </sup>
    </div>
  )
}

/** Why a Tankoubon is in this result set: its own record did not match, these members did.
 *  Naming them beats a generic "matched via members" — the whole point is which volumes. */
function matchReasonText(
  members: MatchReasonMember[],
  t: TFunction,
): string {
  const names = members.map(memberLabel).join("、")
  return t("library.tankMatchedThroughMembers", { members: names })
}

/** The same as a tooltip: the explanation, then one volume per line — a run-on list of long
 *  titles joined by 、 was unreadable. */
function MatchReason({ members, t }: { members: MatchReasonMember[]; t: TFunction }) {
  return (
    <div style={{ textAlign: "left" }}>
      <div>{t("library.tankMatchedThroughMembersHeading")}</div>
      <ul style={{ margin: "4px 0 0", paddingLeft: "1.2em" }}>
        {members.map((m, i) => {
          const parts = memberParts(m)
          return (
          <li key={i} style={{ listStyle: "disc" }}>
            {/* The archive's own name is bold — it is the one thing a reader is looking for;
                the chapter name the tankoubon gave it follows in normal weight. */}
            <strong>{parts.lead}</strong>
            {parts.rest ? ` — ${parts.rest}` : null}
          </li>
          )
        })}
      </ul>
    </div>
  )
}

/** Thumbnail URLs that have loaded at least once this session. A remounted card (the carousel
 * collapsed and reopened, a page revisited) starts from these instead of flashing the "wait warmly"
 * placeholder over an image the browser already has. */
const loadedThumbs = new Set<string>()

/** Mirrors legacy's thumbnail card markup so the copied theme CSS styles it identically.
 * Right-click opens `ArchiveContextMenu`; multi-select mode overlays a checkbox instead. */
export function ArchiveCard({
  archive,
  multiSelect,
  selected,
  cropThumbs,
  onToggleSelect,
  onContextMenu,
  onOpen,
  onSearchTag,
  highlightQuery,
}: {
  archive: ArchiveMetadata
  multiSelect: boolean
  selected: boolean
  cropThumbs: boolean
  /** `range`: Shift was held (select or deselect everything since the last toggled card). */
  onToggleSelect: (id: string, range?: boolean) => void
  onContextMenu: (e: ContextMenuTrigger, archive: ArchiveMetadata) => void
  onOpen: (id: string) => void
  onSearchTag: (namespacedTag: string) => void
  /** Space-separated keywords to `<mark>` inside the title, e.g. from a search box. */
  highlightQuery?: string
}) {
  const { t } = useTranslation()
  const id = archive.arcid
  const thumbSrc = coverUrl(archive)
  const [thumbLoaded, setThumbLoaded] = useState(() => loadedThumbs.has(thumbSrc))
  const [thumbFailed, setThumbFailed] = useState(false)
  // Touch opens the menu on our own long-press timing; right-click stays on `onContextMenu`.
  const [cardEl, setCardEl] = useState<HTMLDivElement | null>(null)
  useLongPress(cardEl, (_, e) => onContextMenu(e, archive), { blockContextMenu: () => true })
  // A title cut off at two lines is shown whole, laid over the cover, while the card is hovered
  // (mouse) or pressed (touch) anywhere but its tag line. `null` = folded; else the card's own
  // background, so the overlay matches every theme and the selected-card highlight. It takes the
  // title's own box (not the whole row, which also holds the status icons) so the lines wrap and
  // centre exactly where the folded title's did.
  const { titleRef, overlay: fullTitle, handlers: fullTitleHandlers } = useFullTitle<HTMLAnchorElement>(".id4")

  function handleOpen(e: MouseEvent) {
    // In selection mode Shift-click selects a range rather than opening a new window.
    if (multiSelect && e.shiftKey && e.button === 0 && !e.ctrlKey && !e.metaKey && !e.altKey) {
      e.preventDefault()
      onToggleSelect(id, true)
      return
    }
    // Let the browser keep its own link gestures — Ctrl/Cmd/Shift for a new tab/window, Alt for
    // Firefox's save-link — and ignore a click that only ended a text selection, which is what
    // Alt-dragging part of the title produces.
    if (!isPlainLinkClick(e)) return
    e.preventDefault()
    if (multiSelect) {
      onToggleSelect(id)
    } else {
      onOpen(id)
    }
  }


  return (
    <div
      ref={setCardEl}
      className={`id1${selected ? " msm-selected" : ""}`}
      // Shift-click is a range pick here; without this the browser also selects the text between.
      onMouseDown={multiSelect ? (e) => e.shiftKey && e.preventDefault() : undefined}
      id={id}
      data-page-peek={id}
      onContextMenu={(e) => onContextMenu(e, archive)}
      {...fullTitleHandlers}
    >
      <div
        className="id2"
        style={{ display: "flex", alignItems: "baseline", justifyContent: "center", gap: 2, position: "relative" }}
      >
        {fullTitle !== null && (
          // An `a` so the theme's `div.id2 a` colour and weight apply; the clamp is undone inline.
          <a
            aria-hidden="true"
            style={{ ...fullTitleOverlayStyle(fullTitle), top: 0, overflow: "visible", WebkitLineClamp: "unset" }}
          >
            {highlightText(archive.title, highlightQuery)}
          </a>
        )}
        <Link
          ref={titleRef}
          to={routes.reader(id)}
          title={archive.title}
          onClick={handleOpen}
          style={{ flex: "0 1 auto", minWidth: 0 }}
        >
          {highlightText(archive.title, highlightQuery)}
        </Link>
        {/* One flex row for every mark: they centre on each other instead of each finding its
            own baseline inside the title line. */}
        <span
          className="status-icons"
          style={{ display: "inline", whiteSpace: "nowrap", flexShrink: 0 }}
        >
          <StatusIcons archive={archive} />
          <UpdateBadge id={archive.arcid} />
        {/* `openOnTap`: the icon sits inside the card link, whose pointer cursor it inherits, but is
            decorative itself — a tap can only mean "show me the reason". */}
        {archive.match_reason?.kind === "members" && (
          <Tooltip openOnTap wrapperStyle={{ display: "inline-block", verticalAlign: "middle", whiteSpace: "nowrap", lineHeight: 1 }} label={<MatchReason members={archive.match_reason.members} t={t} />}>
            <span
              className="match-reason-icon archive-mark"
              // Focusable so the tooltip is reachable without a mouse; the icon itself is
              // decorative and the text lives in the tooltip.
              tabIndex={0}
              role="img"
              aria-label={matchReasonText(archive.match_reason.members, t)}
            >
              <FaCircleInfo size="1em" aria-hidden="true" />
            </span>
          </Tooltip>
          )}
        </span>
      </div>
      {/* A damaged file is greyed out: it is in the library but cannot be read (#291). */}
      <div
        className={cropThumbs ? "id3" : "id3 nocrop"}
        style={{ position: "relative", opacity: archive.damaged ? 0.5 : undefined }}
      >
        {multiSelect && (
          <input
            type="checkbox"
            checked={selected}
            readOnly
            onClick={(e) => onToggleSelect(id, e.shiftKey)}
            style={{ position: "absolute", top: 6, left: 6, zIndex: 1, width: 20, height: 20 }}
          />
        )}
        <Link to={routes.reader(id)} title={archive.title} onClick={handleOpen}>
          {!thumbLoaded && !thumbFailed && <ImagePlaceholder className="image-placeholder--cover" />}
          <img
            src={thumbFailed ? "/legacy/img/noThumb.png" : thumbSrc}
            alt={archive.title}
            // `decoding="async"` only: decoding off the main thread keeps one large JPEG/WebP from
            // stalling the images behind it. Deliberately *not* `loading="lazy"` — this element is
            // `display: none` until it has loaded, and a hidden lazy image is exactly the case
            // browsers defer indefinitely, which left cards spinning instead of loading.
            decoding="async"
            style={thumbLoaded || thumbFailed ? undefined : { display: "none" }}
            onLoad={() => {
              loadedThumbs.add(thumbSrc)
              setThumbLoaded(true)
            }}
            onError={() => setThumbFailed(true)}
          />
        </Link>
      </div>
      <div className="id4">
        <PageCountBadge archive={archive} />
        <TagLine tags={archive.tags} manualTags={manualTagSet(archive.manual_tags)} onSearchTag={onSearchTag} />
      </div>
    </div>
  )
}
