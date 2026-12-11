import { renderHook } from "@testing-library/react"
import { afterEach, describe, expect, it, vi } from "vitest"

import { type SwipeOptions, useSwipe } from "@/hooks/useSwipe"

// jsdom has no Touch constructor: a plain event carrying the coordinates is all the hook reads.
function touch(target: EventTarget, type: string, x: number, y: number, fingers = 1) {
  const event = new Event(type, { bubbles: true, cancelable: true })
  const list = Array.from({ length: type === "touchend" ? 0 : fingers }, () => ({ clientX: x, clientY: y }))
  Object.defineProperty(event, "touches", { value: list })
  Object.defineProperty(event, "changedTouches", { value: [{ clientX: x, clientY: y }] })
  target.dispatchEvent(event)
  return event
}

/** A drag from (x0, y0) through `steps` points to the last one, then released there. */
function drag(el: Element, points: [number, number][]) {
  const [[x0, y0], ...rest] = points
  touch(el, "touchstart", x0, y0)
  const moves = rest.map(([x, y]) => touch(el, "touchmove", x, y))
  const [xe, ye] = points[points.length - 1]
  touch(el, "touchend", xe, ye)
  return moves
}

function setup(options: Partial<SwipeOptions>) {
  const el = document.createElement("div")
  document.body.appendChild(el)
  const handlers = { onSwipe: vi.fn(), onDrag: vi.fn(), onCancel: vi.fn() }
  renderHook(() => useSwipe(el, { directions: ["right"], threshold: 60, ...handlers, ...options }))
  return { el, ...handlers }
}

afterEach(() => {
  document.body.innerHTML = ""
})

describe("useSwipe", () => {
  it("reports a swipe past the threshold on release, in its direction", () => {
    const { el, onSwipe, onCancel } = setup({})
    drag(el, [[10, 10], [40, 12], [90, 14]])
    expect(onSwipe).toHaveBeenCalledWith("right", 80)
    expect(onCancel).not.toHaveBeenCalled()
  })

  it("ignores a tap, a drag the other way, and a mostly vertical drag", () => {
    const { el, onSwipe } = setup({ claim: true })
    drag(el, [[10, 10], [13, 12]])
    drag(el, [[100, 10], [20, 12]])
    drag(el, [[10, 10], [40, 120]])
    expect(onSwipe).not.toHaveBeenCalled()
  })

  it("claimed: follows the finger, cancels the browser's handling, springs back when short", () => {
    const { el, onSwipe, onDrag, onCancel } = setup({ claim: true })
    const moves = drag(el, [[10, 10], [30, 11], [50, 12]])
    expect(onDrag).toHaveBeenLastCalledWith(40, el)
    expect(moves.at(-1)?.defaultPrevented).toBe(true)
    expect(onSwipe).not.toHaveBeenCalled()
    expect(onCancel).toHaveBeenCalledWith(el)
  })

  it("watching only: never cancels the move (the page still scrolls) and never drags", () => {
    const { el, onSwipe, onDrag } = setup({ directions: ["up"], threshold: 12, claim: false })
    const moves = drag(el, [[10, 100], [11, 90], [12, 60]])
    expect(moves.every((m) => !m.defaultPrevented)).toBe(true)
    expect(onDrag).not.toHaveBeenCalled()
    expect(onSwipe).toHaveBeenCalledWith("up", 40)
  })

  it("fireOnMove reports once, as soon as the threshold is passed", () => {
    const { el, onSwipe } = setup({ directions: ["up"], threshold: 12, fireOnMove: true })
    touch(el, "touchstart", 10, 100)
    touch(el, "touchmove", 10, 92)
    expect(onSwipe).not.toHaveBeenCalled()
    touch(el, "touchmove", 10, 80)
    expect(onSwipe).toHaveBeenCalledTimes(1)
    touch(el, "touchmove", 10, 40)
    touch(el, "touchend", 10, 40)
    expect(onSwipe).toHaveBeenCalledTimes(1)
  })

  it("blockBrowserGestures cancels the first move of any touch, whatever its direction", () => {
    const { el } = setup({ claim: true, blockBrowserGestures: true })
    const [first] = drag(el, [[10, 10], [10, 40], [10, 80]])
    expect(first.defaultPrevented).toBe(true)
  })

  it("leaves touches in a [data-swipe-ignore] subtree, ones canStart refuses, and two fingers", () => {
    const canStart = vi.fn(() => false)
    const { el, onSwipe } = setup({ canStart })
    drag(el, [[10, 10], [90, 10]])
    expect(canStart).toHaveBeenCalled()

    const free = setup({})
    const strip = document.createElement("div")
    strip.setAttribute("data-swipe-ignore", "")
    free.el.appendChild(strip)
    drag(strip, [[10, 10], [90, 10]])
    touch(free.el, "touchstart", 10, 10, 2)
    touch(free.el, "touchmove", 90, 10, 2)
    touch(free.el, "touchend", 90, 10)
    expect(onSwipe).not.toHaveBeenCalled()
    expect(free.onSwipe).not.toHaveBeenCalled()
  })

  it("a claimed drag reversed past its start is cancelled, not reported the other way", () => {
    const { el, onSwipe, onCancel } = setup({ claim: true })
    drag(el, [[100, 10], [130, 10], [20, 10]])
    expect(onSwipe).not.toHaveBeenCalled()
    expect(onCancel).toHaveBeenCalled()
  })

  it("a threshold function is read at release", () => {
    let width = 1000
    const { el, onSwipe } = setup({ threshold: () => width * 0.25 })
    drag(el, [[10, 10], [110, 10]])
    expect(onSwipe).not.toHaveBeenCalled()
    width = 200
    drag(el, [[10, 10], [110, 10]])
    expect(onSwipe).toHaveBeenCalledTimes(1)
  })
})
