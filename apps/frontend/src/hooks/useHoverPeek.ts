import { useEffect, useRef, useState } from "react"

import { listenShortcutKeys } from "@/hooks/useShortcutKeys"

/** Marks the popover itself: the mouse resting on it keeps the peek open. */
export const PEEK_POPOVER_ATTRIBUTE = "data-page-peek-popover"

/** How long the mouse may be off both the element and the popover — crossing the gap between them —
 *  before the peek closes. */
const LEAVE_GRACE_MS = 300

/** What is being peeked at: the hovered element's `attribute` value, the key that asked, and where
 *  the cursor was. */
export interface HoverPeek {
  target: string
  key: string
  x: number
  y: number
}

function typing(target: EventTarget | null) {
  const el = target as HTMLElement | null
  return (
    !!el &&
    (el.tagName === "INPUT" || el.tagName === "TEXTAREA" || el.tagName === "SELECT" || el.isContentEditable)
  )
}

/**
 * PC only (a mouse that hovers): a key pressed with the cursor over an element carrying `attribute`
 * opens a peek at it. `keyFor` names the key, or `null` for one that is not a peek key; modifiers
 * and keys typed into a field never count. The same key on the same element again closes it, as do
 * leaving both that element and the popover, scrolling the page, Escape (which goes no further)
 * and leaving the window. `close` shuts it from outside (pinning it elsewhere, say).
 */
export function useHoverPeek(
  attribute: string,
  keyFor: (e: KeyboardEvent) => string | null,
): { peek: HoverPeek | null; close: () => void } {
  const mouse = useRef<{ x: number; y: number } | null>(null)
  const [peek, setPeek] = useState<HoverPeek | null>(null)
  const current = useRef<HoverPeek | null>(null)
  current.current = peek
  const keyForRef = useRef(keyFor)
  keyForRef.current = keyFor

  useEffect(() => {
    const fine = window.matchMedia?.("(hover: hover) and (pointer: fine)")
    const targetAt = (x: number, y: number) =>
      document.elementFromPoint(x, y)?.closest(`[${attribute}]`)?.getAttribute(attribute) ?? null
    let leaveTimer: number | undefined
    const stay = () => {
      window.clearTimeout(leaveTimer)
      leaveTimer = undefined
    }
    const onMouseMove = (e: MouseEvent) => {
      mouse.current = { x: e.clientX, y: e.clientY }
      const open = current.current
      if (!open) return
      const over = document.elementFromPoint(e.clientX, e.clientY)
      if (over?.closest(`[${PEEK_POPOVER_ATTRIBUTE}]`) || targetAt(e.clientX, e.clientY) === open.target) {
        stay()
      } else if (leaveTimer === undefined) {
        leaveTimer = window.setTimeout(() => {
          leaveTimer = undefined
          setPeek(null)
        }, LEAVE_GRACE_MS)
      }
    }
    const onKey = (e: KeyboardEvent) => {
      if (e.key === "Escape") {
        if (!current.current) return
        e.stopImmediatePropagation()
        setPeek(null)
        return
      }
      if (e.ctrlKey || e.altKey || e.metaKey || typing(e.target)) return
      const key = keyForRef.current(e)
      if (!key || !fine?.matches || !mouse.current) return
      const { x, y } = mouse.current
      const open = current.current
      // Over the popover itself, a key still means the archive it shows.
      const overPopover = !!document.elementFromPoint(x, y)?.closest(`[${PEEK_POPOVER_ATTRIBUTE}]`)
      const target = targetAt(x, y) ?? (overPopover ? (open?.target ?? null) : null)
      if (!target) return
      e.preventDefault()
      setPeek(open && open.target === target && open.key === key ? null : { target, key, x, y })
    }
    const close = () => setPeek(null)
    const stopKeys = listenShortcutKeys(window, onKey, true)
    window.addEventListener("mousemove", onMouseMove, { passive: true })
    window.addEventListener("scroll", close, { passive: true, capture: true })
    window.addEventListener("blur", close)
    return () => {
      stay()
      stopKeys()
      window.removeEventListener("mousemove", onMouseMove)
      window.removeEventListener("scroll", close, { capture: true })
      window.removeEventListener("blur", close)
    }
  }, [attribute])

  return { peek, close: () => setPeek(null) }
}
