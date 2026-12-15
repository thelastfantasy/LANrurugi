import type { CSSProperties, PointerEvent } from "react"
import { useEffect, useRef, useState } from "react"

/** Where the unfolded copy goes: the folded title's own box, in its offset parent's coordinates,
 *  on the first opaque background behind the region so it matches every theme and highlight. */
export interface FullTitleOverlay {
  bg: string
  left: number
  top: number
  width: number
}

/** The title itself, or any line inside it — a block of one-line ellipsised lines is cut off when
 *  one of them is. */
function isTruncated(el: HTMLElement) {
  return [el, ...el.querySelectorAll<HTMLElement>("*")].some(
    (node) => node.scrollHeight > node.clientHeight + 1 || node.scrollWidth > node.clientWidth + 1,
  )
}

function opaqueBackground(el: Element | null): string {
  for (let node = el; node; node = node.parentElement) {
    const bg = getComputedStyle(node).backgroundColor
    if (bg && bg !== "transparent" && !/^rgba\(.*,\s*0\)$/.test(bg)) return bg
  }
  return getComputedStyle(document.body).backgroundColor
}

/** How long after a touch press is cancelled a text selection may still appear: a long-press
 *  cancels the press before the browser lays down the selection it started. */
const SELECTION_GRACE_MS = 400

/** A title cut off by a line clamp or an ellipsis is shown whole, laid over what follows it. Put
 *  `titleRef` on the folded title and render the overlay while it is non-null. `handlers` is the
 *  library card's trigger — hover (mouse) or press (touch) anywhere on the region but `ignore`;
 *  a caller with its own trigger calls `open`/`hide` instead. With `keepWhileSelecting`, a touch
 *  press that ends in a text selection inside the region keeps the title unfolded until that
 *  selection goes, so its text can be long-pressed and adjusted. */
export function useFullTitle<T extends HTMLElement>(ignore?: string, keepWhileSelecting = false) {
  const titleRef = useRef<T | null>(null)
  const regionRef = useRef<HTMLElement | null>(null)
  const pressing = useRef(false)
  const graceUntil = useRef(0)
  const [overlay, setOverlay] = useState<FullTitleOverlay | null>(null)

  function selectingInRegion() {
    const selection = window.getSelection()
    return (
      !!selection &&
      !selection.isCollapsed &&
      !!regionRef.current?.contains(selection.anchorNode)
    )
  }

  const unfolded = overlay !== null
  useEffect(() => {
    if (!keepWhileSelecting || !unfolded) return
    const onSelectionChange = () => {
      if (pressing.current || selectingInRegion() || Date.now() < graceUntil.current) return
      setOverlay(null)
    }
    document.addEventListener("selectionchange", onSelectionChange)
    return () => document.removeEventListener("selectionchange", onSelectionChange)
  }, [keepWhileSelecting, unfolded])

  /** Unfolds the title if it is cut off; `region` is what the overlay's background is read from.
   *  Returns whether the title is (now) unfolded. */
  function open(region: HTMLElement) {
    const title = titleRef.current
    if (!title) return false
    if (overlay !== null) return true
    if (!isTruncated(title)) return false
    setOverlay({
      bg: opaqueBackground(region),
      left: title.offsetLeft,
      top: title.offsetTop,
      width: title.getBoundingClientRect().width,
    })
    return true
  }

  function show(e: PointerEvent<HTMLElement>) {
    if (ignore && (e.target as Element).closest(ignore)) {
      setOverlay(null)
      return
    }
    regionRef.current = e.currentTarget
    open(e.currentTarget)
  }
  const hide = () => setOverlay(null)

  function releaseTouch(cancelled: boolean) {
    pressing.current = false
    if (!keepWhileSelecting) {
      hide()
      return
    }
    if (selectingInRegion()) return
    if (!cancelled) {
      hide()
      return
    }
    graceUntil.current = Date.now() + SELECTION_GRACE_MS
    window.setTimeout(() => {
      if (!selectingInRegion()) hide()
    }, SELECTION_GRACE_MS)
  }

  const handlers = {
    onPointerMove: (e: PointerEvent<HTMLElement>) => {
      if (e.pointerType === "mouse") show(e)
    },
    onPointerLeave: (e: PointerEvent<HTMLElement>) => {
      if (e.pointerType === "mouse") hide()
    },
    onPointerDown: (e: PointerEvent<HTMLElement>) => {
      if (e.pointerType === "mouse") return
      pressing.current = true
      show(e)
    },
    onPointerUp: (e: PointerEvent<HTMLElement>) => {
      if (e.pointerType !== "mouse") releaseTouch(false)
    },
    onPointerCancel: (e: PointerEvent<HTMLElement>) => {
      if (e.pointerType === "mouse") hide()
      else releaseTouch(true)
    },
  }
  return { titleRef, overlay, handlers, open, hide }
}

/** The overlay box itself; the caller adds the title's own typography. */
export function fullTitleOverlayStyle(overlay: FullTitleOverlay): CSSProperties {
  return {
    position: "absolute",
    top: overlay.top,
    left: overlay.left,
    width: overlay.width,
    boxSizing: "border-box",
    zIndex: 2,
    display: "block",
    background: overlay.bg,
    pointerEvents: "none",
    // A title with no spaces (e.g. a percent-encoded name) must still wrap down inside the
    // card on hover rather than spilling across the grid.
    overflowWrap: "anywhere",
  }
}
