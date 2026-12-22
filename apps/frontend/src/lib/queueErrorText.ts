import type { TFunction } from "i18next"

import type { QueueError } from "@/api/types"
import { formatBytes } from "@/lib/formatBytes"

/** Narrows a decoded JSON body to a `QueueError` well enough to trust its `kind` discriminator. */
export function isQueueError(value: unknown): value is QueueError {
  return (
    typeof value === "object" &&
    value !== null &&
    typeof (value as { kind?: unknown }).kind === "string"
  )
}

/** Pulls the server's structured `queue_error` out of an upload error body. */
export function queueErrorFromBody(body: unknown): QueueError | null {
  if (typeof body !== "object" || body === null) return null
  const raw = (body as { queue_error?: unknown }).queue_error
  return isQueueError(raw) ? raw : null
}

/** Localized message for a failed upload: the structured queue error when the server sent one,
 * otherwise the caller's fallback text. */
export function uploadFailureMessage(body: unknown, fallback: string, t: TFunction): string {
  const queueError = queueErrorFromBody(body)
  if (!queueError) return fallback
  if (queueError.kind === "downloaded_not_archive") {
    return String(t("upload.notAValidArchive", { detail: queueError.detail }))
  }
  return queueErrorSummary(queueError, t)
}

/** Plain-text counterpart of `QueueErrorText` for places that need a string (toasts, upload dock
 * rows) rather than a React node. Mirrors its `kind` switch and translation keys. */
export function queueErrorSummary(error: QueueError, t: TFunction): string {
  switch (error.kind) {
    case "plugin_reported":
      return String(t(error.error_code, { ...error.data }))
    case "plugin_execution_failed":
      return String(t("components.layout.pluginPluginFailedToRun", { plugin: error.plugin }))
    case "malformed_plugin_response":
      return String(
        t("components.layout.pluginPluginReturnedAnUnrecognized", { plugin: error.plugin }),
      )
    case "empty_plugin_result":
      return String(
        t("components.layout.pluginPluginReturnedNothingUsable", { plugin: error.plugin }),
      )
    case "invalid_url":
      return String(t("components.layout.invalidUrlUrl", { url: error.url }))
    case "invalid_http_method":
      return String(t("components.layout.invalidHttpMethodMethod", { method: error.method }))
    case "http_request_failed":
      return String(t("components.layout.requestFailedUrl", { url: error.url }))
    case "http_status":
      return String(
        t("components.layout.serverRespondedWithStatusStatus", {
          url: error.url,
          status: error.status,
        }),
      )
    case "truncated_download":
      return String(
        t("components.layout.truncatedDownloadExpectedBytes", {
          expected: error.expected,
          got: error.got,
        }),
      )
    case "copy_length_mismatch":
      return String(
        t("components.layout.copyLengthMismatch", {
          expected: error.expected,
          copied: error.copied,
        }),
      )
    case "durability_failed":
      return String(t("components.layout.durabilityFailed", { error: error.os_error }))
    case "staged_content_corrupted":
      return String(t("components.layout.stagedContentCorrupted"))
    case "verify_readback_mismatch":
      return String(
        t("components.layout.verifyReadbackMismatch", { offset: error.offset, len: error.len }),
      )
    case "no_plugin_for_url":
      return String(t("handoff.errorNoPlugin", { url: error.url }))
    case "handoff_too_deep":
      return String(t("handoff.errorTooDeep", { plugin: error.plugin }))
    case "handoff_item_gone":
      return String(t("handoff.errorItemGone", { item: error.item }))
    case "handoff_source_unusable":
      return String(t("handoff.errorSourceUnusable", { source: error.source }))
    case "archive_password_required":
      return String(t("handoff.errorPasswordRequired"))
    case "archive_password_wrong":
      return String(t("handoff.errorPasswordWrong"))
    case "unpack_failed":
      return String(t("handoff.errorUnpackFailed", { detail: error.detail }))
    case "unpack_no_images":
      return String(t("handoff.errorUnpackNoImages"))
    case "unpack_no_space":
      return String(
        t("handoff.errorUnpackNoSpace", {
          needed: formatBytes(error.needed),
          available: formatBytes(error.available),
        }),
      )
    case "unpack_tool_missing":
      return String(t("handoff.errorUnpackToolMissing"))
    case "downloaded_not_archive":
      return String(
        error.page_excerpt
          ? t("components.layout.downloadedWebPage", { excerpt: error.page_excerpt })
          : t("components.layout.downloadedNotArchive", { detail: error.detail }),
      )
    case "egress_unavailable":
      return String(
        t("components.layout.egressInterfaceUnavailable", { interface: error.interface }),
      )
    case "write_failed":
      return String(t("components.layout.failedToWriteTheDownloaded"))
    case "bundle_failed":
      return String(t("components.layout.failedToBundleDownloadedPages"))
    case "duplicate_archive":
      return String(
        t(
          error.reason === "content_hash"
            ? "A matching archive already exists"
            : "An archive with this filename already exists",
        ),
      )
    case "duplicate_filename":
      return String(
        t("components.layout.theFilenameFilenameIsAlready", { filename: error.filename }),
      )
    case "duplicate_filename_cleaned":
      return String(t("components.layout.expiredPleaseDownloadAgain"))
    case "internal":
      return String(t("components.layout.anInternalErrorOccurred"))
    case "stale_after_restart":
      return String(t("components.layout.downloadWasInterruptedByA"))
    case "share_import": {
      const disk = /^not_enough_disk:(\d+):(\d+)$/.exec(error.reason)
      if (disk)
        return String(
          t("share.importRow.notEnoughDisk", {
            needed: formatBytes(Number(disk[1])),
            available: formatBytes(Number(disk[2])),
          }),
        )
      return String(t(`share.refusal.${error.reason}`, { defaultValue: error.reason }))
    }
    case "superseded_by_newer_revision":
      return String(t("components.layout.aNewerRevisionIsAlreadyInLibrary"))
    case "ingest_failed":
      return `${String(t("components.layout.ingestFailed"))} ${error.reason}`
    case "source_download_in_progress":
      return String(t("components.layout.thisSourceIsAlreadyDownloading"))
    case "source_already_imported":
      return String(t("components.layout.thisSourceWasAlreadyImported"))
    case "already_patched":
      return String(
        t("components.layout.alreadyPatchedTheUnique", { filename: error.filename }),
      )
  }
}
