import { useEffect } from "react"

/** How long the pointer has to keep moving on the page before the browser menu counts as closed.
 *  A browser may send a quick burst of moves just before the click that dismisses its menu, and
 *  some deliver moves while the menu is open; a person moving on after closing it takes longer. */
const MOVING_FOR_MS = 150

/** `localStorage["lrr-debug-menu-dismiss"] = "1"` logs each decision, for a browser this guess fails
 *  on. */
function debug(...args: unknown[]) {
  try {
    if (localStorage.getItem("lrr-debug-menu-dismiss") === "1") console.warn("[menu-dismiss]", ...args)
  } catch {
    // Storage blocked: no diagnostics.
  }
}

/**
 * Swallows the click that closes the browser's own context menu. Chrome hands that click to the
 * page as well, so in the reader closing the menu over a page also turned it. A page cannot ask
 * whether that menu is open; it is assumed open after a mouse right-click nothing in the app
 * claimed (`preventDefault`), and closed once the pointer has kept moving on the page for a while, a
 * key is pressed or the wheel turns.
 */
export function useSwallowMenuDismissClick() {
  useEffect(() => {
    let mouse = false
    let menuOpen = false
    let movingSince = 0
    let swallowing = false

    const onPointerDownCapture = (e: PointerEvent) => {
      mouse = e.pointerType === "mouse"
      swallowing = false
      if (!menuOpen) return
      menuOpen = false
      // Another right-click just reopens the menu; only a primary press is a dismissing click.
      if (e.button !== 0) return
      debug("swallowing the click that closes the menu")
      // The press, its release and the click it makes all belong to closing the menu.
      swallowing = true
      e.preventDefault()
      e.stopImmediatePropagation()
    }
    const swallow = (e: Event) => {
      if (!swallowing) return
      e.preventDefault()
      e.stopImmediatePropagation()
      if (e.type === "click") swallowing = false
    }
    // Captured, so a handler that stops the event on its way cannot hide it; whether the app drew
    // its own menu is only known once every handler has run.
    const onContextMenu = (e: MouseEvent) => {
      if (!mouse) return
      setTimeout(() => {
        if (e.defaultPrevented) return
        menuOpen = true
        movingSince = 0
        debug("browser menu assumed open")
      }, 0)
    }
    const onMove = (e: MouseEvent) => {
      if (!menuOpen) return
      if (!movingSince) movingSince = e.timeStamp
      else if (e.timeStamp - movingSince >= MOVING_FOR_MS) {
        menuOpen = false
        debug("pointer back on the page; menu assumed closed")
      }
    }
    const resume = (e: Event) => {
      if (menuOpen) debug(`menu assumed closed by ${e.type}`)
      menuOpen = false
    }

    window.addEventListener("pointerdown", onPointerDownCapture, true)
    window.addEventListener("mousedown", swallow, true)
    window.addEventListener("pointerup", swallow, true)
    window.addEventListener("mouseup", swallow, true)
    window.addEventListener("click", swallow, true)
    window.addEventListener("contextmenu", onContextMenu, true)
    window.addEventListener("mousemove", onMove, true)
    window.addEventListener("keydown", resume, true)
    window.addEventListener("wheel", resume, { capture: true, passive: true })
    return () => {
      window.removeEventListener("pointerdown", onPointerDownCapture, true)
      window.removeEventListener("mousedown", swallow, true)
      window.removeEventListener("pointerup", swallow, true)
      window.removeEventListener("mouseup", swallow, true)
      window.removeEventListener("click", swallow, true)
      window.removeEventListener("contextmenu", onContextMenu, true)
      window.removeEventListener("mousemove", onMove, true)
      window.removeEventListener("keydown", resume, true)
      window.removeEventListener("wheel", resume, { capture: true })
    }
  }, [])
}
