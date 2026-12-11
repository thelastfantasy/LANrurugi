import type React from "react"
import { useEffect, useLayoutEffect, useRef, useState } from "react"
import { createPortal } from "react-dom"
import { useTranslation } from "react-i18next"

import { PEEK_POPOVER_ATTRIBUTE } from "@/hooks/useHoverPeek"
import { getImageCapabilityHeader } from "@/lib/utils/imageFormatSupport"

/** Short edge a peek asks for: enough to read a page at popover size, far less than the reader's.
 *  The overview's B preview asks for more, because it is meant to be read rather than glanced at. */
const PEEK_SHORT_EDGE = 720
const PEEK_SHORT_EDGE_LARGE = 1600
const GAP = 16
const MAX_ZOOM = 8
const ZOOM_STEP = 1.2
/** How much of a pinned card must stay inside the viewport when it is dragged off an edge. */
const PINNED_VISIBLE = 48

/** Whether the browser already holds `src` decoded, so a new card can show it at once instead of
 *  flashing its loading state for a frame (pinning a peek, reopening the overview). */
function alreadyLoaded(src: string | null) {
  if (!src) return false
  const probe = new Image()
  probe.src = src
  return probe.complete && probe.naturalWidth > 0
}

function peekUrl(url: string, shortEdge: number) {
  const parsed = new URL(url, window.location.origin)
  parsed.searchParams.set("max_short_edge", String(shortEdge))
  parsed.searchParams.set("format", getImageCapabilityHeader())
  return parsed.toString()
}

export interface Zoom {
  scale: number
  x: number
  y: number
}

/** Keeps the zoomed image covering its frame: no gap opens at any edge. */
function clampZoom(zoom: Zoom, width: number, height: number): Zoom {
  if (zoom.scale <= 1) return { scale: 1, x: 0, y: 0 }
  return {
    scale: zoom.scale,
    x: Math.min(0, Math.max(width - width * zoom.scale, zoom.x)),
    y: Math.min(0, Math.max(height - height * zoom.scale, zoom.y)),
  }
}

/**
 * One page shown small beside the cursor at (`x`, `y`) — the library's 1–9 peek and the reader
 * overview's B peek. `url` is the page address `/files` gave (`null` once known to be missing,
 * `undefined` while still being looked up); `total` is the page count when known. The wheel zooms
 * the image around the point under the cursor; the zoom is not remembered.
 *
 * With `pinned`, the card stays where `pinned.left`/`top` put it instead of following the cursor:
 * dragging it anywhere moves it, Shift-dragging its image pans the zoomed image, and its × closes it.
 */
export function PagePeekPopover({
  x,
  y,
  page,
  url,
  total,
  error = false,
  pinned,
  initialZoom,
  size = "compact",
}: {
  x: number
  y: number
  page: number
  url: string | null | undefined
  total?: number | null
  error?: boolean
  pinned?: {
    left: number
    top: number
    onMove: (left: number, top: number) => void
    /** The card was pressed (to drag it or not): the caller brings it to the front. */
    onActivate: () => void
    /** Stacking position among the pinned cards, 0 at the bottom. A z-index rather than DOM order:
     *  moving the node mid-press would drop its pointer capture and break the drag. */
    layer: number
    onClose: () => void
    closeLabel: string
    /** The zoom changed (a wheel step, the end of a pan): the caller keeps it with the pin. */
    onZoom: (zoom: Zoom) => void
  }
  /** The zoom to start from — a pin inherits the one its peek had when P was pressed. */
  initialZoom?: Zoom
  /** `large` is the overview's B preview, which is read rather than glanced at. */
  size?: "compact" | "large"
}) {
  const { t } = useTranslation()
  const shortEdge = size === "large" ? PEEK_SHORT_EDGE_LARGE : PEEK_SHORT_EDGE
  const initialSrc = url ? peekUrl(url, shortEdge) : null
  const [loaded, setLoaded] = useState<string | null>(() => (alreadyLoaded(initialSrc) ? initialSrc : null))
  const [failed, setFailed] = useState<string | null>(null)
  // Only a landscape page is worth filling the viewport with; a portrait page would then be a
  // wall of image taller than the window, so it keeps the compact size.
  const [natural, setNatural] = useState<{ w: number; h: number } | null>(null)
  const enlarged = size === "large" && !!natural && natural.w > natural.h * 1.05
  const [zoom, setZoom] = useState<Zoom>(initialZoom ?? { scale: 1, x: 0, y: 0 })
  // The latest zoom for event handlers that outlive a render, and for P to read off the live peek.
  const zoomRef = useRef(zoom)
  zoomRef.current = zoom
  const onZoomRef = useRef(pinned?.onZoom)
  onZoomRef.current = pinned?.onZoom
  const frameRef = useRef<HTMLDivElement>(null)

  // Not React's `onWheel`: that listener is passive, and the page behind must not scroll.
  useEffect(() => {
    const frame = frameRef.current
    if (!frame) return
    const onWheel = (e: WheelEvent) => {
      e.preventDefault()
      // With Shift held (to pan) browsers report the wheel on the horizontal axis.
      const delta = e.deltaY || e.deltaX
      if (!delta) return
      const box = frame.getBoundingClientRect()
      const cx = e.clientX - box.left
      const cy = e.clientY - box.top
      const current = zoomRef.current
      const scale = Math.min(MAX_ZOOM, Math.max(1, current.scale * (delta < 0 ? ZOOM_STEP : 1 / ZOOM_STEP)))
      const ratio = scale / current.scale
      // The image point under the cursor stays under the cursor.
      const next = clampZoom(
        { scale, x: cx - (cx - current.x) * ratio, y: cy - (cy - current.y) * ratio },
        box.width,
        box.height,
      )
      zoomRef.current = next
      setZoom(next)
      onZoomRef.current?.(next)
    }
    frame.addEventListener("wheel", onWheel, { passive: false })
    return () => frame.removeEventListener("wheel", onWheel)
  }, [loaded])

  // Beside the cursor, on whichever side has more room; vertically kept inside the viewport.
  const maxHeight = enlarged ? Math.min(window.innerHeight * 0.86, 1200) : Math.min(window.innerHeight * 0.6, 560)
  const onLeft = x > window.innerWidth / 2
  const top = Math.max(8, Math.min(y - maxHeight / 3, window.innerHeight - maxHeight - 48))
  const side = onLeft ? { right: window.innerWidth - x + GAP } : { left: x + GAP }
  // Pins sit under the live peek (9550 in CSS) and above the overview modal (9001).
  const placement = pinned
    ? { top: pinned.top, left: pinned.left, zIndex: 9500 + pinned.layer }
    : { top, ...side }
  const cardRef = useRef<HTMLDivElement>(null)
  // A large card is usually wider than the room right of the cursor: pull it back inside the
  // viewport once its width is known. The live peek does not follow the pointer, so one pass does.
  useLayoutEffect(() => {
    const el = cardRef.current
    if (!el || pinned) return
    const box = el.getBoundingClientRect()
    const overflow = box.right + 8 - window.innerWidth
    if (overflow > 0) {
      el.style.left = `${Math.max(8, box.left - overflow)}px`
      el.style.right = "auto"
    }
  }, [pinned, loaded, enlarged, x, y])

  // Dragging a pinned card: the grab point stays under the pointer, and the card may hang off any
  // edge as long as `PINNED_VISIBLE` of it stays on screen to grab it back by. The
  // card is moved with a transform, once per frame, without React; only the release reports the new
  // place — a state update per pointer move re-rendered the whole reader and made the drag stutter.
  const drag = useRef<{
    el: HTMLDivElement
    startLeft: number
    startTop: number
    grabX: number
    grabY: number
    width: number
    height: number
    left: number
    top: number
    frame: number
  } | null>(null)
  // Shift-dragging the image of a pinned card pans it inside its frame instead (with the wheel zoom).
  const pan = useRef<{ startX: number; startY: number; zoom: Zoom; width: number; height: number } | null>(null)
  function onPointerDown(e: React.PointerEvent<HTMLDivElement>) {
    if (!pinned) return
    pinned.onActivate()
    if (e.button !== 0 || (e.target as Element).closest("button")) return
    const frame = frameRef.current
    if (e.shiftKey && frame?.contains(e.target as Node)) {
      const box = frame.getBoundingClientRect()
      pan.current = { startX: e.clientX, startY: e.clientY, zoom, width: box.width, height: box.height }
      e.currentTarget.setPointerCapture(e.pointerId)
      e.currentTarget.classList.add("is-panning")
      e.preventDefault()
      return
    }
    const el = e.currentTarget
    const box = el.getBoundingClientRect()
    drag.current = {
      el,
      startLeft: box.left,
      startTop: box.top,
      grabX: e.clientX - box.left,
      grabY: e.clientY - box.top,
      width: box.width,
      height: box.height,
      left: box.left,
      top: box.top,
      frame: 0,
    }
    el.setPointerCapture(e.pointerId)
    el.classList.add("is-dragging")
    e.preventDefault()
  }
  function onPointerMove(e: React.PointerEvent<HTMLDivElement>) {
    const p = pan.current
    if (p) {
      setZoom(
        clampZoom(
          { scale: p.zoom.scale, x: p.zoom.x + e.clientX - p.startX, y: p.zoom.y + e.clientY - p.startY },
          p.width,
          p.height,
        ),
      )
      return
    }
    const d = drag.current
    if (!d) return
    d.left = Math.min(Math.max(PINNED_VISIBLE - d.width, e.clientX - d.grabX), window.innerWidth - PINNED_VISIBLE)
    d.top = Math.min(Math.max(PINNED_VISIBLE - d.height, e.clientY - d.grabY), window.innerHeight - PINNED_VISIBLE)
    if (d.frame) return
    d.frame = requestAnimationFrame(() => {
      d.frame = 0
      d.el.style.transform = `translate3d(${d.left - d.startLeft}px, ${d.top - d.startTop}px, 0)`
    })
  }
  const endDrag = (e: React.PointerEvent<HTMLDivElement>) => {
    if (pan.current) {
      pan.current = null
      e.currentTarget.classList.remove("is-panning")
      pinned?.onZoom(zoomRef.current)
      return
    }
    const d = drag.current
    if (!d) return
    drag.current = null
    cancelAnimationFrame(d.frame)
    d.el.style.transform = ""
    d.el.classList.remove("is-dragging")
    pinned?.onMove(d.left, d.top)
  }

  const src = url ? peekUrl(url, shortEdge) : null
  const shown = !!src && loaded === src
  let caption: string
  if (error || (src && failed === src)) caption = t("pagePeek.failed", { page })
  else if (url === null) caption = t("pagePeek.missing", { page, total: total ?? 0 })
  else if (total) caption = t("pagePeek.ofTotal", { page, total })
  else caption = t("pagePeek.page", { page })

  // While Shift is held, a pinned card's image shows the pan cursor (see `is-pan-ready` in CSS).
  const [shiftHeld, setShiftHeld] = useState(false)
  useEffect(() => {
    if (!pinned) return
    const update = (e: KeyboardEvent) => setShiftHeld(e.shiftKey)
    const clear = () => setShiftHeld(false)
    window.addEventListener("keydown", update)
    window.addEventListener("keyup", update)
    window.addEventListener("blur", clear)
    return () => {
      window.removeEventListener("keydown", update)
      window.removeEventListener("keyup", update)
      window.removeEventListener("blur", clear)
    }
  }, [pinned])

  // Portalled to the body: a `position: fixed` card inside a transformed ancestor (the overview
  // modal) is placed against that ancestor instead, and hanging off its edge would give it a
  // scrollbar.
  return createPortal(
    <div
      ref={cardRef}
      className={`page-peek${enlarged ? " is-large" : ""}${pinned ? " is-pinned" : ""}${pinned && shiftHeld ? " is-pan-ready" : ""}`}
      style={placement}
      aria-hidden={pinned ? undefined : "true"}
      {...(pinned ? {} : { [PEEK_POPOVER_ATTRIBUTE]: "" })}
      data-peek-zoom={JSON.stringify(zoom)}
      onPointerDown={onPointerDown}
      onPointerMove={onPointerMove}
      onPointerUp={endDrag}
      onPointerCancel={endDrag}
    >
      {pinned && (
        <button
          type="button"
          className="page-peek-close"
          aria-label={pinned.closeLabel}
          title={pinned.closeLabel}
          onClick={pinned.onClose}
        >
          <i className="fa fa-times" aria-hidden="true" />
        </button>
      )}
      {src && (
        <div ref={frameRef} className="page-peek-frame" style={{ display: shown ? "block" : "none" }}>
          <img
            src={src}
            alt=""
            draggable={false}
            onLoad={(e) => {
              setNatural({ w: e.currentTarget.naturalWidth, h: e.currentTarget.naturalHeight })
              setLoaded(src)
            }}
            onError={() => setFailed(src)}
            style={{
              maxHeight,
              transform: `translate(${zoom.x}px, ${zoom.y}px) scale(${zoom.scale})`,
            }}
          />
        </div>
      )}
      {!error && (url === undefined || (src && !shown && failed !== src)) && (
        <div className="page-peek-loading" style={{ height: Math.min(maxHeight / 2, 240) }}>
          <i className="fa fa-spinner fa-spin" />
        </div>
      )}
      <div className="page-peek-caption">
        {caption}
        {shown && ` · ${Math.round(zoom.scale * 100)}%`}
      </div>
    </div>,
    document.body,
  )
}
