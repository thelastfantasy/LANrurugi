import { describe, expect, it } from "vitest"

import { coalesceSends, MAX_DWELL_MS, type ReadEvent, ReadTracker, SESSION_GAP_MS } from "@/lib/readEvents"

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

describe("coalescing read events", () => {
  function harness() {
    const sent: { id: string; events: ReadEvent[]; leaving: boolean }[] = []
    const timers: (() => void)[] = []
    const send = coalesceSends(
      (id, events, leaving) => sent.push({ id, events, leaving }),
      (fn) => {
        timers.push(fn)
        return timers.length - 1
      },
      () => {},
    )
    const run = () => {
      const pending = timers.splice(0)
      pending.forEach((fn) => fn())
    }
    return { sent, send, timers, run }
  }

  it("sends one request for a burst and keeps the event order", () => {
    const { sent, send, run } = harness()
    send("a", [{ kind: "open" }, { kind: "page", page: 1 }], false)
    send("a", [{ kind: "dwell", page: 1, ms: 200 }], false)
    send("a", [{ kind: "page", page: 2 }], false)
    expect(sent).toHaveLength(0)
    run()
    expect(sent).toHaveLength(1)
    expect(sent[0].events).toEqual([
      { kind: "open" },
      { kind: "page", page: 1 },
      { kind: "dwell", page: 1, ms: 200 },
      { kind: "page", page: 2 },
    ])
  })

  it("keeps archives apart and sends a leaving call at once", () => {
    const { sent, send } = harness()
    send("a", [{ kind: "page", page: 1 }], false)
    send("b", [{ kind: "page", page: 9 }], false)
    send("b", [{ kind: "dwell", page: 9, ms: 10 }], true)
    expect(sent.map((s) => [s.id, s.leaving])).toEqual([
      ["a", true],
      ["b", true],
    ])
  })

  it("ignores an empty batch", () => {
    const { sent, send, run } = harness()
    send("a", [], false)
    run()
    expect(sent).toHaveLength(0)
  })
})
