import type { MouseEvent } from "react"
import { useState } from "react"
import { useTranslation } from "react-i18next"

import type { ArchiveMetadata } from "@/api/types"
import { ImagePlaceholder } from "@/components/common-ui/Display"
import { isPlainLinkClick,Link } from "@/components/common-ui/Link"
import { fullTitleOverlayStyle, useFullTitle } from "@/hooks/useFullTitle"
import { useLongPress } from "@/hooks/useLongPress"
import { routes } from "@/lib/routes"
import { manualTagSet } from "@/lib/tagFormat"
import { coverUrl } from "@/lib/utils/coverUrl"
import { highlightText } from "@/lib/utils/highlightText"
import { isTankoubonId } from "@/lib/utils/isTankoubonId"

import { ArchiveMarks } from "./ArchiveMarks"
import { TagLine } from "./TagLine"
import type { ContextMenuTrigger } from "./types"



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
      </div>
      <ArchiveMarks archive={archive} />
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
