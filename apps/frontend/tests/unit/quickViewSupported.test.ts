import { describe, expect, it } from "vitest"

import type { PluginInfo } from "@/api/types"
import { quickViewSupported } from "@/pages/Upload/shared"

const plugin = (namespace: string, url_pattern: string, capabilities: string[] = []) =>
  ({ namespace, url_pattern, capabilities }) as unknown as PluginInfo

const plugins = [
  plugin("download/ehentai", "e-?hentai\\.org", ["quick_view"]),
  plugin("download/dlraw", "dl-?raw\\.[a-z]+/"),
]

describe("quickViewSupported", () => {
  it("follows the owning plugin's quick_view declaration", () => {
    expect(quickViewSupported(plugins, "https://e-hentai.org/g/1/abc/")).toBe(true)
    expect(quickViewSupported(plugins, "https://ww1.dlraw.tv/x/")).toBe(false)
    expect(quickViewSupported(plugins, "https://example.com/")).toBe(false)
  })

  it("adds https:// to a bare host, as the server does", () => {
    expect(quickViewSupported(plugins, "e-hentai.org/g/1/abc/")).toBe(true)
  })

  it("does not guess before the plugin list has loaded", () => {
    expect(quickViewSupported(undefined, "https://e-hentai.org/g/1/abc/")).toBeNull()
    expect(quickViewSupported(plugins, "  ")).toBe(false)
  })
})
