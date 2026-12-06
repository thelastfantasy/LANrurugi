import type Lenis from "lenis"
import { useEffect, useRef } from "react"

/** Mounts a Lenis instance on `elRef.current` for horizontal scrolling
 * (`gestureOrientation: "both"` lets vertical wheel input drive horizontal scroll). Lenis is
 * fetched on first use, so a page that only imports `@/hooks` does not load it. */
export function useHorizontalScroll(
  elRef: React.RefObject<HTMLElement | null>,
  opts?: { wheelMultiplier?: number; lerp?: number },
) {
  const lenisRef = useRef<Lenis | null>(null)

  useEffect(() => {
    const el = elRef.current
    if (!el) return
    let cancelled = false
    let lenis: Lenis | null = null
    void import("lenis").then(({ default: LenisClass }) => {
      if (cancelled) return
      lenis = new LenisClass({
        wrapper: el,
        content: el,
        orientation: "horizontal",
        gestureOrientation: "both",
        wheelMultiplier: opts?.wheelMultiplier ?? 4.5,
        lerp: opts?.lerp ?? 0.1,
        autoRaf: true,
      })
      lenisRef.current = lenis
    })
    return () => {
      cancelled = true
      lenis?.destroy()
      lenisRef.current = null
    }
    // eslint-disable-next-line react-hooks/exhaustive-deps
  }, [])

  return lenisRef
}
