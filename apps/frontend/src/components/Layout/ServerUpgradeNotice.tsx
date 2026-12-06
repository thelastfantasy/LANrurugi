import { useQuery } from "@tanstack/react-query"
import { useEffect, useRef } from "react"
import { useTranslation } from "react-i18next"

import { fetchJson } from "@/api/client"
import type { ServerInfo } from "@/api/types"
import { toast } from "@/toast"

/** How often an open tab asks whether the server it loaded from is still the same build. */
const POLL_MS = 5 * 60 * 1000

/**
 * A tab opened before the server was upgraded keeps running the old build's code, and the parts it
 * loads afterwards come from the new one; the two together left the reader waiting on pages it never
 * requested (reported 2026-12-06). When the server's build changes under an open tab, this offers a
 * reload. Mounted outside every route, so the reader is covered too.
 */
export function ServerUpgradeNotice() {
  const { t } = useTranslation()
  const loadedFrom = useRef<string | null>(null)
  const info = useQuery({
    queryKey: ["info"],
    queryFn: () => fetchJson<ServerInfo>("/info"),
    refetchInterval: POLL_MS,
  })
  const build = info.data ? `${info.data.version}+${info.data.version_name}` : null

  useEffect(() => {
    if (!build) return
    if (loadedFrom.current === null) {
      loadedFrom.current = build
      return
    }
    if (build === loadedFrom.current) return
    toast({
      toastId: "server-upgraded",
      heading: t("components.layout.serverUpgraded", { version: info.data?.version }),
      text: t("components.layout.serverUpgradedHint"),
      icon: "info",
      hideAfter: false,
      closeOnClick: false,
      action: { label: t("components.layout.reloadNow"), onClick: () => window.location.reload() },
    })
  }, [build, info.data?.version, t])

  return null
}
