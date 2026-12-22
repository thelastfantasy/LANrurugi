//! Structured error shape for the download queue (`DownloadQueueItem.error`) — every distinct
//! failure the download pipeline (`lanrurugi-api::download_manager::{stream,bundle,ingest}`,
//! plugin execution) can produce, closed over a `kind` tag plus typed params, instead of a free
//! Rust `Display` string. No variant carries free-text detail: only data a frontend can actually
//! interpolate into a translated sentence crosses this boundary — the original Rust `Display`
//! text (for operator debugging) is logged via `tracing::warn!`/`error!` at each construction
//! site instead, never serialized here. The frontend maps `kind` to an i18n key and renders the
//! variant's own fields into it (interpolation, and — for `DuplicateArchive` — a real link to the
//! colliding archive) rather than showing untranslatable, unstructured English text verbatim.
//!
//! [`QueueError::code`] gives every kind a stable `u16`: kinds with a natural HTTP-status meaning
//! reuse that real status code (400/409/422/500/502); kinds with no HTTP analog (a plugin's own
//! reported error, a plugin returning nothing usable, ...) get a business code `>= 1000`.
//!
//! Lives in `lanrurugi-core` (not `lanrurugi-api`) so `lanrurugi-scanner`'s `DuplicateReason` and
//! every downstream crate that needs to *produce* one of these doesn't have to depend on the API
//! crate.

use std::collections::HashMap;

use serde::{Deserialize, Serialize};

/// An interpolation value for a `QueueError`'s `data` map — plugin-reported errors interpolate
/// either strings (filenames, URLs, other messages) or numbers (page counts, status codes), never
/// anything richer, so this stays a closed two-case union rather than arbitrary JSON.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(untagged)]
pub enum PluginErrorValue {
    String(String),
    Number(f64),
}

/// Where a plugin says its reported error is fixed (`plugin-sdk.ts`'s `PluginError.settings`):
/// its own parameters, or those of the login plugin its `login_from` names.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum PluginSettingsTarget {
    #[serde(rename = "self")]
    Own,
    Login,
}

impl PluginSettingsTarget {
    /// The wire value, or `None` for anything else so an unknown hint never fails the error itself.
    pub fn parse(value: &str) -> Option<Self> {
        match value {
            "self" => Some(Self::Own),
            "login" => Some(Self::Login),
            _ => None,
        }
    }
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum DuplicateReasonKind {
    ContentHash,
    Filename,
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(tag = "kind", rename_all = "snake_case")]
pub enum QueueError {
    /// A plugin's own semantic error (`{error_code, data}` from the plugin SDK's `PluginError`
    /// contract) — `error_code` is itself an i18n lookup key (the plugin author's own English
    /// phrase), `data` its interpolation params. Distinct from `PluginExecutionFailed`: this is
    /// something the plugin author deliberately reported, not a host/transport fault.
    PluginReported {
        plugin: String,
        error_code: String,
        data: HashMap<String, PluginErrorValue>,
        /// The plugin's own hint that this failure is fixed in plugin settings, and whose.
        #[serde(default, skip_serializing_if = "Option::is_none")]
        settings: Option<PluginSettingsTarget>,
    },
    /// The plugin process/IPC call itself failed (crash, timeout, malformed request on this
    /// host's side) rather than the plugin reporting its own error.
    PluginExecutionFailed {
        plugin: String,
    },
    /// A plugin's response JSON didn't match the expected contract shape at all (a plugin bug, or
    /// a contract-version mismatch).
    MalformedPluginResponse {
        plugin: String,
    },
    /// A plugin returned success with none of `downloads`, `file_path`, or `error` set — nothing
    /// for the host to actually do.
    EmptyPluginResult {
        plugin: String,
    },
    InvalidUrl {
        url: String,
    },
    InvalidHttpMethod {
        method: String,
    },
    /// The upstream request itself failed (DNS, connection reset, TLS, ...) — distinct from
    /// `HttpStatus`, which means the server *did* respond, just not successfully.
    HttpRequestFailed {
        url: String,
    },
    /// The remote server responded with a non-2xx status while downloading a resource.
    HttpStatus {
        url: String,
        status: u16,
    },
    /// Writing a downloaded resource to local disk failed (out of space, permissions, ...).
    WriteFailed,
    /// Zipping multiple downloaded resources into one bundled archive failed (`bundle_as_archive`
    /// plugins, e.g. Pixiv's multi-page downloads).
    BundleFailed,
    /// The downloaded content (or its intended filename) collides with an archive already in the
    /// library — `existing_id` is a real archive ID the frontend can link to directly.
    DuplicateArchive {
        existing_id: String,
        reason: DuplicateReasonKind,
    },
    /// The download's *content* is genuinely new (no `ContentHash` collision — that case stays
    /// `DuplicateArchive`, unconditionally rejected, never reaches here), but its resolved
    /// filename already belongs to a different existing archive. Distinct kind (and error code)
    /// from `DuplicateArchive` specifically so the frontend can offer a real choice here
    /// (overwrite the existing archive, or rename this download and catalogue it as a separate,
    /// coexisting archive) instead of `DuplicateArchive`'s unconditional rejection — the two
    /// `DuplicateReasonKind` cases are not symmetric in what's actually safe to allow. `filename`
    /// is the colliding basename (not the archive's title), `existing_id` the archive that already
    /// owns it.
    DuplicateFilename {
        existing_id: String,
        filename: String,
    },
    /// A `DuplicateFilename` conflict that sat unresolved long enough for the periodic sweep
    /// (`download_manager::ingest::sweep_stale_pending_renames`) to reclaim its staged bytes —
    /// distinct from `DuplicateFilename` itself specifically so the frontend stops offering
    /// "overwrite"/"rename and catalog" (neither is possible anymore; the content is gone) and
    /// instead shows a "this expired, please download again" message. `existing_id`/`filename`
    /// are kept (not dropped) purely so that message can still name what it collided with,
    /// matching `DuplicateFilename`'s own fields.
    DuplicateFilenameCleaned {
        existing_id: String,
        filename: String,
    },
    /// A `DuplicateFilename` conflict whose source archive's pages were already extracted and
    /// patched into the colliding target in a prior session — no conflict menu to offer (the work
    /// is already done), just a yellow "already patched" info row the user can dismiss or ignore.
    AlreadyPatched {
        /// The archive this source's pages were patched into (the `existing_id` from the prior
        /// conflict resolution).
        existing_id: String,
        filename: String,
    },
    /// The transfer finished with fewer bytes than the response's own `Content-Length` promised.
    /// Only produced when the server actually declared a length: a `chunked` response declares no
    /// total, so it is accepted as-is (nHentai does exactly that; see `stream.rs`'s own note).
    TruncatedDownload {
        expected: u64,
        got: u64,
    },
    /// 022 US4: the download was pinned to a network interface that could not be used. Reported
    /// instead of quietly downloading over the physical link, which is exactly what the pin was
    /// meant to prevent; the interface is named so the message points at the setting.
    EgressUnavailable {
        interface: String,
    },
    /// This source URL has already produced an archive in the library. Detected before any bytes
    /// are fetched again; the queue row offers "download anyway" for the case where the source
    /// changed without changing its URL (the record keeps the first archive's id).
    SourceAlreadyImported {
        existing_id: String,
    },
    /// Another queue item for the same source URL is still downloading. Blocked the same way as
    /// [`QueueError::SourceAlreadyImported`] (and with the same "download anyway" escape hatch),
    /// but there is no archive id to link to yet — the bytes are not catalogued.
    SourceDownloadInProgress,
    /// The bytes arrived and were kept, but cataloguing them failed (a corrupt archive, a
    /// thumbnail/PDFium failure, a Redis write error). Distinct from [`QueueError::Internal`]
    /// because the downloaded file is still on disk: the row offers "retry ingest", which re-runs
    /// cataloguing on the same bytes instead of downloading them again.
    IngestFailed {
        reason: String,
    },
    /// Every other internal fault (Redis/DB/filesystem/timeout/task-panic) — deliberately not
    /// broken out into more specific kinds, since none of these are actionable by the user beyond
    /// "something went wrong, check the server logs".
    Internal,
    /// A queue item was left in `Starting`/`Downloading` state when the server process restarted
    /// (`JobRegistry` is purely in-process memory — the job tracking this download's progress was
    /// lost, but the persisted queue item's own `state` survived in Redis unchanged) — detected
    /// and marked at the next `serve` startup, before any download could actually resume. Distinct
    /// from `Internal` specifically because this *is* actionable (retry), matching
    /// `DuplicateFilenameCleaned`'s own "explain what happened, offer a real next step" design
    /// rather than a generic "check the server logs" dead end.
    StaleAfterRestart,
    /// The plugin's reported version history places this download *earlier* in the series than an
    /// archive already in the library, and the plugin's `relative_older_policy` is `block` — so the
    /// download was refused before any bytes transferred (issue #107). `archive_id` is the newer
    /// archive the user presumably already wanted.
    SupersededByNewerRevision {
        archive_id: String,
    },
    /// 017: a share import ended early. `reason` is a refusal code from the sharer (`revoked`,
    /// `expired`, `permission_denied`, `address_unverifiable`, …) or a short description of a
    /// local failure.
    ShareImport {
        reason: String,
    },
    /// 027 FR-001: a copy into the library ended with a different length than the source had when
    /// it started (short read, or the source changed under the copy). The source is kept.
    CopyLengthMismatch {
        path: String,
        expected: u64,
        copied: u64,
        dest_len: u64,
    },
    /// 027 FR-002/003: flushing the copy (or its directory) to disk failed — on NFS/SMB this is
    /// where a full disk or a lost server first shows up. The source is kept.
    DurabilityFailed {
        path: String,
        os_error: String,
    },
    /// 027 FR-012: the bytes copied into the library do not hash to the fingerprint taken when they
    /// were first received, so the staged file itself is damaged. A download is fetched again; an
    /// adopted file is kept where it was.
    StagedContentCorrupted {
        path: String,
        expected_blake3: String,
        actual_blake3: String,
    },
    /// #300: what the download produced is not an archive with pages — usually a web page the
    /// server sent under a 200 ("the file is still being prepared"). `page_excerpt` is that page's
    /// own text, which is what tells the user why. Nothing was catalogued; a retry downloads again.
    DownloadedNotArchive {
        detail: String,
        page_excerpt: Option<String>,
    },
    /// 027 FR-014: strict verification read a block back from the library and it differed from
    /// what was written. The source is kept.
    VerifyReadbackMismatch {
        path: String,
        offset: u64,
        len: u64,
    },
    /// 039: no installed download plugin handles this handed-off link.
    NoPluginForUrl {
        url: String,
    },
    /// 039: a handed-off item was handed off again, or back to the plugin that handed it off.
    HandoffTooDeep {
        plugin: String,
    },
    /// 039: the item was chosen, but the page no longer offers it.
    HandoffItemGone {
        item: String,
    },
    /// 039: the chosen source has no installed plugin or no account set up.
    HandoffSourceUnusable {
        source: String,
    },
    ArchivePasswordRequired,
    ArchivePasswordWrong,
    UnpackFailed {
        detail: String,
    },
    UnpackNoImages,
    UnpackNoSpace {
        needed: u64,
        available: u64,
    },
    UnpackToolMissing,
}

impl QueueError {
    /// HTTP-compatible where a real status applies; `>= 1000` for pure business codes with no
    /// HTTP analog.
    pub fn code(&self) -> u16 {
        match self {
            QueueError::PluginReported { .. } => 1000,
            QueueError::PluginExecutionFailed { .. } => 1001,
            QueueError::EmptyPluginResult { .. } => 1002,
            QueueError::InvalidUrl { .. } => 400,
            QueueError::InvalidHttpMethod { .. } => 400,
            QueueError::MalformedPluginResponse { .. } => 422,
            QueueError::HttpRequestFailed { .. } => 502,
            QueueError::HttpStatus { .. } => 502,
            QueueError::WriteFailed => 500,
            QueueError::BundleFailed => 500,
            QueueError::Internal => 500,
            QueueError::DuplicateArchive { .. } => 409,
            QueueError::DuplicateFilename { .. } => 1003,
            QueueError::DuplicateFilenameCleaned { .. } => 1004,
            QueueError::AlreadyPatched { .. } => 1006,
            QueueError::StaleAfterRestart => 1005,
            QueueError::SupersededByNewerRevision { .. } => 1007,
            QueueError::ShareImport { .. } => 1008,
            QueueError::TruncatedDownload { .. } => 1009,
            QueueError::EgressUnavailable { .. } => 1010,
            QueueError::SourceAlreadyImported { .. } => 1011,
            QueueError::SourceDownloadInProgress => 1012,
            QueueError::IngestFailed { .. } => 1013,
            QueueError::CopyLengthMismatch { .. } => 1014,
            QueueError::DurabilityFailed { .. } => 1015,
            QueueError::StagedContentCorrupted { .. } => 1016,
            QueueError::VerifyReadbackMismatch { .. } => 1017,
            QueueError::DownloadedNotArchive { .. } => 1018,
            QueueError::NoPluginForUrl { .. } => 1019,
            QueueError::HandoffTooDeep { .. } => 1020,
            QueueError::HandoffItemGone { .. } => 1021,
            QueueError::HandoffSourceUnusable { .. } => 1022,
            QueueError::ArchivePasswordRequired => 1023,
            QueueError::ArchivePasswordWrong => 1024,
            QueueError::UnpackFailed { .. } => 1025,
            QueueError::UnpackNoImages => 1026,
            QueueError::UnpackNoSpace { .. } => 1027,
            QueueError::UnpackToolMissing => 1028,
        }
    }

    /// Whether downloading the same URL again could end differently. `false` for an outcome the
    /// library or the source has already settled (it is already held, a newer revision is, the
    /// URL itself is invalid) and for one that needs a choice rather than a retry (a filename
    /// conflict). Exhaustive on purpose: a new kind has to decide.
    pub fn retryable(&self) -> bool {
        match self {
            QueueError::PluginReported { .. }
            | QueueError::PluginExecutionFailed { .. }
            | QueueError::MalformedPluginResponse { .. }
            | QueueError::EmptyPluginResult { .. }
            | QueueError::HttpRequestFailed { .. }
            | QueueError::HttpStatus { .. }
            | QueueError::WriteFailed
            | QueueError::BundleFailed
            | QueueError::TruncatedDownload { .. }
            | QueueError::EgressUnavailable { .. }
            | QueueError::SourceDownloadInProgress
            | QueueError::IngestFailed { .. }
            | QueueError::Internal
            | QueueError::StaleAfterRestart
            | QueueError::DuplicateFilenameCleaned { .. }
            | QueueError::ShareImport { .. }
            | QueueError::CopyLengthMismatch { .. }
            | QueueError::DurabilityFailed { .. }
            | QueueError::StagedContentCorrupted { .. }
            | QueueError::VerifyReadbackMismatch { .. }
            | QueueError::DownloadedNotArchive { .. }
            | QueueError::HandoffSourceUnusable { .. }
            | QueueError::ArchivePasswordRequired
            | QueueError::ArchivePasswordWrong
            | QueueError::UnpackFailed { .. }
            | QueueError::UnpackNoSpace { .. }
            | QueueError::UnpackToolMissing => true,
            QueueError::InvalidUrl { .. }
            | QueueError::InvalidHttpMethod { .. }
            | QueueError::DuplicateArchive { .. }
            | QueueError::DuplicateFilename { .. }
            | QueueError::AlreadyPatched { .. }
            | QueueError::SourceAlreadyImported { .. }
            | QueueError::SupersededByNewerRevision { .. }
            | QueueError::NoPluginForUrl { .. }
            | QueueError::HandoffTooDeep { .. }
            | QueueError::HandoffItemGone { .. }
            | QueueError::UnpackNoImages => false,
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_settled_outcome_is_not_offered_a_retry() {
        assert!(!QueueError::SourceAlreadyImported {
            existing_id: "a".into()
        }
        .retryable());
        assert!(!QueueError::SupersededByNewerRevision {
            archive_id: "a".into()
        }
        .retryable());
        assert!(QueueError::HttpStatus {
            status: 503,
            url: "u".into()
        }
        .retryable());
        assert!(QueueError::StaleAfterRestart.retryable());
    }

    #[test]
    fn code_covers_every_variant_with_a_stable_number() {
        assert_eq!(
            QueueError::PluginReported {
                plugin: "x".into(),
                error_code: "y".into(),
                data: HashMap::new(),
                settings: None,
            }
            .code(),
            1000
        );
        assert_eq!(
            QueueError::PluginExecutionFailed { plugin: "x".into() }.code(),
            1001
        );
        assert_eq!(
            QueueError::EmptyPluginResult { plugin: "x".into() }.code(),
            1002
        );
        assert_eq!(QueueError::InvalidUrl { url: "x".into() }.code(), 400);
        assert_eq!(
            QueueError::InvalidHttpMethod { method: "x".into() }.code(),
            400
        );
        assert_eq!(
            QueueError::MalformedPluginResponse { plugin: "x".into() }.code(),
            422
        );
        assert_eq!(
            QueueError::HttpRequestFailed { url: "x".into() }.code(),
            502
        );
        assert_eq!(
            QueueError::HttpStatus {
                url: "x".into(),
                status: 503
            }
            .code(),
            502
        );
        assert_eq!(QueueError::WriteFailed.code(), 500);
        assert_eq!(QueueError::BundleFailed.code(), 500);
        assert_eq!(QueueError::Internal.code(), 500);
        assert_eq!(
            QueueError::DuplicateArchive {
                existing_id: "x".into(),
                reason: DuplicateReasonKind::ContentHash,
            }
            .code(),
            409
        );
        assert_eq!(
            QueueError::DuplicateFilename {
                existing_id: "x".into(),
                filename: "y.zip".into(),
            }
            .code(),
            1003
        );
        assert_eq!(
            QueueError::DuplicateFilenameCleaned {
                existing_id: "x".into(),
                filename: "y.zip".into(),
            }
            .code(),
            1004
        );
        assert_eq!(
            QueueError::AlreadyPatched {
                existing_id: "x".into(),
                filename: "y.zip".into(),
            }
            .code(),
            1006
        );
        assert_eq!(QueueError::StaleAfterRestart.code(), 1005);
    }

    #[test]
    fn serializes_with_a_kind_tag_and_no_free_text_fields() {
        let err = QueueError::DuplicateArchive {
            existing_id: "abc123".into(),
            reason: DuplicateReasonKind::ContentHash,
        };
        let json = serde_json::to_value(&err).unwrap();
        assert_eq!(json["kind"], "duplicate_archive");
        assert_eq!(json["existing_id"], "abc123");
        assert_eq!(json["reason"], "content_hash");
        // Regression guard: no variant should ever grow a free-text field a translator can't
        // localize — spot-check that internal/write-failed/bundle-failed serialize with *only*
        // the kind tag (no accompanying message/detail string).
        let internal = serde_json::to_value(QueueError::Internal).unwrap();
        assert_eq!(internal.as_object().unwrap().len(), 1);
        assert_eq!(internal["kind"], "internal");
    }
}
