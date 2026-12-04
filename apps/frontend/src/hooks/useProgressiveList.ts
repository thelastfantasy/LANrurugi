import { startTransition, useEffect, useState } from "react"

/** `items`, but only the first `first` of them until the browser has painted those: a result page
 *  of 100 cards took about half a second to draw on a phone, and the screen shows a handful. The
 *  rest follow as an interruptible update, so a tap during it is not held up. A new list starts
 *  over. */
export function useProgressiveList<T>(items: T[], first: number): T[] {
  const [complete, setComplete] = useState<T[] | null>(null)
  useEffect(() => {
    if (items.length <= first) return
    // Two frames: the first lets the browser lay out and paint the short list.
    let frame = requestAnimationFrame(() => {
      frame = requestAnimationFrame(() => startTransition(() => setComplete(items)))
    })
    return () => cancelAnimationFrame(frame)
  }, [items, first])
  return complete === items || items.length <= first ? items : items.slice(0, first)
}
