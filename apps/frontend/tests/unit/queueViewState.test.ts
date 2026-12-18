import { beforeEach, describe, expect, it } from "vitest"

import {
  migrateQueueViewState,
  queueViewKeyFor,
  readQueueViewState,
  writeQueueGroupOpen,
  writeQueuePageScroll,
  writeQueueScrollPosition,
  writeShareImportExpanded,
} from "@/pages/Upload/queueViewState"

describe("queueViewState", () => {
  beforeEach(() => sessionStorage.clear())

  it("stores scroll, accordion, share-row and page scroll per history key", () => {
    const key = queueViewKeyFor("abc")
    writeQueueScrollPosition(key, "download/ehentai", 120.4)
    writeQueueGroupOpen(key, "share_import", false)
    writeShareImportExpanded(key, "item-1", true)
    writeQueuePageScroll(key, 800.6)
    expect(readQueueViewState(key)).toEqual({
      scroll: { "download/ehentai": 120 },
      openGroups: { share_import: false },
      shareExpanded: { "item-1": true },
      pageScroll: 801,
    })
  })

  it("reads the older flat scroll-only shape", () => {
    const key = queueViewKeyFor("old")
    sessionStorage.setItem(key, JSON.stringify({ "download/ehentai": 42 }))
    expect(readQueueViewState(key)).toEqual({
      scroll: { "download/ehentai": 42 },
      openGroups: {},
      shareExpanded: {},
      pageScroll: 0,
    })
  })

  it("carries state across a replace navigation without overwriting an existing entry", () => {
    const from = queueViewKeyFor("a")
    const to = queueViewKeyFor("b")
    writeQueueGroupOpen(from, "share_import", false)
    migrateQueueViewState(from, to)
    expect(readQueueViewState(to).openGroups).toEqual({ share_import: false })

    writeQueueGroupOpen(to, "share_import", true)
    migrateQueueViewState(from, to)
    expect(readQueueViewState(to).openGroups).toEqual({ share_import: true })
  })
})
