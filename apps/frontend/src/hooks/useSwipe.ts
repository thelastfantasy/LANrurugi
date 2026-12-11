import { useEffect, useRef } from "react"

export type SwipeDirection = "left" | "right" | "up" | "down"

/** Movement before a drag picks an axis — under this it is still just a tap. */
export const SWIPE_SLOP_PX = 6

export interface SwipeOptions {
  /** The directions this element answers. A drag that starts any other way is left alone, for the
   *  browser (scrolling) or an enclosing handler (a drawer's own swipe). Read on every touch, so
   *  it may change with state (a pager on its first page gives up "right"). */
  directions: readonly SwipeDirection[]
  /** How far (px) a release must have travelled to count; a function for sizes known only then. */
  threshold: number | (() => number)
  /** `true`: the drag is this element's once its direction is one of `directions` — the page does
   *  not scroll, enclosing handlers do not see it, and `onDrag` can move things with the finger.
   *  `false`: only watch; scrolling and everything else carry on, and `onDrag` is not called. */
  claim?: boolean
  /** With `claim`, also cancel the first move of *every* touch inside the element, whatever its
   *  direction: that is what stops Android's back gesture and Firefox Android's swipe-back, which
   *  no styling prevents. Only for elements that never scroll natively. */
  blockBrowserGestures?: boolean
  /** Report the swipe as soon as the threshold is passed rather than on release. */
  fireOnMove?: boolean
  /** Checked when the touch starts; `false` ignores this touch entirely. */
  canStart?: (e: TouchEvent) => boolean
  /** While a claimed drag moves: its offset along the axis, signed (left/up negative), and the
   *  element, for moving it with the finger. */
  onDrag?: (offset: number, el: HTMLElement) => void
  /** A swipe in one of `directions` past the threshold. `distance` is positive. */
  onSwipe: (direction: SwipeDirection, distance: number) => void
  /** A claimed drag released short of the threshold, or the other way, or cancelled. */
  onCancel?: (el: HTMLElement) => void
}

/** One-finger swipes on `el`, shared by every hand-written gesture in the app (swipe to dismiss,
 *  paging, swipe back, flick to open or close). A touch counts only if it starts inside `el` and
 *  outside any `[data-swipe-ignore]` subtree (a horizontally scrolling strip keeps its own pan).
 *
 *  Moves and the release are taken on `window` in the capture phase: ahead of Base UI's drawer and
 *  sheet (which listen on `document`), so a claimed drag is not also read as their swipe, and
 *  non-passive, since only a page-level `touchmove` handler can cancel the browser's own gestures. */
export function useSwipe(el: HTMLElement | null, options: SwipeOptions) {
  const latest = useRef(options)
  useEffect(() => {
    latest.current = options
  })

  useEffect(() => {
    if (!el) return
    let drag: {
      x: number
      y: number
      axis: "x" | "y" | null
      offset: number
      claimed: boolean
      fired: boolean
      firstMove: boolean
    } | null = null

    const direction = (axis: "x" | "y", offset: number): SwipeDirection =>
      axis === "x" ? (offset < 0 ? "left" : "right") : offset < 0 ? "up" : "down"
    const threshold = () => {
      const t = latest.current.threshold
      return typeof t === "function" ? t() : t
    }

    const onMove = (e: TouchEvent) => {
      const touch = e.touches[0]
      if (!drag || !touch || e.touches.length !== 1) return
      const o = latest.current
      if (drag.firstMove) {
        drag.firstMove = false
        if (o.claim && o.blockBrowserGestures && e.cancelable) e.preventDefault()
      }
      const dx = touch.clientX - drag.x
      const dy = touch.clientY - drag.y
      if (!drag.axis) {
        if (Math.abs(dx) < SWIPE_SLOP_PX && Math.abs(dy) < SWIPE_SLOP_PX) return
        drag.axis = Math.abs(dx) > Math.abs(dy) ? "x" : "y"
        if (!o.directions.includes(direction(drag.axis, drag.axis === "x" ? dx : dy))) {
          end()
          return
        }
        drag.claimed = Boolean(o.claim)
      }
      drag.offset = drag.axis === "x" ? dx : dy
      if (drag.claimed) {
        if (e.cancelable) e.preventDefault()
        e.stopPropagation()
        o.onDrag?.(drag.offset, el)
      }
      if (o.fireOnMove && !drag.fired) {
        const dir = direction(drag.axis, drag.offset)
        if (o.directions.includes(dir) && Math.abs(drag.offset) >= threshold()) {
          drag.fired = true
          o.onSwipe(dir, Math.abs(drag.offset))
        }
      }
    }
    const onEnd = () => {
      const d = drag
      end()
      if (!d?.axis || d.fired) return
      const o = latest.current
      const dir = direction(d.axis, d.offset)
      if (o.directions.includes(dir) && Math.abs(d.offset) >= threshold()) o.onSwipe(dir, Math.abs(d.offset))
      else if (d.claimed) o.onCancel?.(el)
    }
    const onCancel = () => {
      const claimed = drag?.claimed
      end()
      if (claimed) latest.current.onCancel?.(el)
    }
    const end = () => {
      drag = null
      window.removeEventListener("touchmove", onMove, true)
      window.removeEventListener("touchend", onEnd, true)
      window.removeEventListener("touchcancel", onCancel, true)
    }
    const onStart = (e: TouchEvent) => {
      end()
      const touch = e.touches[0]
      if (!touch || e.touches.length !== 1) return
      if ((e.target as Element | null)?.closest?.("[data-swipe-ignore]")) return
      if (latest.current.canStart && !latest.current.canStart(e)) return
      drag = { x: touch.clientX, y: touch.clientY, axis: null, offset: 0, claimed: false, fired: false, firstMove: true }
      window.addEventListener("touchmove", onMove, { capture: true, passive: false })
      window.addEventListener("touchend", onEnd, true)
      window.addEventListener("touchcancel", onCancel, true)
    }
    el.addEventListener("touchstart", onStart, { passive: true })
    return () => {
      end()
      el.removeEventListener("touchstart", onStart)
    }
  }, [el])
}
