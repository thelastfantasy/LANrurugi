import { describe, expect, it } from "vitest"

import i18n, { i18nReady } from "@/i18n"
import {
  isQueueError,
  queueErrorFromBody,
  queueErrorSummary,
  uploadFailureMessage,
} from "@/lib/queueErrorText"

await i18nReady

const t = i18n.t.bind(i18n)

describe("upload failure messages", () => {
  it("renders a corrupt archive as translated text, never the Rust Debug form", () => {
    const body = {
      queue_error: {
        kind: "downloaded_not_archive",
        detail: "libarchive error: Bad RAR file",
        page_excerpt: null,
      },
    }
    const text = uploadFailureMessage(body, "raw fallback", t)
    expect(text).toContain("libarchive error: Bad RAR file")
    expect(text).not.toContain("DownloadedNotArchive")
    expect(text).not.toContain("page_excerpt")
    expect(text).not.toBe("raw fallback")
  })

  it("falls back to the caller's text when the body carries no queue_error", () => {
    expect(uploadFailureMessage({ error: "nope" }, "nope", t)).toBe("nope")
    expect(uploadFailureMessage(null, "nope", t)).toBe("nope")
    expect(uploadFailureMessage("not an object", "nope", t)).toBe("nope")
  })

  it("summarizes other queue errors in plain text", () => {
    expect(queueErrorSummary({ kind: "internal" }, t)).not.toBe("")
    expect(queueErrorSummary({ kind: "write_failed", path: "/tmp/x" }, t)).not.toMatch(/\{/)
    expect(
      queueErrorFromBody({
        queue_error: { kind: "write_failed", path: "/tmp/x" },
      }),
    ).toEqual({ kind: "write_failed", path: "/tmp/x" })
    expect(isQueueError({ kind: "internal" })).toBe(true)
    expect(isQueueError({ error: "internal" })).toBe(false)
  })
})
