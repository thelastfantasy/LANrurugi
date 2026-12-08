import { describe, expect, it } from "vitest"

import { MAX_DWELL_MS, type ReadEvent, ReadTracker, SESSION_GAP_MS } from "@/lib/readEvents"

function setup(visible = true) {
  let clock = 0
  const sent: { id: string; events: ReadEvent[]; leaving: boolean }[] = []
  const tracker = new ReadTracker((id, events, leaving) => sent.push({ id, events, leaving }), () => clock, visible)
  return { tracker, sent, advance: (ms: number) => (clock += ms) }
}

describe("read tracker", () => {
  it("opens once per session and reports each page with its visible dwell", () => {
    const { tracker, sent, advance } = setup()
    tracker.show("a", 1)
    advance(5000)
    tracker.show("a", 2)
    advance(SESSION_GAP_MS - 1)
    tracker.show("a", 3)
    expect(sent.map((s) => s.events)).toEqual([
      [{ kind: "open" }, { kind: "page", page: 1 }],
      [{ kind: "dwell", page: 1, ms: 5000 }],
      [{ kind: "page", page: 2 }],
      [{ kind: "dwell", page: 2, ms: MAX_DWELL_MS }],
      [{ kind: "page", page: 3 }],
    ])
  })

  it("starts a new session after the gap, and per archive", () => {
    const { tracker, sent, advance } = setup()
    tracker.show("a", 1)
    tracker.show("b", 1)
    advance(SESSION_GAP_MS + 1)
    tracker.show("a", 2)
    const opens = sent.filter((s) => s.events.some((e) => e.kind === "open")).map((s) => s.id)
    expect(opens).toEqual(["a", "b", "a"])
  })

  it("does not count time while the tab is hidden", () => {
    const { tracker, sent, advance } = setup()
    tracker.show("a", 7)
    advance(2000)
    tracker.setVisible(false)
    advance(60_000)
    tracker.setVisible(true)
    advance(3000)
    tracker.flush(true)
    const dwell = sent.flatMap((s) => s.events).filter((e) => e.kind === "dwell")
    expect(dwell).toEqual([
      { kind: "dwell", page: 7, ms: 2000 },
      { kind: "dwell", page: 7, ms: 3000 },
    ])
    expect(sent.at(-1)?.leaving).toBe(true)
  })
})
