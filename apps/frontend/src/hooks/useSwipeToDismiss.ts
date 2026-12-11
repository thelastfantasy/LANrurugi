import { useSwipe } from "./useSwipe"

const DISMISS_PX = 60
const SPRING_BACK = "transform 0.2s cubic-bezier(0.32, 0.72, 0, 1)"

/** One-finger drag along `direction` starting inside `el` slides it with the finger and dismisses it
 * past `DISMISS_PX`, else springs back. A drag the other way is left alone, and a touch that starts
 * inside a `[data-swipe-ignore]` subtree keeps that subtree's gesture. For panels that are not a
 * Base UI `Drawer`, which already does this itself. Every touch's first move is cancelled
 * (`blockBrowserGestures`) so the browser's own swipe-back cannot take it: `el` must not need to
 * scroll natively. */
export function useSwipeToDismiss(el: HTMLElement | null, onDismiss: () => void, direction: "down" | "right" = "down") {
  useSwipe(el, {
    directions: [direction],
    threshold: DISMISS_PX,
    claim: true,
    blockBrowserGestures: true,
    onDrag: (offset, target) => {
      target.style.transition = "none"
      target.style.transform = direction === "right" ? `translateX(${offset}px)` : `translateY(${offset}px)`
    },
    onSwipe: onDismiss,
    onCancel: (target) => {
      target.style.transition = SPRING_BACK
      target.style.transform = ""
    },
  })
}
