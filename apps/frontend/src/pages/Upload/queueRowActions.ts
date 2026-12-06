import { useTranslation } from "react-i18next"

import {
  useConfirmOlderRevision,
  useDeferQueueItem,
  useDeleteQueueItem,
  useFetchQueueItemMetadata,
  useForceDownloadQueueItem,
  usePauseQueueItem,
  useReingestQueueItem,
  useStartQueueItem,
  useStopQueueItem,
  useUpdateQueueItem,
} from "@/api/hooks"
import type { DownloadQueueItem, PluginInfo } from "@/api/types"
import { toast } from "@/toast"

import type { RowAction } from "./RowActions"
import { LOCAL_UPLOAD_NAMESPACE } from "./shared"

/** States whose row can be ticked for a bulk start or delete. */
export const SELECTABLE_STATES: ReadonlySet<DownloadQueueItem["state"]> = new Set([
  "queued",
  "error",
  "cancelled",
  "paused",
])

/** Every action a download-queue row offers in its current state, and which two of them are its
 *  buttons. */
export function useQueueRowActions({
  item,
  metadataPlugin,
  selected,
  onToggleSelect,
}: {
  item: DownloadQueueItem
  metadataPlugin: PluginInfo | null
  selected: boolean
  onToggleSelect: () => void
}): { actions: RowAction[]; primary: string[] } {
  const { t } = useTranslation()
  const update = useUpdateQueueItem()
  const fetchMetadata = useFetchQueueItemMetadata()
  const start = useStartQueueItem()
  const forceStart = useForceDownloadQueueItem()
  const reingest = useReingestQueueItem()
  const stop = useStopQueueItem()
  const pause = usePauseQueueItem()
  const defer = useDeferQueueItem()
  const confirmOlder = useConfirmOlderRevision()
  const del = useDeleteQueueItem()

  const state = item.state
  const isLocalUpload = item.plugin_namespace === LOCAL_UPLOAD_NAMESPACE
  // A failed cataloguing attempt keeps the downloaded file: retrying then means re-ingesting those
  // bytes, not downloading the archive again.
  const needsReingest = item.error?.kind === "ingest_failed" && !!item.staged
  const sourceBlocked =
    item.error?.kind === "source_already_imported" || item.error?.kind === "source_download_in_progress"
  const actions: RowAction[] = []
  let primary: string[]

  if (state === "awaiting_revision_confirmation") {
    actions.push(
      {
        key: "download-anyway",
        group: "state",
        label: t("upload.downloadAnyway"),
        icon: "fa-download",
        disabled: confirmOlder.isPending,
        run: () => void confirmOlder.mutateAsync({ id: item.id, proceed: true }),
      },
      {
        key: "abandon",
        group: "state",
        label: t("upload.abandonDownload"),
        icon: "fa-ban",
        disabled: confirmOlder.isPending,
        run: () => void confirmOlder.mutateAsync({ id: item.id, proceed: false }),
      },
    )
    primary = ["download-anyway", "abandon"]
  } else if (isLocalUpload) {
    primary = ["delete"]
  } else if (state === "starting" || state === "waiting") {
    // Not transferring yet, so there is nothing to pause: the choices are to let the jobs behind
    // it go first, or to drop it (kept on the list as cancelled, restartable).
    actions.push(
      {
        key: "defer",
        group: "state",
        label: t("upload.defer"),
        icon: "fa-angles-down",
        disabled: state !== "waiting" || defer.isPending,
        run: () =>
          void defer
            .mutateAsync(item.id)
            .then(() => toast({ text: t("upload.deferred") ?? undefined, icon: "info" }))
            .catch(() => toast({ text: t("upload.deferTooLate") ?? undefined, icon: "warning" })),
      },
      {
        key: "cancel",
        group: "state",
        label: t("upload.cancelDownload"),
        icon: "fa-ban",
        disabled: stop.isPending,
        run: () => void stop.mutateAsync(item.id),
      },
    )
    primary = ["defer", "cancel"]
  } else if (state === "downloading") {
    actions.push(
      {
        key: "pause",
        group: "state",
        label: t("upload.pause"),
        icon: "fa-pause",
        disabled: pause.isPending,
        run: () => void pause.mutateAsync(item.id),
      },
      {
        key: "stop",
        group: "state",
        label: t("upload.stop"),
        icon: "fa-stop",
        disabled: stop.isPending,
        run: () => void stop.mutateAsync(item.id),
      },
    )
    primary = ["pause", "stop"]
  } else if (state === "done") {
    primary = ["metadata", "delete"]
  } else {
    if (state === "error" && sourceBlocked) {
      actions.push({
        key: "force",
        group: "state",
        label: t("upload.forceDownload"),
        icon: "fa-download",
        disabled: forceStart.isPending,
        run: () => void forceStart.mutateAsync(item.id),
      })
    }
    const failed = state === "error" || state === "cancelled"
    actions.push({
      key: "start",
      group: "state",
      label: needsReingest
        ? t("upload.reingest")
        : failed
          ? t("upload.retry")
          : state === "paused"
            ? t("upload.resume")
            : t("library.download"),
      icon: needsReingest ? "fa-file-import" : state === "paused" ? "fa-play" : failed ? "fa-redo" : "fa-download",
      disabled: needsReingest ? reingest.isPending : start.isPending,
      // `mutate`, not `mutateAsync`: a refused start is shown by the row itself (the hook
      // refetches the queue on error), so there is no rejection left to handle.
      run: () => (needsReingest ? reingest.mutate(item.id) : start.mutate(item.id)),
    })
    primary =
      state === "queued"
        ? ["start", "metadata"]
        : sourceBlocked && state === "error"
          ? ["force", "start"]
          : ["start", "delete"]
  }

  if (!isLocalUpload) {
    actions.push(
      {
        key: "metadata",
        group: "metadata",
        label: t("upload.fetchMetadata"),
        detail: metadataPlugin?.name,
        icon: fetchMetadata.isPending ? "fa-spinner fa-spin" : "fa-tags",
        disabled: !metadataPlugin || fetchMetadata.isPending,
        run: () => {
          if (metadataPlugin) fetchMetadata.mutate(item.id)
        },
      },
      {
        key: "auto-metadata",
        group: "metadata",
        label: t("upload.autoFetchMetadata"),
        icon: item.auto_fetch_metadata ? "fa-toggle-on" : "fa-toggle-off",
        disabled: state !== "queued",
        contextOnly: true,
        run: () => void update.mutateAsync({ id: item.id, auto_fetch_metadata: !item.auto_fetch_metadata }),
      },
    )
  }
  if (SELECTABLE_STATES.has(state)) {
    actions.push({
      key: "select",
      group: "selection",
      label: selected ? t("upload.unselectRow") : t("upload.selectRow"),
      icon: selected ? "fa-minus" : "fa-check",
      contextOnly: true,
      run: onToggleSelect,
    })
  }
  actions.push({
    key: "delete",
    group: "remove",
    label: state === "done" ? t("pluginOptions.remove") : t("common.delete"),
    icon: state === "done" ? "fa-eraser" : "fa-times",
    danger: state !== "done",
    disabled: del.isPending || state === "starting" || state === "waiting" || state === "downloading",
    run: () => void del.mutateAsync(item.id),
  })
  return { actions, primary }
}
