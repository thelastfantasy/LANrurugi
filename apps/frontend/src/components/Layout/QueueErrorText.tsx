import { useTranslation } from "react-i18next"
import { useNavigate } from "react-router-dom"

import { usePlugins } from "@/api/hooks"
import type { QueueError } from "@/api/types"
import { Link } from "@/components/common-ui/Link"
import { formatBytes } from "@/lib/formatBytes"
import { routes } from "@/lib/routes"

/** Link to the plugin whose settings fix this error. For `login` that is the plugin its
 * `login_from` declares, matched by declared name (the list is priority-ordered, so the first
 * match is the one the host would run). */
function PluginSettingsLink({ plugin, target }: { plugin: string; target: "self" | "login" }) {
  const { t } = useTranslation()
  const plugins = usePlugins()
  const loginFrom = plugins.data?.find((p) => p.namespace === plugin)?.login_from
  const namespace =
    target === "login"
      ? plugins.data?.find((p) => p.type === "login" && p.declared_namespace === loginFrom)?.namespace
      : plugin
  if (!namespace) return null
  return (
    <>
      {" "}
      <Link to={routes.pluginSettings(namespace)}>{t("components.layout.openPluginSettings")}</Link>
    </>
  )
}

/** Renders a structured `QueueError` as translated text, mapping `.kind` to an i18n key. A
 * `plugin_reported` error's `error_code` is itself the i18n key (see `plugin-sdk.ts`'s `PluginError`). */
export function QueueErrorText({ error }: { error: QueueError }) {
  const { t } = useTranslation()
  const navigate = useNavigate()

  switch (error.kind) {
    case "plugin_reported":
      return (
        <span>
          {t(error.error_code, error.data)}
          {error.settings && <PluginSettingsLink plugin={error.plugin} target={error.settings} />}
        </span>
      )
    case "plugin_execution_failed":
      return <span>{t("components.layout.pluginPluginFailedToRun", { plugin: error.plugin })}</span>
    case "malformed_plugin_response":
      return <span>{t("components.layout.pluginPluginReturnedAnUnrecognized", { plugin: error.plugin })}</span>
    case "empty_plugin_result":
      return <span>{t("components.layout.pluginPluginReturnedNothingUsable", { plugin: error.plugin })}</span>
    case "invalid_url":
      return <span>{t("components.layout.invalidUrlUrl", { url: error.url })}</span>
    case "invalid_http_method":
      return <span>{t("components.layout.invalidHttpMethodMethod", { method: error.method })}</span>
    case "http_request_failed":
      return <span>{t("components.layout.requestFailedUrl", { url: error.url })}</span>
    case "http_status":
      return (
        <span>{t("components.layout.serverRespondedWithStatusStatus", { url: error.url, status: error.status })}</span>
      )
    case "truncated_download":
      return (
        <span>
          {t("components.layout.truncatedDownloadExpectedBytes", {
            expected: error.expected,
            got: error.got,
          })}
        </span>
      )
    case "copy_length_mismatch":
      return (
        <span title={error.path}>
          {t("components.layout.copyLengthMismatch", {
            expected: error.expected,
            copied: error.copied,
          })}
        </span>
      )
    case "durability_failed":
      return <span title={error.path}>{t("components.layout.durabilityFailed", { error: error.os_error })}</span>
    case "staged_content_corrupted":
      return (
        <span title={`${error.path}\n${error.expected_blake3} ≠ ${error.actual_blake3}`}>
          {t("components.layout.stagedContentCorrupted")}
        </span>
      )
    case "verify_readback_mismatch":
      return (
        <span title={error.path}>
          {t("components.layout.verifyReadbackMismatch", { offset: error.offset, len: error.len })}
        </span>
      )
    case "no_plugin_for_url":
      return <span>{t("handoff.errorNoPlugin", { url: error.url })}</span>
    case "handoff_too_deep":
      return <span>{t("handoff.errorTooDeep", { plugin: error.plugin })}</span>
    case "handoff_item_gone":
      return <span>{t("handoff.errorItemGone", { item: error.item })}</span>
    case "handoff_source_unusable":
      return <span>{t("handoff.errorSourceUnusable", { source: error.source })}</span>
    case "archive_password_required":
      return <span>{t("handoff.errorPasswordRequired")}</span>
    case "archive_password_wrong":
      return <span>{t("handoff.errorPasswordWrong")}</span>
    case "unpack_failed":
      return <span>{t("handoff.errorUnpackFailed", { detail: error.detail })}</span>
    case "unpack_no_images":
      return <span>{t("handoff.errorUnpackNoImages")}</span>
    case "unpack_no_space":
      return (
        <span>
          {t("handoff.errorUnpackNoSpace", {
            needed: formatBytes(error.needed),
            available: formatBytes(error.available),
          })}
        </span>
      )
    case "unpack_tool_missing":
      return <span>{t("handoff.errorUnpackToolMissing")}</span>
    case "downloaded_not_archive":
      // The page's own words are what explain it (a "still being prepared" notice, a login wall).
      return (
        <span title={error.detail}>
          {error.page_excerpt
            ? t("components.layout.downloadedWebPage", { excerpt: error.page_excerpt })
            : t("components.layout.downloadedNotArchive", { detail: error.detail })}
        </span>
      )
    case "egress_unavailable":
      return (
        <span>{t("components.layout.egressInterfaceUnavailable", { interface: error.interface })}</span>
      )
    case "write_failed":
      return <span>{t("components.layout.failedToWriteTheDownloaded")}</span>
    case "bundle_failed":
      return <span>{t("components.layout.failedToBundleDownloadedPages")}</span>
    case "duplicate_archive":
      return (
        <span>
          {t(
            error.reason === "content_hash"
              ? "A matching archive already exists"
              : "An archive with this filename already exists",
          )}{" "}
          <Link to={routes.reader(error.existing_id)}>
            {error.existing_id}
          </Link>
        </span>
      )
    case "duplicate_filename":
      return (
        <span>
          {t("components.layout.theFilenameFilenameIsAlready", { filename: error.filename })}{" "}
          <Link to={routes.reader(error.existing_id)}>
            {error.existing_id}
          </Link>
        </span>
      )
    case "duplicate_filename_cleaned":
      return <span>{t("components.layout.expiredPleaseDownloadAgain")}</span>
    case "internal":
      return <span>{t("components.layout.anInternalErrorOccurred")}</span>
    case "stale_after_restart":
      return <span>{t("components.layout.downloadWasInterruptedByA")}</span>
    case "share_import": {
      // `not_enough_disk:<needed>:<available>` is this instance's own refusal (#280).
      const disk = /^not_enough_disk:(\d+):(\d+)$/.exec(error.reason)
      if (disk)
        return (
          <span>
            {t("share.importRow.notEnoughDisk", {
              needed: formatBytes(Number(disk[1])),
              available: formatBytes(Number(disk[2])),
            })}
          </span>
        )
      // A sharer's refusal has a translated message; anything else is shown as reported.
      return <span>{t(`share.refusal.${error.reason}`, { defaultValue: error.reason })}</span>
    }
    case "superseded_by_newer_revision":
      return (
        <span>
          {t("components.layout.aNewerRevisionIsAlreadyInLibrary")}{" "}
          <Link to={routes.reader(error.archive_id)}>
            {error.archive_id}
          </Link>
        </span>
      )
    case "ingest_failed":
      return (
        <span>
          {t("components.layout.ingestFailed")}{" "}
          <span style={{ opacity: 0.75 }}>{error.reason}</span>
        </span>
      )
    case "source_download_in_progress":
      return <span>{t("components.layout.thisSourceIsAlreadyDownloading")}</span>
    case "source_already_imported":
      return (
        <span>
          {t("components.layout.thisSourceWasAlreadyImported")}{" "}
          <Link to={routes.reader(error.existing_id)}>
            {error.existing_id}
          </Link>
        </span>
      )
    case "already_patched":
      return (
        <span style={{ color: "#c79121" }}>
          {t("components.layout.alreadyPatchedTheUnique", {
            filename: error.filename,
          })}{" "}
          <a
            href={routes.reader(error.existing_id)}
            onClick={(e) => {
              e.preventDefault()
              navigate(routes.reader(error.existing_id))
            }}
            style={{ color: "inherit" }}
          >
            {error.existing_id}
          </a>
        </span>
      )
  }
}
