import { Slider as BaseSlider } from "@base-ui/react/slider"
import type { PointerEvent, ReactNode } from "react"
import { useEffect, useState } from "react"

/** A mark under the track: `label` prints beneath it, `major` makes it taller, `accent` (a chapter
 *  start, say) taller still and fully opaque; `title` is its hover text. */
export interface SliderTick {
  value: number
  label?: string
  major?: boolean
  accent?: boolean
  title?: string
}

/** A single-value slider on Base UI's `Slider`: click anywhere on the track or drag the thumb.
 * `onValueChange` follows the drag; `onValueCommitted` fires once, on release or on a click, which is
 * where an expensive action (a page jump) belongs. Drawn in `currentColor`, so the caller's text
 * colour themes it. `thumbLabel` floats above the thumb while the slider is hovered or dragged.
 * `preview`, when given, replaces it: the card it returns floats over the value under the pointer
 * while hovering, and over the thumb while dragging. */
export function Slider({
  value,
  min,
  max,
  step = 1,
  onValueChange,
  onValueCommitted,
  thumbLabel,
  ticks,
  preview,
  className,
  "aria-label": ariaLabel,
}: {
  value: number
  min: number
  max: number
  step?: number
  onValueChange?: (value: number) => void
  onValueCommitted?: (value: number) => void
  thumbLabel?: ReactNode
  ticks?: SliderTick[]
  preview?: (value: number) => ReactNode
  className?: string
  "aria-label"?: string
}) {
  const [hoverValue, setHoverValue] = useState<number | null>(null)
  const [dragging, setDragging] = useState(false)
  const span = max - min || 1
  const percent = (v: number) => `${((v - min) / span) * 100}%`

  useEffect(() => {
    if (!dragging) return
    const stop = () => setDragging(false)
    window.addEventListener("pointerup", stop)
    window.addEventListener("pointercancel", stop)
    return () => {
      window.removeEventListener("pointerup", stop)
      window.removeEventListener("pointercancel", stop)
    }
  }, [dragging])

  // The value under the pointer, from the track's own box (the control adds vertical padding only).
  function onPointerMove(e: PointerEvent<HTMLDivElement>) {
    if (!preview || e.pointerType !== "mouse") return
    const track = e.currentTarget.querySelector<HTMLElement>("[data-slider-track]")
    const box = (track ?? e.currentTarget).getBoundingClientRect()
    const fraction = Math.min(1, Math.max(0, (e.clientX - box.left) / box.width))
    setHoverValue(Math.round((min + fraction * span) / step) * step)
  }

  const previewValue = dragging ? value : hoverValue
  return (
    <BaseSlider.Root
      value={value}
      min={min}
      max={max}
      step={step}
      onValueChange={(next) => onValueChange?.(next)}
      onValueCommitted={(next) => onValueCommitted?.(next)}
      className={`group relative w-full touch-none select-none ${className ?? ""}`}
    >
      <BaseSlider.Control
        className={`flex w-full cursor-pointer items-center py-2.5 ${ticks?.some((tick) => tick.label) ? "pb-6" : ""}`}
        onPointerMove={onPointerMove}
        onPointerLeave={() => setHoverValue(null)}
        onPointerDown={() => setDragging(true)}
      >
        <BaseSlider.Track
          data-slider-track=""
          className="relative h-1.5 w-full rounded-full bg-current/25 transition-[height] group-hover:h-2 group-data-[dragging]:h-2"
        >
          {ticks?.map((tick) => (
            <span
              key={`${tick.value}-${tick.accent ? "a" : ""}`}
              title={tick.title}
              className={`absolute top-full mt-1 w-px -translate-x-1/2 bg-current ${
                tick.accent ? "h-3 opacity-100" : tick.major ? "h-2 opacity-60" : "h-1 opacity-35"
              }`}
              style={{ left: percent(tick.value) }}
            >
              {tick.label && (
                <span className="pointer-events-none absolute top-full left-1/2 mt-0.5 -translate-x-1/2 text-[10px] tabular-nums opacity-80">
                  {tick.label}
                </span>
              )}
            </span>
          ))}
          <BaseSlider.Indicator className="rounded-full bg-current" />
          {preview && previewValue != null && (
            <span
              className="pointer-events-none absolute bottom-full z-10 mb-4 -translate-x-1/2"
              style={{ left: percent(previewValue) }}
            >
              {preview(previewValue)}
            </span>
          )}
          <BaseSlider.Thumb aria-label={ariaLabel} className="size-3.5 rounded-full outline-none focus-visible:ring-2 focus-visible:ring-current">
            {/* The dot grows on hover; the label is a sibling so it keeps its size. */}
            <span className="absolute inset-0 rounded-full bg-current shadow-[0_0_0_3px_rgba(0,0,0,0.35)] transition-transform group-hover:scale-125 group-data-[dragging]:scale-125" />
            {thumbLabel != null && !preview && (
              <span className="pointer-events-none absolute bottom-full left-1/2 mb-2.5 -translate-x-1/2 whitespace-nowrap rounded px-1.5 py-0.5 text-xs tabular-nums opacity-0 transition-opacity group-hover:opacity-100 group-data-[dragging]:opacity-100 bg-black/80 text-white">
                {thumbLabel}
              </span>
            )}
          </BaseSlider.Thumb>
        </BaseSlider.Track>
      </BaseSlider.Control>
    </BaseSlider.Root>
  )
}
