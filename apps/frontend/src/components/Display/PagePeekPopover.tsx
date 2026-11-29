import { useEffect, useRef, useState } from "react"
import { useTranslation } from "react-i18next"

import { PEEK_POPOVER_ATTRIBUTE } from "@/hooks/useHoverPeek"
import { getImageCapabilityHeader } from "@/lib/utils/imageFormatSupport"

/** Short edge a peek asks for: enough to read a page at popover size, far less than the reader's. */
const PEEK_SHORT_EDGE = 720
const GAP = 16
const MAX_ZOOM = 8
const ZOOM_STEP = 1.2

function peekUrl(url: string) {
  const parsed = new URL(url, window.location.origin)
  parsed.searchParams.set("max_short_edge", String(PEEK_SHORT_EDGE))
  parsed.searchParams.set("format", getImageCapabilityHeader())
  return parsed.toString()
}

interface Zoom {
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
 */
export function PagePeekPopover({
  x,
  y,
  page,
  url,
  total,
  error = false,
}: {
  x: number
  y: number
  page: number
  url: string | null | undefined
  total?: number | null
  error?: boolean
}) {
  const { t } = useTranslation()
  const [loaded, setLoaded] = useState<string | null>(null)
  const [failed, setFailed] = useState<string | null>(null)
  const [zoom, setZoom] = useState<Zoom>({ scale: 1, x: 0, y: 0 })
  const frameRef = useRef<HTMLDivElement>(null)

  // Not React's `onWheel`: that listener is passive, and the page behind must not scroll.
  useEffect(() => {
    const frame = frameRef.current
    if (!frame) return
    const onWheel = (e: WheelEvent) => {
      e.preventDefault()
      const box = frame.getBoundingClientRect()
      const cx = e.clientX - box.left
      const cy = e.clientY - box.top
      setZoom((current) => {
        const scale = Math.min(MAX_ZOOM, Math.max(1, current.scale * (e.deltaY < 0 ? ZOOM_STEP : 1 / ZOOM_STEP)))
        const ratio = scale / current.scale
        // The image point under the cursor stays under the cursor.
        return clampZoom(
          { scale, x: cx - (cx - current.x) * ratio, y: cy - (cy - current.y) * ratio },
          box.width,
          box.height,
        )
      })
    }
    frame.addEventListener("wheel", onWheel, { passive: false })
    return () => frame.removeEventListener("wheel", onWheel)
  }, [loaded])

  // Beside the cursor, on whichever side has more room; vertically kept inside the viewport.
  const maxHeight = Math.min(window.innerHeight * 0.6, 560)
  const onLeft = x > window.innerWidth / 2
  const top = Math.max(8, Math.min(y - maxHeight / 3, window.innerHeight - maxHeight - 48))
  const side = onLeft ? { right: window.innerWidth - x + GAP } : { left: x + GAP }

  const src = url ? peekUrl(url) : null
  const shown = !!src && loaded === src
  let caption: string
  if (error || (src && failed === src)) caption = t("pagePeek.failed", { page })
  else if (url === null) caption = t("pagePeek.missing", { page, total: total ?? 0 })
  else if (total) caption = t("pagePeek.ofTotal", { page, total })
  else caption = t("pagePeek.page", { page })

  return (
    <div className="page-peek" style={{ top, ...side }} aria-hidden="true" {...{ [PEEK_POPOVER_ATTRIBUTE]: "" }}>
      {src && (
        <div ref={frameRef} className="page-peek-frame" style={{ display: shown ? "block" : "none" }}>
          <img
            src={src}
            alt=""
            onLoad={() => setLoaded(src)}
            onError={() => setFailed(src)}
            style={{
              maxHeight,
              transform: `translate(${zoom.x}px, ${zoom.y}px) scale(${zoom.scale})`,
            }}
          />
        </div>
      )}
      {!error && (url === undefined || (src && !shown && failed !== src)) && (
        <div className="page-peek-loading" style={{ height: maxHeight / 2 }}>
          <i className="fa fa-spinner fa-spin" />
        </div>
      )}
      <div className="page-peek-caption">
        {caption}
        {shown && ` · ${Math.round(zoom.scale * 100)}%`}
      </div>
    </div>
  )
}
