import { useTranslation } from "react-i18next"

import { ApiError } from "@/api/client"
import type { QueueMove } from "@/api/hooks"
import {
  useConfirmOlderRevision,
  useDeleteQueueItem,
  useFetchQueueItemMetadata,
  useForceDownloadQueueItem,
  usePauseQueueItem,
  usePickMoreHandoffItems,
  useReingestQueueItem,
  useReorderQueueItems,
  useStartQueueItem,
  useStopQueueItem,
  useUpdateQueueItem,
} from "@/api/hooks"
import type { DownloadQueueItem, PluginInfo } from "@/api/types"
import { uploadFailureMessage } from "@/lib/queueErrorText"
import { toast } from "@/toast"

import type { RowAction } from "./RowActions"
import { useSelectionDialog } from "./SelectionModal/selectionStore"
import { LOCAL_UPLOAD_NAMESPACE } from "./shared"

/** States whose row can be ticked for a bulk start or delete. */
export const SELECTABLE_STATES: ReadonlySet<DownloadQueueItem["state"]> = new Set([
  "queued",
  "error",
  "cancelled",
  "paused",
])

/** Whether a row can be moved: a running or finished row has no place in line left to change. */
export function isMovable(item: DownloadQueueItem): boolean {
  return item.plugin_namespace !== LOCAL_UPLOAD_NAMESPACE && item.state !== "downloading" && item.state !== "done"
}

/** The nearest movable rows shown above and below this one in its group, for the move actions —
 *  stepping past a finished row would change nothing about the download order. */
export interface QueueNeighbours {
  prev?: string
  next?: string
  /** The ticked rows of this row's group, in queue order — the bulk moves act on these. */
  selectedInGroup: string[]
}

/** Every action a download-queue row offers in its current state, and which two of them are its
 *  buttons. */
export function useQueueRowActions({
  item,
  metadataPlugin,
  selected,
  onToggleSelect,
  neighbours,
}: {
  item: DownloadQueueItem
  metadataPlugin: PluginInfo | null
  selected: boolean
  onToggleSelect: () => void
  neighbours: QueueNeighbours
}): { actions: RowAction[]; primary: string[] } {
  const { t } = useTranslation()
  const update = useUpdateQueueItem()
  const fetchMetadata = useFetchQueueItemMetadata()
  const start = useStartQueueItem()
  const forceStart = useForceDownloadQueueItem()
  const reingest = useReingestQueueItem()
  const stop = useStopQueueItem()
  const pause = usePauseQueueItem()
  const reorder = useReorderQueueItems()
  const confirmOlder = useConfirmOlderRevision()
  const del = useDeleteQueueItem()
  const openSelection = useSelectionDialog((s) => s.open)
  const expectSelection = useSelectionDialog((s) => s.expect)
  const pickMore = usePickMoreHandoffItems()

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
  } else if (state === "awaiting_selection") {
    actions.push({
      key: "choose",
      group: "state",
      label: t("handoff.chooseItems"),
      icon: "fa-list-check",
      run: () => openSelection(item.id),
    })
    // A group head asked again: back to handed off, its group as it was.
    const head = !!item.upload_folder && !item.handoff
    if (head) {
      actions.push({
        key: "cancel-more",
        group: "state",
        label: t("handoff.cancelMore"),
        icon: "fa-ban",
        disabled: pickMore.isPending,
        run: () =>
          void pickMore
            .mutateAsync({ id: item.id, cancel: true })
            .catch((e: unknown) => toast({ text: String(e), icon: "error" })),
      })
    }
    primary = head ? ["choose", "cancel-more"] : ["choose", "delete"]
  } else if (state === "handed_off") {
    // Asks this row again on the options it was handed off from; what is chosen joins its group,
    // and what is already held or queued starts unticked.
    actions.push({
      key: "add-more",
      group: "state",
      label: t("handoff.addMore"),
      icon: "fa-plus",
      disabled: pickMore.isPending,
      run: () =>
        void pickMore
          .mutateAsync({ id: item.id })
          .then((r) => expectSelection(r.id))
          .catch((e: unknown) =>
            toast({
              heading: t("handoff.addMore") ?? undefined,
              // The plugin's reason when the page had to be read again and could not be.
              text: e instanceof ApiError ? uploadFailureMessage(e.body, e.message, t) : String(e),
              icon: "error",
            }),
          ),
    })
    primary = ["add-more", "delete"]
  } else if (isLocalUpload) {
    primary = ["delete"]
  } else if (state === "starting" || state === "waiting") {
    // Not transferring yet, so there is nothing to pause: the choices are to let the jobs behind
    // it go first, or to drop it (kept on the list as cancelled, restartable).
    actions.push(
      {
        key: "cancel",
        group: "state",
        label: t("upload.cancelDownload"),
        icon: "fa-ban",
        disabled: stop.isPending,
        run: () => void stop.mutateAsync(item.id),
      },
    )
    // "Move to bottom" keeps the button the old "defer" had: for a waiting row it is the same thing.
    primary = state === "waiting" ? ["move-bottom", "cancel"] : ["cancel"]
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

  if (isMovable(item)) {
    const move = (m: QueueMove) =>
      reorder
        .mutateAsync({ ids: [item.id], move: m })
        .catch(() => toast({ text: t("upload.moveFailed") ?? undefined, icon: "warning" }))
    const { prev, next, selectedInGroup } = neighbours
    actions.push(
      {
        key: "move-top",
        group: "order",
        label: t("upload.moveToTop"),
        icon: "fa-angles-up",
        disabled: !prev || reorder.isPending,
        contextOnly: true,
        run: () => void move({ to: "top" }),
      },
      {
        key: "move-up",
        group: "order",
        label: t("upload.moveUp"),
        icon: "fa-angle-up",
        disabled: !prev || reorder.isPending,
        contextOnly: true,
        run: () => void (prev && move({ to: "before", anchor: prev })),
      },
      {
        key: "move-down",
        group: "order",
        label: t("upload.moveDown"),
        icon: "fa-angle-down",
        disabled: !next || reorder.isPending,
        contextOnly: true,
        run: () => void (next && move({ to: "after", anchor: next })),
      },
      {
        key: "move-bottom",
        group: "order",
        label: t("upload.moveToBottom"),
        icon: "fa-angles-down",
        disabled: !next || reorder.isPending,
        contextOnly: true,
        run: () => void move({ to: "bottom" }),
      },
    )
    if (selected && selectedInGroup.length > 1) {
      const moveSelection = (to: "top" | "bottom") =>
        void reorder
          .mutateAsync({ ids: selectedInGroup, move: { to } })
          .catch(() => toast({ text: t("upload.moveFailed") ?? undefined, icon: "warning" }))
      actions.push(
        {
          key: "move-selection-top",
          group: "order",
          label: t("upload.moveSelectionToTop", { n: selectedInGroup.length }),
          icon: "fa-angles-up",
          disabled: reorder.isPending,
          contextOnly: true,
          run: () => moveSelection("top"),
        },
        {
          key: "move-selection-bottom",
          group: "order",
          label: t("upload.moveSelectionToBottom", { n: selectedInGroup.length }),
          icon: "fa-angles-down",
          disabled: reorder.isPending,
          contextOnly: true,
          run: () => moveSelection("bottom"),
        },
      )
    }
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
