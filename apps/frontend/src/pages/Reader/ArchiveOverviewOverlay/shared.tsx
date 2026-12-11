import type { MouseEvent } from "react"
import { useEffect, useLayoutEffect, useState } from "react"
import { useTranslation } from "react-i18next"

import { PopupMenu, PopupMenuItem, PopupMenuSeparator } from "@/components/common-ui/Display"
import { Select } from "@/components/common-ui/Form"
import {
  displayTocName,
  isReservedTocIdentifier,
  numberedTocIdentifier,
  type NumberedTocKind,
  TOC_CHAPTER_COUNT,
  TOC_IDENTIFIER_TABLE_OF_CONTENTS,
  TOC_NUMBERED_COUNT,
} from "@/lib/utils/tocValidation"
import { Z_OVERLAY_BACKDROP, Z_OVERLAY_CONTENT } from "@/theme"

// Mounted-`ChapterActionMenu` count — lets `PageLightbox`'s Escape handler skip closing itself
// when a menu is open above it.
export let openChapterActionMenuCount = 0

export function incrementOpenChapterActionMenuCount(delta: 1 | -1) {
  openChapterActionMenuCount += delta
}

/** Each ToC entry's page span; `count` includes the start page itself. */
export function tocChapterSpans(toc: { page: number; name: string }[], totalPages: number): { page: number; name: string; count: number }[] {
  const sorted = [...toc].sort((a, b) => a.page - b.page)
  return sorted.map((entry, i) => ({
    ...entry,
    count: (sorted[i + 1]?.page ?? totalPages + 1) - entry.page,
  }))
}

/** Which chapter a page belongs to, plus `isStart` and this page's 1-based `ordinal` in it. */
export function chapterForPage(
  spans: { page: number; name: string; count: number }[],
  page: number,
): { page: number; name: string; count: number; isStart: boolean; ordinal: number } | undefined {
  const span = [...spans].filter((c) => c.page <= page).sort((a, b) => b.page - a.page)[0]
  return span ? { ...span, isStart: span.page === page, ordinal: page - span.page + 1 } : undefined
}

// Deterministic string hash — same chapter name, same swatch color.
export function hashString(s: string): number {
  let h = 0
  for (let i = 0; i < s.length; i++) h = (h * 31 + s.charCodeAt(i)) >>> 0
  return h
}

/** Deterministic swatch color; lightness picked for contrast against the theme's background. */
export function chapterSwatchColor(name: string, onDark: boolean): string {
  const hue = hashString(name) % 360
  return onDark ? `hsl(${hue}, 55%, 62%)` : `hsl(${hue}, 55%, 40%)`
}

/** Rough luminance check — only needs to pick the right side per theme background. */
export function isDarkColor(css: string): boolean {
  const m = css.match(/\d+/g)
  if (!m || m.length < 3) return false
  const [r, g, b] = m.map(Number)
  return (0.299 * r + 0.587 * g + 0.114 * b) / 255 < 0.5
}

/** Anchors the popup's top-right corner to `anchor`'s bottom-right, clamped inside `#archivePagesOverlay`. */
export function anchorPopupToOverviewModal(anchor: DOMRect, width: number, height: number): { top: number; left: number } {
  const margin = 8
  const bounds = document.getElementById("archivePagesOverlay")?.getBoundingClientRect()
  const minLeft = (bounds?.left ?? 0) + margin
  const maxLeft = (bounds?.right ?? window.innerWidth) - width - margin
  const minTop = (bounds?.top ?? 0) + margin
  const maxTop = (bounds?.bottom ?? window.innerHeight) - height - margin
  return {
    left: Math.max(minLeft, Math.min(anchor.right - width, maxLeft)),
    top: Math.max(minTop, Math.min(anchor.bottom, maxTop)),
  }
}

/** Two-pass measure-then-reposition: first render off-screen, then recompute from the measured
 * real size before paint. */
export function useAnchoredMenuPosition(anchor: DOMRect) {
  const [menuEl, setMenuEl] = useState<HTMLUListElement | null>(null)
  const [pos, setPos] = useState<{ top: number; left: number }>({ top: -9999, left: -9999 })

  useLayoutEffect(() => {
    if (!menuEl) return
    const rect = menuEl.getBoundingClientRect()
    // eslint-disable-next-line react-hooks/set-state-in-effect
    setPos(anchorPopupToOverviewModal(anchor, rect.width, rect.height))
    // eslint-disable-next-line react-hooks/exhaustive-deps
  }, [menuEl, anchor.top, anchor.left, anchor.right, anchor.bottom])
  return { setMenuEl, pos }
}

/** The quick-add chapter presets (封面/封底/目录/彩页…), shared by the popover, the lightbox and the
 * phone sheet, each stored as its code and translated when shown; the numbered ones (第N章,
 * 描き下ろしN, おまけN, 人物介绍N) come after them, see [`useNumberedTocPresets`]. */
export function useQuickTocPresets(): { icon: string; title: string; value: string }[] {
  const { t } = useTranslation()
  const preset = (icon: string, code: string) => ({ icon, title: displayTocName(code, t), value: code })
  return [
    preset("fa-file-image", "cover"),
    preset("fa-file-image", "backcover"),
    preset("fa-list", TOC_IDENTIFIER_TABLE_OF_CONTENTS),
    preset("fa-palette", "color"),
    preset("fa-image", "illust"),
    preset("fa-pen-nib", "afterword"),
    preset("fa-forward", "nextvol"),
    preset("fa-bullhorn", "ads"),
    preset("fa-book-open", "catalog"),
    preset("fa-stamp", "colophon"),
  ]
}

/** The numbered presets: which, how many the menus list, their icon and the menu's placeholder. */
export function useNumberedTocPresets(): { kind: NumberedTocKind; count: number; icon: string; label: string }[] {
  const { t } = useTranslation()
  return [
    { kind: "chapter", count: TOC_CHAPTER_COUNT, icon: "fa-book-medical", label: t("reader.chapter") },
    { kind: "kakioroshi", count: TOC_NUMBERED_COUNT, icon: "fa-paintbrush", label: t("reader.kakioroshi") },
    { kind: "omake", count: TOC_NUMBERED_COUNT, icon: "fa-gift", label: t("reader.omakeNumbered") },
    { kind: "characters", count: TOC_NUMBERED_COUNT, icon: "fa-users", label: t("reader.charactersNumbered") },
  ]
}

/** One numbered preset as a dropdown: picking a number adds it at once. */
function NumberedTocSelect({
  kind,
  count,
  icon,
  label,
  onPick,
}: {
  kind: NumberedTocKind
  count: number
  icon: string
  label: string
  onPick: (title: string) => void
}) {
  const { t } = useTranslation()
  // Native `<select>` styled with `.favtag-btn` leaves the browser's own arrow sitting above the
  // text's optical centre; the shared Select centres its icon and matches every other dropdown.
  const [pick, setPick] = useState("")
  const [open, setOpen] = useState(false)
  const items = [
    { value: "", label },
    ...Array.from({ length: count }, (_, i) => i + 1).map((n) => ({
      value: String(n),
      label: displayTocName(numberedTocIdentifier(kind, n), t),
    })),
  ]
  // The icon belongs to the dropdown, not to a row around it: the whole row's background opens
  // the menu (clicking it used to fall through to the page cell underneath and jump pages), and
  // the click must never reach that cell even when the menu is already open.
  return (
    <div
      style={{ display: "flex", alignItems: "center", gap: 2, cursor: "pointer" }}
      onClick={(e) => {
        e.stopPropagation()
        if (!open) setOpen(true)
      }}
      onPointerDown={(e) => e.stopPropagation()}
    >
      <i className={`fa ${icon}`} style={{ width: 18 }} aria-hidden="true"></i>
      <Select
        open={open}
        onOpenChange={setOpen}
        value={pick}
        onValueChange={(value) => {
          setPick("")
          if (value) onPick(numberedTocIdentifier(kind, Number(value)))
        }}
        items={items}
        ariaLabel={label}
        // A row's height, not a form field's: the menu's other rows are one line of text.
        size="sm"
      />
    </div>
  )
}

/** Preset rows (封面/封底/目录/彩页… + the numbered dropdowns), shared by the popover and the lightbox. */
export function QuickAddTocOptions({ onPick, asMenuItems }: { onPick: (title: string) => void; asMenuItems: boolean }) {
  const presets = useQuickTocPresets()
  const numberedPresets = useNumberedTocPresets()
  const Row = asMenuItems ? PopupMenuItem : "div"
  return (
    <>
      {presets.map(({ icon, title, value }) => (
        <Row
          key={value}
          onClick={(e: MouseEvent) => {
            e.stopPropagation()
            onPick(value)
          }}
          {...(asMenuItems ? {} : { style: { cursor: "pointer", padding: "4px 8px", display: "flex", alignItems: "center" } })}
        >
          <i className={`fa ${icon}`} style={{ width: 18 }}></i> {title}
        </Row>
      ))}
      {numberedPresets.map(({ kind, count, icon, label }) => (
        <Row
          key={kind}
          // The icon lives in NumberedTocSelect so the whole row opens the dropdown.
          {...(asMenuItems
            ? { style: { cursor: "default", display: "flex", alignItems: "center" } }
            : { style: { padding: "4px 8px", display: "flex", alignItems: "center" } })}
        >
          <NumberedTocSelect kind={kind} count={count} icon={icon} label={label} onPick={onPick} />
        </Row>
      ))}
    </>
  )
}

/** Right-click menu on the "add chapter" icon; every option submits immediately on pick. Below a
 *  divider, "remove chapter" takes off the chapter this page starts — greyed out when it starts
 *  none (`onRemove` absent). */
export function QuickAddTocPopover({
  anchor,
  onPick,
  onRemove,
  onClose,
}: {
  anchor: DOMRect
  onPick: (title: string) => void
  onRemove?: () => void
  onClose: () => void
}) {
  const { t } = useTranslation()
  const { setMenuEl, pos } = useAnchoredMenuPosition(anchor)
  return (
    <>
      <div
        style={{ position: "fixed", inset: 0, zIndex: Z_OVERLAY_BACKDROP }}
        onClick={(e) => {
          e.stopPropagation()
          onClose()
        }}
        onContextMenu={(e) => {
          e.preventDefault()
          e.stopPropagation()
        }}
      />
      <PopupMenu
        ref={setMenuEl}
        style={{ position: "fixed", top: pos.top, left: pos.left, zIndex: Z_OVERLAY_CONTENT }}
        mainLabel={{ icon: "fa-bolt", text: t("reader.quickAddChapter") ?? "Quick Add Chapter" }}
      >
        <QuickAddTocOptions
          asMenuItems
          onPick={(title) => {
            onPick(title)
            onClose()
          }}
        />
        <PopupMenuSeparator />
        <PopupMenuItem
          disabled={!onRemove}
          onClick={(e) => {
            e.stopPropagation()
            onClose()
            onRemove?.()
          }}
        >
          <i className="fa fa-trash-alt" style={{ width: 18 }}></i> {t("common.deleteChapter") ?? "Delete Chapter"}
        </PopupMenuItem>
      </PopupMenu>
    </>
  )
}

/** Shared edit/delete chapter picker — lists every chapter so the user doesn't need to navigate
 * to it first; `mode` switches icon/label/behavior. */
export function ChapterActionMenu({
  mode,
  anchor,
  chapters,
  zIndexBase = Z_OVERLAY_BACKDROP,
  onPick,
  onClose,
}: {
  mode: "edit" | "delete"
  anchor: DOMRect
  /** `synthetic` marks a Tankoubon member's first page, i.e. the top level; everything else is a
   *  real ToC entry inside one of them and is drawn indented under it. */
  chapters: { page: number; name: string; synthetic?: boolean }[]
  zIndexBase?: number
  onPick: (entry: { page: number; name: string }) => void
  onClose: () => void
}) {
  const { t } = useTranslation()
  const { setMenuEl, pos } = useAnchoredMenuPosition(anchor)
  const icon = mode === "edit" ? "fa-pencil-alt" : "fa-trash-alt"
  const label = mode === "edit" ? (t("common.editChapterName") ?? "Edit Chapter name") : (t("common.deleteChapter") ?? "Delete Chapter")
  useEffect(() => {
    incrementOpenChapterActionMenuCount(1)
    return () => {
      incrementOpenChapterActionMenuCount(-1)
    }
  }, [])
  useEffect(() => {
    function onKeyDown(e: KeyboardEvent) {
      if (e.key !== "Escape") return
      e.stopImmediatePropagation()
      onClose()
    }
    window.addEventListener("keydown", onKeyDown, true)
    return () => window.removeEventListener("keydown", onKeyDown, true)
  }, [onClose])
  return (
    <>
      <div
        style={{ position: "fixed", inset: 0, zIndex: zIndexBase }}
        onClick={(e) => {
          e.stopPropagation()
          onClose()
        }}
        onContextMenu={(e) => {
          e.preventDefault()
          e.stopPropagation()
        }}
      />
      <PopupMenu
        ref={setMenuEl}
        style={{ position: "fixed", top: pos.top, left: pos.left, zIndex: zIndexBase + 1, maxHeight: 260, overflowY: "auto" }}
        mainLabel={{ icon, text: label }}
      >
        {chapters.map((entry, index) => {
          const isPreset = mode === "edit" && isReservedTocIdentifier(entry.name)
          // A Tankoubon's list is volumes (synthetic starts) plus the chapters inside each volume;
          // indenting the latter is what makes the nesting visible. A plain archive has no synthetic
          // entries at all, and there is nothing to nest under, so it stays flush.
          const nested = !entry.synthetic && chapters.some((c) => c.synthetic)
          return (
            <PopupMenuItem
              key={`${entry.page}-${index}`}
              disabled={isPreset}
              onClick={(e) => {
                e.stopPropagation()
                onPick(entry)
                onClose()
              }}
              style={nested ? { paddingLeft: 34 } : undefined}
            >
              <i className={`fas ${icon}`} style={{ width: 18 }}></i> {displayTocName(entry.name, t)}
            </PopupMenuItem>
          )
        })}
      </PopupMenu>
    </>
  )
}
