import type { MouseEvent as ReactMouseEvent, PointerEvent as ReactPointerEvent, ReactNode } from "react"
import { useCallback, useEffect, useRef, useState } from "react"

/** How a drag changes the selection: `add` joins what it covers, `remove` takes it away. */
export type MarqueeMode = "add" | "remove"

/** Nothing under the pointer yet. A shared empty set keeps a fresh render from re-highlighting. */
const NO_IDS: ReadonlySet<string> = new Set()

/** A drag has to travel this far before it counts as a rectangle rather than a click: without it,
 *  the small movement a mouse makes while the button is pressed would swallow every card click. */
const DRAG_THRESHOLD = 4

/**
 * Rubber-band selection for the library's selection mode: press anywhere in the view, drag a
 * rectangle, and release to select every archive whose card (or table row) it touches. The view is
 * matched by `data-page-peek`, which both the grid card and the compact row already carry.
 *
 * A plain drag adds what it covers to the selection; holding Ctrl/⌘ takes it away instead. Mouse
 * only: on a touch screen a drag is a scroll, and the card's long-press already opens its menu.
 *
 * `children` receives the archives under the rectangle as it grows and the mode, so the caller can
 * paint them as if the drag had already been applied; `onCommit` is the same pair, once, on
 * release.
 */
export function MarqueeArea({
  enabled,
  onCommit,
  children,
}: {
  enabled: boolean
  onCommit: (ids: string[], mode: MarqueeMode) => void
  children: (preview: ReadonlySet<string>, mode: MarqueeMode) => ReactNode
}) {
  const root = useRef<HTMLDivElement>(null)
  const box = useRef<HTMLDivElement>(null)
  const [preview, setPreview] = useState<ReadonlySet<string>>(NO_IDS)
  const [mode, setMode] = useState<MarqueeMode>("add")
  // The press being dragged, if any. Kept in a ref: the window listeners are attached once for the
  // whole gesture and must see the values the press started with.
  const press = useRef<{ x: number; y: number; mode: MarqueeMode } | null>(null)
  /** Archives under the rectangle now, and the signature last painted. */
  const hits = useRef<string[]>([])
  const painted = useRef("")
  /** True once the pointer travelled: the `click` that follows is the drag's, not a pick. */
  const swallowClick = useRef(false)
  const detach = useRef<(() => void) | null>(null)
  const commit = useRef(onCommit)
  commit.current = onCommit

  const finish = useCallback((apply: boolean) => {
    const started = press.current
    press.current = null
    detach.current?.()
    detach.current = null
    if (box.current) box.current.style.display = "none"
    if (apply && started && hits.current.length > 0) commit.current(hits.current, started.mode)
    hits.current = []
    painted.current = ""
    setPreview(NO_IDS)
    // The click, when there is one, is dispatched before this timer runs; when the pointer was
    // released outside the view no click arrives and the flag must not eat the next real click.
    window.setTimeout(() => {
      swallowClick.current = false
    }, 0)
  }, [])

  useEffect(() => () => finish(false), [finish])

  function onPointerDown(e: ReactPointerEvent<HTMLDivElement>) {
    if (!enabled || e.button !== 0 || e.pointerType !== "mouse" || e.altKey) return
    const dragging: MarqueeMode = e.ctrlKey || e.metaKey ? "remove" : "add"
    press.current = { x: e.clientX, y: e.clientY, mode: dragging }
    setMode(dragging)
    hits.current = []
    painted.current = ""
    swallowClick.current = false
    // The drag is a selection gesture now: no text/image selection and no native link drag may
    // start from the press. The click itself still fires, so a plain click keeps working.
    e.preventDefault()

    const move = (ev: PointerEvent) => {
      const started = press.current
      if (!started || !root.current || !box.current) return
      const dx = ev.clientX - started.x
      const dy = ev.clientY - started.y
      if (!swallowClick.current) {
        if (Math.abs(dx) < DRAG_THRESHOLD && Math.abs(dy) < DRAG_THRESHOLD) return
        swallowClick.current = true
      }
      ev.preventDefault()
      const left = Math.min(started.x, ev.clientX)
      const top = Math.min(started.y, ev.clientY)
      const right = Math.max(started.x, ev.clientX)
      const bottom = Math.max(started.y, ev.clientY)
      // Fixed-positioned, so the box follows the pointer without asking the page to scroll; the
      // card rects are viewport coordinates too, which is what makes the hit test work mid-scroll.
      const rect = box.current.style
      rect.display = "block"
      rect.left = `${left}px`
      rect.top = `${top}px`
      rect.width = `${right - left}px`
      rect.height = `${bottom - top}px`

      const under: string[] = []
      root.current.querySelectorAll<HTMLElement>("[data-page-peek]").forEach((el) => {
        const r = el.getBoundingClientRect()
        if (r.right < left || r.left > right || r.bottom < top || r.top > bottom) return
        const id = el.dataset.pagePeek
        if (id) under.push(id)
      })
      hits.current = under
      const key = under.join("\u0000")
      // Repainting the grid on every pixel of travel would re-render a hundred cards per frame; the
      // highlight only changes when the pointer crosses a card.
      if (key !== painted.current) {
        painted.current = key
        setPreview(new Set(under))
      }
    }
    const up = () => finish(true)
    const cancel = () => finish(false)
    const onKey = (ev: KeyboardEvent) => {
      if (ev.key === "Escape") finish(false)
    }
    window.addEventListener("pointermove", move, { passive: false })
    window.addEventListener("pointerup", up, { once: true })
    window.addEventListener("pointercancel", cancel, { once: true })
    window.addEventListener("keydown", onKey)
    detach.current = () => {
      window.removeEventListener("pointermove", move)
      window.removeEventListener("pointerup", up)
      window.removeEventListener("pointercancel", cancel)
      window.removeEventListener("keydown", onKey)
    }
  }

  /** A click that ends a drag is not a pick: swallow it before it reaches the card's own handler. */
  function onClickCapture(e: ReactMouseEvent<HTMLDivElement>) {
    if (!swallowClick.current) return
    swallowClick.current = false
    e.preventDefault()
    e.stopPropagation()
  }

  return (
    <div ref={root} onPointerDown={onPointerDown} onClickCapture={onClickCapture}>
      {children(preview, mode)}
      <div ref={box} className="selection-marquee" aria-hidden="true" />
    </div>
  )
}
