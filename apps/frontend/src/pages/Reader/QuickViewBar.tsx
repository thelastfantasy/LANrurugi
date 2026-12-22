import { useState } from "react"
import { useTranslation } from "react-i18next"

import { fetchJson } from "@/api/client"
import { useAddToQueue, usePlugins } from "@/api/hooks"
import { Button } from "@/components/common-ui/Form"
import { findPluginByDomain } from "@/pages/Upload/shared"
import { FONT_SIZE_XS } from "@/theme"
import { toast } from "@/toast"

/** 038: says the gallery on screen is not in the library, and queues it for a real download. */
export function QuickViewBar({ url, plugin }: { url: string; plugin: string }) {
  const { t } = useTranslation()
  const addToQueue = useAddToQueue()
  const metadataPlugins = usePlugins("metadata")
  const [queued, setQueued] = useState(false)

  async function save() {
    // Same defaults as a URL pasted on the upload page: fetch metadata when that site's metadata
    // plugin is switched on.
    const metadataNamespace = findPluginByDomain(metadataPlugins.data, url)?.namespace
    const autoFetch = metadataNamespace
      ? await fetchJson<{ enabled: boolean }>(`/plugins/settings?namespace=${encodeURIComponent(metadataNamespace)}`)
          .then((s) => s.enabled)
          .catch(() => false)
      : false
    try {
      await addToQueue.mutateAsync([{ url, plugin_namespace: plugin, auto_fetch_metadata: autoFetch }])
      setQueued(true)
      toast({ text: t("quickView.queued") ?? undefined, icon: "success" })
    } catch (e) {
      toast({ heading: t("quickView.queueFailed") ?? undefined, text: String(e), icon: "error" })
    }
  }

  return (
    <div className="quick-view-bar" style={{ fontSize: FONT_SIZE_XS, margin: "4px 0" }}>
      <i className="fa fa-eye" aria-hidden="true" /> {t("quickView.notInLibrary")}{" "}
      <Button disabled={queued || addToQueue.isPending} onClick={() => void save()}>
        {queued ? t("quickView.saved") : t("quickView.save")}
      </Button>
    </div>
  )
}
