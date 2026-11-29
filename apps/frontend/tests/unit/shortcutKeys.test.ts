import { describe, expect, it, vi } from "vitest"

import { listenShortcutKeys } from "@/hooks/useShortcutKeys"

function press(type: "keydown" | "keyup", init: KeyboardEventInit & { keyCode?: number }) {
  const event = new KeyboardEvent(type, init)
  if (init.keyCode !== undefined) Object.defineProperty(event, "keyCode", { value: init.keyCode })
  window.dispatchEvent(event)
}

describe("listenShortcutKeys", () => {
  it("delivers a key the IME lets through on keydown, once", () => {
    const handler = vi.fn()
    const stop = listenShortcutKeys(window, handler)
    press("keydown", { key: "?", code: "Slash", shiftKey: true })
    press("keyup", { key: "?", code: "Slash", shiftKey: true })
    expect(handler).toHaveBeenCalledTimes(1)
    expect(handler.mock.calls[0][0].key).toBe("?")
    stop()
  })

  it("delivers a key an IME swallowed on its release, past a Shift let go first", () => {
    const handler = vi.fn()
    const stop = listenShortcutKeys(window, handler)
    press("keydown", { key: "Shift", code: "ShiftLeft", shiftKey: true })
    press("keydown", { key: "Process", code: "Slash", shiftKey: true, keyCode: 229 })
    press("keyup", { key: "Shift", code: "ShiftLeft" })
    press("keyup", { key: "/", code: "Slash" })
    expect(handler.mock.calls.map(([e]) => e.key)).toEqual(["Shift", "?"])
    stop()
  })

  it("names an IME's own punctuation after the physical key, on press and on release", () => {
    const handler = vi.fn()
    const stop = listenShortcutKeys(window, handler)
    press("keydown", { key: "？", code: "Slash", shiftKey: true })
    press("keydown", { key: "Process", code: "Slash", keyCode: 229 })
    press("keyup", { key: "、", code: "Slash" })
    press("keydown", { key: "，", code: "Comma" })
    expect(handler.mock.calls.map(([e]) => e.key)).toEqual(["?", "/", ","])
    stop()
  })

  it("leaves IME punctuation typed into a field as it is", () => {
    const handler = vi.fn()
    const stop = listenShortcutKeys(window, handler)
    const input = document.createElement("input")
    document.body.append(input)
    input.dispatchEvent(new KeyboardEvent("keydown", { key: "？", code: "Slash", shiftKey: true, bubbles: true }))
    expect(handler.mock.calls[0][0].key).toBe("？")
    input.remove()
    stop()
  })

  it("never takes the release path for a key pressed in a text field", () => {
    const handler = vi.fn()
    const stop = listenShortcutKeys(window, handler)
    const input = document.createElement("input")
    document.body.append(input)
    input.dispatchEvent(new KeyboardEvent("keydown", { key: "Process", code: "KeyA", bubbles: true }))
    press("keyup", { key: "a", code: "KeyA" })
    expect(handler).not.toHaveBeenCalled()
    input.remove()
    stop()
  })

  it("stops listening after cleanup", () => {
    const handler = vi.fn()
    listenShortcutKeys(window, handler)()
    press("keydown", { key: "a", code: "KeyA" })
    expect(handler).not.toHaveBeenCalled()
  })
})
