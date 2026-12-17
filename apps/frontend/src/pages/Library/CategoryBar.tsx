import { useEffect, useLayoutEffect, useRef, useState } from "react"
import { useTranslation } from "react-i18next"

import type { CategoryMetadata } from "@/api/types"
import { Select } from "@/components/common-ui/Form/Select"
import { StatusIcon } from "@/components/Display"
import { useIsNarrowViewport } from "@/hooks/useIsNarrowViewport"
import {
  CATEGORY_BUTTON_CAP,
  DUPLICATE_ONLY,
  NEW_ONLY,
  NO_SOURCE_ONLY,
  SOURCE_ONLY,
  TANKOUBON_ONLY,
  UNTAGGED_ONLY,
} from "@/lib/constants"

import { CategoryOrderModal } from "./CategoryOrderModal"

/** Rows the category bar may take on a phone, where the search bar and its saved searches sit just
 *  below and every extra row pushes the library further down. */
const PHONE_ROWS = 2

export function CategoryBar({
  selectedCategory,
  sortedCategories,
  hasTankoubons,
  onToggleCategory,
  canArrange,
}: {
  selectedCategory: string
  sortedCategories: CategoryMetadata[]
  hasTankoubons: boolean
  onToggleCategory: (id: string) => void
  /** Whether the "arrange categories" button shows (a signed-in account). */
  canArrange: boolean
}) {
  const { t } = useTranslation()
  const [arranging, setArranging] = useState(false)
  const narrow = useIsNarrowViewport()
  const containerRef = useRef<HTMLDivElement>(null)
  // On a phone, how many categories still fit in PHONE_ROWS rows. Found by laying the bar out and
  // dropping one at a time until it fits, since the buttons' widths depend on their names and the
  // theme; `layoutKey` starts the count over when the width or the categories change.
  const [fit, setFit] = useState<{ key: string; cap: number } | null>(null)
  const [width, setWidth] = useState(0)
  const [measureTick, setMeasureTick] = useState(0)
  // Not the selection: picking a category from the overflow adds a chip, and the resize observer
  // shrinks the bar again if that wraps, without the full list flashing back for a frame.
  const layoutKey = `${width}|${sortedCategories.map((c) => c.id).join(",")}`
  const cap = narrow && fit?.key === layoutKey ? fit.cap : CATEGORY_BUTTON_CAP
  const visible = sortedCategories.slice(0, cap)
  const overflow = sortedCategories.slice(cap)

  // Drop categories one at a time until the bar fits PHONE_ROWS, every step synchronously inside
  // useLayoutEffect: scheduling this across frames made the bar visibly reflow from four rows to
  // two on every page load.
  useLayoutEffect(() => {
    const el = containerRef.current
    if (!el) return
    const nextWidth = Math.round(el.clientWidth)
    if (nextWidth !== width) {
      setWidth(nextWidth)
      return
    }
    if (!narrow || cap === 0 || sortedCategories.length === 0) return
    const tops = new Set<number>()
    for (const child of el.children) {
      if (child instanceof HTMLElement && child.offsetParent !== null) tops.add(child.offsetTop)
    }
    if (tops.size > PHONE_ROWS) {
      setFit({ key: layoutKey, cap: Math.min(cap, sortedCategories.length) - 1 })
    }
  }, [narrow, cap, width, layoutKey, sortedCategories.length, measureTick])

  useLayoutEffect(() => {
    const el = containerRef.current
    if (!el) return
    const observer = new ResizeObserver(() => {
      setWidth(Math.round(el.clientWidth))
      setMeasureTick((n) => n + 1)
    })
    observer.observe(el)
    return () => observer.disconnect()
  }, [])

  // Button widths depend on the icon/text fonts; before they load the bar can fit in fewer rows than
  // it does once they arrive, so measure again when the fonts are ready.
  useEffect(() => {
    let cancelled = false
    void document.fonts?.ready.then(() => {
      if (!cancelled) setMeasureTick((n) => n + 1)
    })
    return () => {
      cancelled = true
    }
  }, [])

  // The overflow menu always reads "more categories" (it's a menu, not a state display), so a filter
  // picked from it is re-rendered as a chip that clears on click — without this, an active category
  // from the overflow was only visible in the URL.
  const activeOverflow = overflow.find((c) => c.id === selectedCategory)

  return (
    <div id="category-container" ref={containerRef}>
      <button
        type="button"
        className={`favtag-btn${selectedCategory === NEW_ONLY ? " toggled" : ""}`}
        aria-pressed={selectedCategory === NEW_ONLY}
        title={t("library.archivesAddedWithinTheLast") ?? undefined}
        onClick={() => onToggleCategory(NEW_ONLY)}
      >
        <StatusIcon kind="new" /> {t("library.newArchives")}
      </button>
      <button
        type="button"
        className={`favtag-btn${selectedCategory === UNTAGGED_ONLY ? " toggled" : ""}`}
        aria-pressed={selectedCategory === UNTAGGED_ONLY}
        title={t("library.archivesWithNoTagsAt") ?? undefined}
        onClick={() => onToggleCategory(UNTAGGED_ONLY)}
      >
        <StatusIcon kind="untagged" /> {t("library.untaggedArchives")}
      </button>
      <button
        type="button"
        className={`favtag-btn${selectedCategory === SOURCE_ONLY ? " toggled" : ""}`}
        aria-pressed={selectedCategory === SOURCE_ONLY}
        title={t("library.archivesWithASourceTag") ?? undefined}
        onClick={() => onToggleCategory(SOURCE_ONLY)}
      >
        <i className="fas fa-link" aria-hidden="true" /> {t("library.withSource")}
      </button>
      <button
        type="button"
        className={`favtag-btn${selectedCategory === NO_SOURCE_ONLY ? " toggled" : ""}`}
        aria-pressed={selectedCategory === NO_SOURCE_ONLY}
        title={t("library.archivesWithoutASourceTag") ?? undefined}
        onClick={() => onToggleCategory(NO_SOURCE_ONLY)}
      >
        <i className="fas fa-link-slash" aria-hidden="true" /> {t("library.withoutSource")}
      </button>
      <button
        type="button"
        className={`favtag-btn${selectedCategory === DUPLICATE_ONLY ? " toggled" : ""}`}
        aria-pressed={selectedCategory === DUPLICATE_ONLY}
        title={t("library.hasDuplicatePagesHint") ?? undefined}
        onClick={() => onToggleCategory(DUPLICATE_ONLY)}
      >
        <i className="fas fa-clone" aria-hidden="true" /> {t("library.hasDuplicatePages")}
      </button>
      {hasTankoubons && (
        <button
          type="button"
          className={`favtag-btn${selectedCategory === TANKOUBON_ONLY ? " toggled" : ""}`}
        aria-pressed={selectedCategory === TANKOUBON_ONLY}
          title={t("library.tankoubonVolumes") ?? undefined}
          onClick={() => onToggleCategory(TANKOUBON_ONLY)}
        >
          <StatusIcon kind="tankoubon" /> {t("categories.tankoubons")}
        </button>
      )}
      {visible.map((c) => (
        <button
          key={c.id}
          type="button"
          className={`favtag-btn${selectedCategory === c.id ? " toggled" : ""}`}
        aria-pressed={selectedCategory === c.id}
          onClick={() => onToggleCategory(c.id)}
        >
          {c.pinned ? "📌 " : ""}
          {c.name}
        </button>
      ))}
      {activeOverflow && (
        <button
          type="button"
          className="favtag-btn toggled"
          aria-pressed
          title={t("library.clearFilter") ?? undefined}
          onClick={() => onToggleCategory(activeOverflow.id)}
        >
          {activeOverflow.pinned ? "📌 " : ""}
          {activeOverflow.name}
          <i className="fa fa-xmark ms-1" aria-hidden="true" />
        </button>
      )}
      {overflow.length > 0 && (
        <Select<string>
          value=""
          onValueChange={(id) => {
            if (id) onToggleCategory(id)
          }}
          items={overflow.map((c) => ({
            value: c.id,
            label: (
              <>
                {c.pinned ? "📌 " : ""}
                {c.name}
              </>
            ),
          }))}
          placeholder={t("library.moreCategories")}
          ariaLabel={t("library.moreCategories") ?? undefined}
        />
      )}
      {canArrange && sortedCategories.length > 1 && (
        <button
          type="button"
          className="favtag-btn category-arrange-btn"
          title={t("library.categoryOrderTitle") ?? undefined}
          aria-label={t("library.categoryOrderTitle") ?? undefined}
          onClick={() => setArranging(true)}
        >
          <i className="fa fa-arrow-down-up-across-line" aria-hidden="true" />
        </button>
      )}
      {arranging && <CategoryOrderModal categories={sortedCategories} onClose={() => setArranging(false)} />}
    </div>
  )
}
