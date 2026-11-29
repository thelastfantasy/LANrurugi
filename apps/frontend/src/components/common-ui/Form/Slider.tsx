import { Slider as BaseSlider } from "@base-ui/react/slider"
import type { PointerEvent, ReactNode } from "react"
import { useEffect, useRef, useState } from "react"

/** A mark under the track: `label` prints beneath it, `major` makes it taller; `title` is its hover
 *  text. With `notch` it is drawn inside the track instead, a video player's chapter mark — `tall`
 *  ones reach a little past the track's edges. */
export interface SliderTick {
  value: number
  label?: string
  major?: boolean
  notch?: boolean
  tall?: boolean
  title?: string
}

/** An icon just outside the track at `value` — above it, or below with `below` — with `title` as its
 *  hover text. Marks sharing a value and side stack away from the track. */
export interface SliderMark {
  value: number
  icon: string
  title?: string
  below?: boolean
}

/** How close (in px along the track) a pointer has to come to a mark for the value to snap to it. */
const SNAP_PX = 10

/** A single-value slider on Base UI's `Slider`: click anywhere on the track or drag the thumb.
 * `onValueChange` follows the drag; `onValueCommitted` fires once, on release or on a click, which is
 * where an expensive action (a page jump) belongs. Drawn in `currentColor`, so the caller's text
 * colour themes it. `thumbLabel` floats above the thumb while the slider is hovered or dragged.
 * `preview`, when given, replaces it: the card it returns floats over the value under the pointer
 * while hovering, and over the thumb while dragging. Near a mark the hovered, dragged and clicked
 * value snaps to it (Shift held turns that off — not Alt, which in Firefox on Windows opens the menu
 * bar when released), so a small icon is easy to hit without growing. `start` / `end` sit either side
 * of the bar, centred on it whatever the marks and ticks add above or below; they take no input. */
export function Slider({
  value,
  min,
  max,
  step = 1,
  onValueChange,
  onValueCommitted,
  thumbLabel,
  ticks,
  marks,
  preview,
  start,
  end,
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
  marks?: SliderMark[]
  preview?: (value: number) => ReactNode
  start?: ReactNode
  end?: ReactNode
  className?: string
  "aria-label"?: string
}) {
  const [hoverValue, setHoverValue] = useState<number | null>(null)
  const [dragging, setDragging] = useState(false)
  const span = max - min || 1
  const percent = (v: number) => `${((v - min) / span) * 100}%`
  // Read by Base UI's change callbacks, which carry neither the track's width nor the modifiers.
  const trackWidth = useRef(0)
  const snapOff = useRef(false)

  /** `v`, or the nearest mark when it lies within `SNAP_PX` of it. */
  function snap(v: number): number {
    if (!marks?.length || snapOff.current || trackWidth.current <= 0) return v
    let nearest = v
    let best = Infinity
    for (const mark of marks) {
      const distance = Math.abs(mark.value - v)
      if (distance < best) {
        best = distance
        nearest = mark.value
      }
    }
    return (best / span) * trackWidth.current <= SNAP_PX ? nearest : v
  }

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

  function measure(e: PointerEvent<HTMLDivElement>) {
    const track = e.currentTarget.querySelector<HTMLElement>("[data-slider-track]")
    const box = (track ?? e.currentTarget).getBoundingClientRect()
    trackWidth.current = box.width
    snapOff.current = e.shiftKey
    return box
  }

  // The value under the pointer, from the track's own box (the control adds vertical padding only).
  function onPointerMove(e: PointerEvent<HTMLDivElement>) {
    const box = measure(e)
    if (!preview || e.pointerType !== "mouse") return
    const fraction = Math.min(1, Math.max(0, (e.clientX - box.left) / box.width))
    setHoverValue(snap(Math.round((min + fraction * span) / step) * step))
  }

  const previewValue = dragging ? value : hoverValue
  // The mark the pointer is on, lit up; none while Shift keeps snapping off.
  const snappedValue =
    previewValue != null && marks?.some((mark) => mark.value === previewValue) ? previewValue : null
  // Base UI maps a click across the control's whole width, so the end labels sit beside it, not in
  // it; the same vertical padding centres them on the bar.
  const padding = `py-2.5 ${
    ticks?.some((tick) => tick.label) ? (marks?.some((m) => m.below) ? "pb-9" : "pb-6") : ""
  } ${marks?.some((m) => !m.below) ? "pt-7" : ""}`
  const endLabel = (node: ReactNode) => (
    <span className={`flex flex-none cursor-default items-center ${padding}`}>{node}</span>
  )
  const markStacks = new Map<string, SliderMark[]>()
  for (const mark of marks ?? []) {
    const key = `${mark.below ? "b" : "a"}${mark.value}`
    markStacks.set(key, [...(markStacks.get(key) ?? []), mark])
  }
  return (
    <BaseSlider.Root
      value={value}
      min={min}
      max={max}
      step={step}
      onValueChange={(next) => onValueChange?.(snap(next))}
      onValueCommitted={(next) => onValueCommitted?.(snap(next))}
      className={`group relative flex w-full touch-none gap-3.5 select-none ${className ?? ""}`}
    >
      {start != null && endLabel(start)}
      <BaseSlider.Control
        className={`flex min-w-0 flex-1 cursor-pointer items-center ${padding}`}
        onPointerMove={onPointerMove}
        onPointerLeave={() => setHoverValue(null)}
        onPointerDown={(e) => {
          measure(e)
          setDragging(true)
        }}
      >
        <BaseSlider.Track
          data-slider-track=""
          className="relative h-1.5 w-full rounded-full bg-current/25 transition-[height,margin] group-hover:-my-px group-hover:h-2 group-data-[dragging]:-my-px group-data-[dragging]:h-2"
        >
          {/* The 1px negative margins give back what the hover growth takes, and everything outside
              the bar is placed from its centre line rather than its edges, so the bar thickens in
              place and nothing around it moves. */}
          {ticks?.filter((tick) => !tick.notch).map((tick) => (
            <span
              key={tick.value}
              title={tick.title}
              className={`absolute top-1/2 w-px -translate-x-1/2 bg-current ${
                marks?.some((m) => m.below) ? "mt-[19px]" : "mt-[7px]"
              } ${
                tick.major ? "h-2 opacity-60" : "h-1 opacity-35"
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
          {[...markStacks].map(([key, stack]) => (
            <span
              key={key}
              className={`absolute flex -translate-x-1/2 items-center gap-px ${
                stack[0].below ? "top-1/2 mt-[7px] flex-col" : "bottom-1/2 mb-[7px] flex-col-reverse"
              }`}
              style={{ left: percent(stack[0].value) }}
            >
              {stack.map((mark) => (
                <i
                  key={mark.icon}
                  className={`${mark.icon} text-[10px] leading-none transition-[opacity,filter] ${
                    mark.value === snappedValue
                      ? "opacity-100 drop-shadow-[0_0_3px_rgba(255,255,255,0.95)]"
                      : "opacity-70"
                  }`}
                  title={mark.title}
                  aria-hidden="true"
                />
              ))}
            </span>
          ))}
          <BaseSlider.Indicator className="rounded-full bg-current" />
          {/* After the indicator, so a notch shows on the filled part too: dark with light edges,
              readable over both the filled and the empty track. */}
          {ticks?.filter((tick) => tick.notch).map((tick) => (
            <span
              key={`notch-${tick.value}`}
              title={tick.title}
              className={`absolute w-[3px] -translate-x-1/2 border-x border-white/70 bg-black/80 ${
                tick.tall ? "-inset-y-[3px]" : "inset-y-0"
              }`}
              style={{ left: percent(tick.value) }}
            />
          ))}
          {preview && previewValue != null && (
            <span
              className="pointer-events-none absolute bottom-1/2 z-10 mb-[19px] -translate-x-1/2"
              style={{ left: percent(previewValue) }}
            >
              {preview(previewValue)}
            </span>
          )}
          {/* Not a pointer target: pressing on the dot would otherwise grab it where it is, so a click
              a page or two beside it (well inside the dot) would not move it as the preview promised.
              The control still drags it. */}
          <BaseSlider.Thumb aria-label={ariaLabel} className="pointer-events-none size-3.5 rounded-full outline-none focus-visible:ring-2 focus-visible:ring-current">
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
      {end != null && endLabel(end)}
    </BaseSlider.Root>
  )
}
