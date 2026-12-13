// Reading statistics (035): what the reader reports. Counting happens on the server; the reader
// only knows when a page is shown and whether the tab is visible, so dwell time is measured here.

export type ReadEvent = { kind: "open" } | { kind: "page"; page: number } | { kind: "dwell"; page: number; ms: number }

/** A new reading session starts after this long without any event for the archive. */
export const SESSION_GAP_MS = 30 * 60 * 1000

/** One stretch on one page counts at most this long. */
export const MAX_DWELL_MS = 10 * 60 * 1000

const VISITOR_KEY = "lanrurugi-read-visitor"

/** This browser's anonymous guest id: 16 lowercase letters or digits, made once and kept. */
export function visitorId(): string {
  try {
    const stored = localStorage.getItem(VISITOR_KEY)
    if (stored && /^[a-z0-9]{16}$/.test(stored)) return stored
  } catch {
    // Storage blocked: a fresh id for this page load.
  }
  const alphabet = "abcdefghijklmnopqrstuvwxyz0123456789"
  const bytes = crypto.getRandomValues(new Uint8Array(16))
  const id = Array.from(bytes, (b) => alphabet[b % alphabet.length]).join("")
  try {
    localStorage.setItem(VISITOR_KEY, id)
  } catch {
    // Not kept: the next load counts as another guest.
  }
  return id
}

export type SendEvents = (archiveId: string, events: ReadEvent[], leaving: boolean) => void

/** How long one `SendEvents` call may wait for a burst to gather. Infinite vertical scrolling flips
 *  pages faster than one request each is worth, and the server counts per event, so a batch costs
 *  exactly what the separate posts did. */
export const COALESCE_MS = 1500

/** Groups a burst of events into one request per archive: the first event starts the clock, a
 *  `leaving` call (tab hidden or unloading) sends at once with keepalive. */
export function coalesceSends(
  send: SendEvents,
  schedule: (fn: () => void, ms: number) => unknown = (fn, ms) => setTimeout(fn, ms),
  clear: (handle: unknown) => void = (handle) => clearTimeout(handle as ReturnType<typeof setTimeout>),
): SendEvents {
  const pending = new Map<string, ReadEvent[]>()
  let timer: unknown = null
  const flush = (leaving: boolean) => {
    if (timer !== null) {
      clear(timer)
      timer = null
    }
    for (const [archiveId, events] of pending) send(archiveId, events, leaving)
    pending.clear()
  }
  return (archiveId, events, leaving) => {
    if (events.length === 0) return
    const queued = pending.get(archiveId)
    if (queued) queued.push(...events)
    else pending.set(archiveId, [...events])
    if (leaving) {
      flush(true)
      return
    }
    if (timer === null) timer = schedule(() => flush(false), COALESCE_MS)
  }
}

/** Sends to the server, never retrying and never surfacing a failure. `leaving` keeps the request
 *  alive while the page unloads. */
export function postReadEvents(visitor: string | undefined): SendEvents {
  return (archiveId, events, leaving) => {
    if (events.length === 0) return
    void fetch(`/api/archives/${encodeURIComponent(archiveId)}/read-events`, {
      method: "POST",
      headers: { "Content-Type": "application/json" },
      body: JSON.stringify({ visitor, events }),
      keepalive: leaving,
    }).catch(() => {})
  }
}

/** Follows one reader: the page on screen and how long it has been visible. */
export class ReadTracker {
  private current: { archiveId: string; page: number } | null = null
  /** When the current page became visible, or null while hidden. */
  private visibleSince: number | null = null
  private dwell = 0
  private lastEvent = new Map<string, number>()

  private readonly send: SendEvents
  private readonly now: () => number
  private visible: boolean

  constructor(send: SendEvents, now: () => number = () => Date.now(), visible = true) {
    this.send = send
    this.now = now
    this.visible = visible
  }

  /** A page of `archiveId` is now on screen (its own page number, 1-based). */
  show(archiveId: string, page: number) {
    if (this.current?.archiveId === archiveId && this.current.page === page) return
    this.flush(false)
    const at = this.now()
    const events: ReadEvent[] = []
    const last = this.lastEvent.get(archiveId)
    if (last === undefined || at - last > SESSION_GAP_MS) events.push({ kind: "open" })
    events.push({ kind: "page", page })
    this.lastEvent.set(archiveId, at)
    this.current = { archiveId, page }
    this.dwell = 0
    this.visibleSince = this.visible ? at : null
    this.send(archiveId, events, false)
  }

  /** The tab was shown or hidden; hidden time is not dwell. */
  setVisible(visible: boolean) {
    if (visible === this.visible) return
    this.visible = visible
    if (visible) {
      this.visibleSince = this.now()
    } else {
      this.flush(true)
    }
  }

  /** Reports the current page's dwell so far. `leaving`: the page may be unloading. */
  flush(leaving: boolean) {
    if (!this.current) return
    const at = this.now()
    if (this.visibleSince !== null) {
      this.dwell += at - this.visibleSince
      this.visibleSince = this.visible ? at : null
    }
    const ms = Math.min(Math.round(this.dwell), MAX_DWELL_MS)
    this.dwell = 0
    if (ms <= 0) return
    this.lastEvent.set(this.current.archiveId, at)
    this.send(this.current.archiveId, [{ kind: "dwell", page: this.current.page, ms }], leaving)
  }
}
