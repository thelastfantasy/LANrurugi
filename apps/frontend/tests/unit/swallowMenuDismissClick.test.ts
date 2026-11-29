import { renderHook } from "@testing-library/react"
import { afterEach, beforeEach, describe, expect, it, vi } from "vitest"

import { useSwallowMenuDismissClick } from "@/hooks/useSwallowMenuDismissClick"

/** The menu counts as open one tick after the right-click, once the app's own handlers have run. */
function openMenu(prevented = false) {
  const event = new MouseEvent("contextmenu", { bubbles: true, cancelable: true })
  if (prevented) event.preventDefault()
  document.body.dispatchEvent(event)
  vi.runAllTimers()
}

/** A move at `ms` on the event clock. */
function move(ms: number) {
  fire("mousemove", { timeStamp: ms })
}

function fire(type: string, init: Record<string, unknown> = {}) {
  const event = new MouseEvent(type, { bubbles: true, cancelable: true })
  for (const [key, value] of Object.entries(init)) Object.defineProperty(event, key, { value })
  document.body.dispatchEvent(event)
}

/** A mouse press of `button`, with its release and (for the primary button) its click. */
function press(button = 0) {
  fire("pointerdown", { pointerType: "mouse", button })
  fire("mousedown", { button })
  fire("pointerup", { pointerType: "mouse", button })
  fire("mouseup", { button })
  if (button === 0) fire("click", { button })
}

describe("useSwallowMenuDismissClick", () => {
  const clicks = vi.fn()
  beforeEach(() => {
    vi.useFakeTimers()
  })
  afterEach(() => {
    vi.useRealTimers()
    clicks.mockReset()
    document.body.removeEventListener("click", clicks)
  })

  it("swallows the click that closes the browser menu, and only that one", () => {
    const { unmount } = renderHook(() => useSwallowMenuDismissClick())
    document.body.addEventListener("click", clicks)
    press(2)
    openMenu()
    // A quick burst of moves just before the dismissing click does not count as being back.
    move(1000)
    move(1010)
    move(1020)
    press(0)
    expect(clicks).not.toHaveBeenCalled()
    press(0)
    expect(clicks).toHaveBeenCalledTimes(1)
    unmount()
  })

  it("lets clicks through once the pointer is back on the page, or the app drew its own menu", () => {
    const { unmount } = renderHook(() => useSwallowMenuDismissClick())
    document.body.addEventListener("click", clicks)
    press(2)
    openMenu()
    move(1000)
    move(1200)
    press(0)
    expect(clicks).toHaveBeenCalledTimes(1)

    press(2)
    openMenu(true)
    press(0)
    expect(clicks).toHaveBeenCalledTimes(2)
    unmount()
  })

  it("does not stay armed after a right-click reopens the menu", () => {
    const { unmount } = renderHook(() => useSwallowMenuDismissClick())
    document.body.addEventListener("click", clicks)
    press(2)
    openMenu()
    press(2)
    fire("keydown")
    press(0)
    expect(clicks).toHaveBeenCalledTimes(1)
    unmount()
  })
})
