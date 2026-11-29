import { useEffect, useRef } from "react"

const MODIFIERS = new Set(["Shift", "Control", "Alt", "Meta", "CapsLock"])

/** Unshifted and shifted characters of the US-layout punctuation and digit keys, by `code`. */
const US_KEYS: Record<string, [string, string]> = {
  Slash: ["/", "?"],
  Period: [".", ">"],
  Comma: [",", "<"],
  Semicolon: [";", ":"],
  Quote: ["'", '"'],
  BracketLeft: ["[", "{"],
  BracketRight: ["]", "}"],
  Backslash: ["\\", "|"],
  Backquote: ["`", "~"],
  Minus: ["-", "_"],
  Equal: ["=", "+"],
  Digit1: ["1", "!"],
  Digit2: ["2", "@"],
  Digit3: ["3", "#"],
  Digit4: ["4", "$"],
  Digit5: ["5", "%"],
  Digit6: ["6", "^"],
  Digit7: ["7", "&"],
  Digit8: ["8", "*"],
  Digit9: ["9", "("],
  Digit0: ["0", ")"],
}

/** The character a physical key types on a US layout, or `null` for one outside the table. */
function usKey(code: string, shift: boolean): string | null {
  const letter = /^Key([A-Z])$/.exec(code)?.[1]
  if (letter) return shift ? letter : letter.toLowerCase()
  const pair = US_KEYS[code]
  return pair ? pair[shift ? 1 : 0] : null
}

/** A single character outside ASCII: what a Chinese IME's punctuation mode turns `/` (、), `?` (？),
 *  `,` (，) and `.` (。) into. */
function imeCharacter(key: string) {
  return key.length === 1 && key.charCodeAt(0) > 0x7e
}

function withKey(e: KeyboardEvent, key: string, shiftKey: boolean): KeyboardEvent {
  return new KeyboardEvent(e.type, {
    key,
    code: e.code,
    shiftKey,
    ctrlKey: e.ctrlKey,
    altKey: e.altKey,
    metaKey: e.metaKey,
    repeat: e.repeat,
  })
}

function editable(target: EventTarget | null) {
  const el = target as HTMLElement | null
  return (
    !!el &&
    (el.tagName === "INPUT" || el.tagName === "TEXTAREA" || el.tagName === "SELECT" || el.isContentEditable)
  )
}

/** The key that was pressed, as `keydown` would have named it: from the physical key when an IME
 *  renamed it or Shift was held at the press but let go before the release, else the release's own. */
function released(up: KeyboardEvent, down: KeyboardEvent): KeyboardEvent {
  const shift = down.shiftKey || up.shiftKey
  if (shift === up.shiftKey && !imeCharacter(up.key)) return up
  const key = usKey(up.code, shift)
  return key ? withKey(up, key, shift) : up
}

/** A keydown an IME renamed into its own punctuation, named after the physical key instead. Left
 *  alone while typing in a field, where it is text, not a shortcut. */
function pressedKey(e: KeyboardEvent): KeyboardEvent {
  if (!imeCharacter(e.key) || editable(e.target)) return e
  const key = usKey(e.code, e.shiftKey)
  return key ? withKey(e, key, e.shiftKey) : e
}

/**
 * Listens for shortcut keys on `target` the way `addEventListener("keydown", …)` would, but keeps
 * them working while a Chinese/Japanese IME is switched on. Some IMEs (Baidu's, for one) take every
 * printable key first and hand the page a `keydown` that only says "Process" (keyCode 229); the
 * `keyup` that follows still names the real key, so such a key is delivered on its release instead.
 * Keys the IME lets through arrive on `keydown` as usual; one it renamed into its own punctuation
 * (`？` for `?`) is named after the physical key. A key pressed while typing in a field never takes
 * the release path. Returns the cleanup.
 *
 * Not for hold-to-show keys that also need their release: under such an IME both would arrive at
 * once.
 */
export function listenShortcutKeys(
  target: Window | Document,
  handler: (e: KeyboardEvent) => void,
  capture = false,
): () => void {
  let pressed: KeyboardEvent | null = null
  const onKeyDown = (e: Event) => {
    const key = e as KeyboardEvent
    if (key.isComposing || key.key === "Process" || key.keyCode === 229) {
      pressed = editable(key.target) ? null : key
      return
    }
    pressed = null
    handler(pressedKey(key))
  }
  const onKeyUp = (e: Event) => {
    const key = e as KeyboardEvent
    // Shift let go before the key it modified must not use up the wait.
    if (!pressed || MODIFIERS.has(key.key)) return
    const down = pressed
    pressed = null
    handler(released(key, down))
  }
  target.addEventListener("keydown", onKeyDown, capture)
  target.addEventListener("keyup", onKeyUp, capture)
  return () => {
    target.removeEventListener("keydown", onKeyDown, capture)
    target.removeEventListener("keyup", onKeyUp, capture)
  }
}

/** [`listenShortcutKeys`] on `window` for a component's lifetime; `handler` may change freely. */
export function useShortcutKeys(
  handler: (e: KeyboardEvent) => void,
  { capture = false, enabled = true }: { capture?: boolean; enabled?: boolean } = {},
) {
  const latest = useRef(handler)
  latest.current = handler
  useEffect(() => {
    if (!enabled) return
    return listenShortcutKeys(window, (e) => latest.current(e), capture)
  }, [capture, enabled])
}
