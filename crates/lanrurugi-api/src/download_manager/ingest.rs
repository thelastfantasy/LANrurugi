//! Wires a completed [`super::stream::download_one`] result into the exact same
//! stage → `ingest_file` → rename-into-`archive_dir` → `LRR_FILEMAP`-fixup sequence
//! `upload.rs::upload_archive` already performs for a manually uploaded file (spec FR-004: no
//! half-cataloged archive is left behind on failure, since `ingest_file` only ever runs after the
//! full byte transfer already succeeded).

use std::path::{Path, PathBuf};

use deadpool_redis::redis::AsyncCommands;
use lanrurugi_core::ids::ArchiveId;
use lanrurugi_scanner::pipeline::{
    ingest_file_with_policy, DuplicatePolicy, DuplicateReason, IngestOptions, IngestOutcome,
};
use lanrurugi_storage::activity::Outcome;
use lanrurugi_storage::download_queue::PendingFilenameConflict;
use lanrurugi_storage::keys::CONFIG_KEY;
use serde_json::{json, Value};
use thiserror::Error;

use crate::auth_context::AuthContext;
use crate::AppState;

use super::stream::DownloadedFile;

#[derive(Debug, Error)]
pub enum IngestDownloadError {
    #[error("cataloging failed: {0}")]
    Pipeline(#[from] lanrurugi_scanner::pipeline::PipelineError),
    #[error("failed to move downloaded file into place: {0}")]
    Io(#[source] std::io::Error),
    /// The copy into the library failed one of 027's checks; the source is kept.
    #[error("copying {path} into the library failed: {source}")]
    Copy {
        path: String,
        #[source]
        source: lanrurugi_core::io::CopyError,
    },
    /// The copied bytes do not hash to the fingerprint taken when they arrived (027 FR-012).
    #[error("staged file {path} is damaged: expected {expected}, got {actual}")]
    StagedCorrupted {
        path: String,
        expected: String,
        actual: String,
    },
    #[error("a colliding archive already exists ({reason:?}): {existing_id}")]
    Duplicate {
        existing_id: String,
        reason: DuplicateReason,
    },
    /// What arrived is not an archive with pages — typically a web page the server answered with
    /// (a "still being prepared" notice) under a 200. Refused before cataloguing (#300); the bytes
    /// are dropped, so a retry downloads again.
    #[error("the downloaded file is not an archive: {detail}")]
    NotAnArchive {
        detail: String,
        /// The page's own text, when it was a web page: usually the server saying why.
        page_excerpt: Option<String>,
    },
    /// A full database restore is in progress: nothing was written and the staged file is intact,
    /// so the download can be retried once the restore finishes.
    #[error("{0}")]
    RestoreInProgress(String),
}

/// Names a staged download after what its bytes are, when the server left it with no extension
/// this build can dispatch on. The bytes are trusted, not `Content-Type`: a site can label an
/// HTML error page `application/zip`.
fn repair_supported_extension(
    path: &mut std::path::PathBuf,
    filename: &mut String,
) -> Result<(), IngestDownloadError> {
    use std::io::Read;
    let extension = path
        .extension()
        .and_then(|e| e.to_str())
        .unwrap_or_default()
        .to_ascii_lowercase();
    if lanrurugi_scanner::archive_format::is_supported_extension(&extension) {
        return Ok(());
    }
    let mut head = [0u8; 4096];
    let read = std::fs::File::open(&*path)
        .map_err(IngestDownloadError::Io)?
        .read(&mut head)
        .map_err(IngestDownloadError::Io)?;
    let Some(sniffed) = lanrurugi_scanner::archive_format::sniff_extension(&head[..read]) else {
        return Ok(());
    };
    let renamed = format!("{}.{sniffed}", filename.trim_end_matches('.'));
    let target = path.with_file_name(&renamed);
    std::fs::rename(&*path, &target).map_err(IngestDownloadError::Io)?;
    tracing::info!(from = %filename, to = %renamed, "named a download after its own bytes");
    *path = target;
    *filename = renamed;
    Ok(())
}

/// Refuses a staged download that cannot be opened as an archive or has no pages. A library scan
/// still catalogues such a file (with 0 pages) because it is already on disk; a download is not
/// the user's file yet, and keeping it would only add a broken record (#300). A momentary I/O
/// failure is not judged here — cataloguing reports that itself.
fn check_is_archive(path: &std::path::Path) -> Result<(), IngestDownloadError> {
    let detail = match lanrurugi_scanner::archive_format::list_pages(path) {
        Ok(pages) if !pages.is_empty() => return Ok(()),
        Ok(_) => "it contains no pages".to_string(),
        Err(e) if !e.is_permanent() => return Ok(()),
        Err(e) => e.to_string(),
    };
    let head = std::fs::read(path)
        .map(|bytes| bytes.into_iter().take(64 * 1024).collect::<Vec<u8>>())
        .unwrap_or_default();
    Err(IngestDownloadError::NotAnArchive {
        detail,
        page_excerpt: html_excerpt(&head),
    })
}

/// The visible text at the start of `bytes`, when they are an HTML page; `None` otherwise.
pub(crate) fn html_excerpt(bytes: &[u8]) -> Option<String> {
    let text = String::from_utf8_lossy(bytes);
    let lower = text
        .trim_start_matches('\u{feff}')
        .trim_start()
        .to_ascii_lowercase();
    if !(lower.starts_with("<!doctype html")
        || lower.starts_with("<html")
        || lower.contains("<html"))
    {
        return None;
    }
    // Drop scripts and styles whole, then every tag, then collapse whitespace.
    let mut out = String::new();
    let mut rest = text.as_ref();
    while let Some(start) = rest.find('<') {
        out.push_str(&rest[..start]);
        let tag = &rest[start..];
        let lower_tag = tag.get(..8).unwrap_or(tag).to_ascii_lowercase();
        let skip_to = if lower_tag.starts_with("<script") {
            tag.to_ascii_lowercase()
                .find("</script>")
                .map(|i| i + "</script>".len())
        } else if lower_tag.starts_with("<style") {
            tag.to_ascii_lowercase()
                .find("</style>")
                .map(|i| i + "</style>".len())
        } else {
            tag.find('>').map(|i| i + 1)
        };
        match skip_to {
            Some(n) => {
                out.push(' ');
                rest = &tag[n..];
            }
            None => {
                rest = "";
            }
        }
    }
    out.push_str(rest);
    let collapsed = out.split_whitespace().collect::<Vec<_>>().join(" ");
    if collapsed.is_empty() {
        return None;
    }
    Some(collapsed.chars().take(300).collect())
}

/// Converts to the structured, translatable `QueueError` the frontend actually renders — logs
/// the original `Display` text via `tracing::warn!` here (the one place it's available before
/// being discarded) rather than serializing it anywhere user-facing. `Duplicate` needs no log: its
/// fields are already fully structured and user-actionable (unlike the internal faults).
impl From<&IngestDownloadError> for lanrurugi_core::queue_error::QueueError {
    fn from(e: &IngestDownloadError) -> Self {
        use lanrurugi_core::queue_error::QueueError;
        match e {
            IngestDownloadError::Pipeline(err) => {
                tracing::warn!(error = %err, "cataloging failed");
                QueueError::IngestFailed {
                    reason: err.to_string(),
                }
            }
            IngestDownloadError::Io(err) => {
                tracing::warn!(error = %err, "failed to move downloaded file into place");
                QueueError::IngestFailed {
                    reason: err.to_string(),
                }
            }
            IngestDownloadError::Copy { path, source } => {
                use lanrurugi_core::io::CopyError;
                tracing::warn!(%path, error = %source, "copy into the library failed");
                match source {
                    CopyError::LengthMismatch {
                        expected,
                        copied,
                        dest_len,
                    } => QueueError::CopyLengthMismatch {
                        path: path.clone(),
                        expected: *expected,
                        copied: *copied,
                        dest_len: *dest_len,
                    },
                    CopyError::Durability(e) => QueueError::DurabilityFailed {
                        path: path.clone(),
                        os_error: e.to_string(),
                    },
                    CopyError::ReadbackMismatch { offset, len } => {
                        QueueError::VerifyReadbackMismatch {
                            path: path.clone(),
                            offset: *offset,
                            len: *len,
                        }
                    }
                    CopyError::Io(e) => QueueError::IngestFailed {
                        reason: e.to_string(),
                    },
                }
            }
            IngestDownloadError::StagedCorrupted {
                path,
                expected,
                actual,
            } => {
                tracing::warn!(%path, %expected, %actual, "staged file no longer matches its fingerprint");
                QueueError::StagedContentCorrupted {
                    path: path.clone(),
                    expected_blake3: expected.clone(),
                    actual_blake3: actual.clone(),
                }
            }
            IngestDownloadError::Duplicate {
                existing_id,
                reason,
            } => QueueError::DuplicateArchive {
                existing_id: existing_id.clone(),
                reason: (*reason).into(),
            },
            IngestDownloadError::NotAnArchive {
                detail,
                page_excerpt,
            } => {
                tracing::warn!(%detail, excerpt = ?page_excerpt, "downloaded file is not an archive");
                QueueError::DownloadedNotArchive {
                    detail: detail.clone(),
                    page_excerpt: page_excerpt.clone(),
                }
            }
            IngestDownloadError::RestoreInProgress(message) => QueueError::IngestFailed {
                reason: message.clone(),
            },
        }
    }
}

/// Cataloges a single already-downloaded, already-staged file, moving it into
/// `state.library.archive_dir` and fixing up the `Archive` record's `file` field + `LRR_FILEMAP`
/// entry exactly as `upload.rs::upload_archive` does for its own staged uploads. Returns the
/// resulting archive ID.
///
/// An `Unchanged` outcome (the download's content byte-for-byte matches an archive already in the
/// library) removes the just-downloaded staging file rather than leaving a redundant duplicate on
/// disk — the caller doesn't need to distinguish this from a fresh catalog for FR-004 purposes
/// (either way, no *half*-cataloged file is left behind); it's surfaced in the returned bool.
pub struct IngestedDownload {
    pub archive_id: String,
    /// `true` if this was a brand-new or re-keyed archive; `false` if the content was already
    /// tracked under an existing ID (the staged file was removed, not moved into the library).
    pub is_new: bool,
}

/// Catalogues a download that a pre-020 build parked waiting for a filename decision: the
/// destination is derived from the bytes now (`<bucket>/<id>.<ext>`), so the question the user was
/// asked has no wrong answer and the staged file is simply ingested under its own id.
///
/// Returns the archive id the bytes ended up under. The error type is `QueueError` because the only
/// caller is the startup repair pass, which stores it on the queue row as-is.
pub async fn adopt_pending_conflict(
    state: &AppState,
    conflict: &PendingFilenameConflict,
) -> Result<String, lanrurugi_core::queue_error::QueueError> {
    let staging = Path::new(&conflict.temp_path);
    match catalogue_staged_file(
        state,
        staging,
        &conflict.original_filename,
        None,
        None,
        DuplicatePolicy::Reject,
        true,
        false,
        Publication::Now,
    )
    .await
    {
        Ok(done) => Ok(done.archive_id),
        // The same bytes are already in the library: this staged copy is a redundant second copy
        // with nothing pointing at it, so it is dropped rather than left in `temp_dir` forever.
        Err(IngestDownloadError::Duplicate { existing_id, .. }) => {
            if let Err(e) = tokio::fs::remove_file(staging).await {
                tracing::warn!(
                    path = %staging.display(),
                    error = %e,
                    "could not drop a duplicate staged download"
                );
            }
            Ok(existing_id)
        }
        // The copy made for cataloguing has already been removed (no record was written), so the
        // only thing left to guarantee is the original: it was copied, never moved, and is still
        // exactly where the queue row points.
        Err(e) => Err(lanrurugi_core::queue_error::QueueError::from(&e)),
    }
}

/// Wraps one `ingest_downloaded_file` result with the unified `archive.ingest` activity record —
/// shared by the download pipeline (`plugins::run_managed_downloads`) and the web UI's user upload
/// (`upload.rs::upload_archive`), both of which funnel through `ingest_downloaded_file` but carry
/// different actors/context. `source` is `"download"` or `"upload"`; `extra` carries that source's
/// own fields (plugin/url/queue item, or the upload's category/origin).
pub(crate) async fn record_ingest_result(
    state: &AppState,
    auth: Option<&AuthContext>,
    source: &str,
    filename: &str,
    extra: Value,
    result: Result<IngestedDownload, IngestDownloadError>,
) -> Result<IngestedDownload, IngestDownloadError> {
    let mut base = match extra {
        Value::Object(map) => map,
        other => {
            let mut map = serde_json::Map::new();
            map.insert("details".to_string(), other);
            map
        }
    };
    base.insert("filename".to_string(), json!(filename));
    let scheduler = match auth {
        None if source == "download" => {
            started_by_scheduler(state, base.get("queue_item_id").and_then(Value::as_str)).await
        }
        _ => None,
    };
    let actor = || match scheduler {
        Some(subsystem) => crate::activity::IngestActor::Automatic(subsystem),
        None => crate::activity::IngestActor::Manual(auth),
    };
    match &result {
        Ok(ingested) => {
            base.insert("archive_id".to_string(), json!(ingested.archive_id));
            base.insert("is_new".to_string(), json!(ingested.is_new));
            let entry = crate::activity::record_archive_ingest(
                state,
                actor(),
                source,
                filename,
                Outcome::Success,
                Some(&ingested.archive_id),
                Value::Object(base),
            )
            .await;
            if let Some(entry) = entry {
                crate::activity::remember_ingest_entry(&ingested.archive_id, entry);
            }
        }
        Err(e) => {
            crate::activity::record_archive_ingest(
                state,
                actor(),
                source,
                filename,
                Outcome::Failure {
                    reason: e.to_string(),
                },
                None,
                Value::Object(base),
            )
            .await;
        }
    }
    result
}

/// What started a download no one was logged in for: a subscription or an archive's auto-update.
async fn started_by_scheduler(
    state: &AppState,
    queue_item_id: Option<&str>,
) -> Option<&'static str> {
    let item = state
        .download_queue
        .get(queue_item_id?)
        .await
        .ok()
        .flatten()?;
    if item.subscription_id.is_some() {
        return Some("subscription");
    }
    crate::auto_update::is_pending_item(state, &item.id)
        .await
        .then_some("auto_update")
}

/// `overwrite: false` preserves this function's original behavior for a `ContentHash` collision
/// (always rejected, `IngestDownloadError::Duplicate` — see `pipeline.rs`'s own docs on why that
/// case never respects `DuplicatePolicy::Overwrite` at all). Downloaded archives are named by
/// their content (`<library>/<bucket>/{id}.{ext}`), so a filename collision cannot occur at all
/// any more; `overwrite: true` therefore only controls whether an already-catalogued archive with
/// the same content is replaced (`DuplicatePolicy::Overwrite`) or reported
/// (`DuplicatePolicy::Reject`).
///
/// `queue_item_id` is what a "delete and download again" restore is keyed by: when this item is the
/// one that recorded a plan, the archive goes back into its Tankoubons once it is catalogued.
pub async fn ingest_downloaded_file(
    state: &AppState,
    downloaded: &DownloadedFile,
    overwrite: bool,
    source_url: Option<&str>,
    queue_item_id: Option<&str>,
) -> Result<IngestedDownload, IngestDownloadError> {
    ingest_downloaded_file_as(
        state,
        downloaded,
        overwrite,
        source_url,
        queue_item_id,
        Publication::Now,
    )
    .await
}

/// [`ingest_downloaded_file`] that leaves the archive hidden after its metadata plugins have run:
/// the caller still has work to finish before anyone may open it (moving the bookmarks and stamps
/// of the revision it replaces, 031), and must [`crate::visibility::publish`] it on every path.
pub async fn ingest_downloaded_file_held(
    state: &AppState,
    downloaded: &DownloadedFile,
    overwrite: bool,
    source_url: Option<&str>,
    queue_item_id: Option<&str>,
) -> Result<IngestedDownload, IngestDownloadError> {
    ingest_downloaded_file_as(
        state,
        downloaded,
        overwrite,
        source_url,
        queue_item_id,
        Publication::ByCaller,
    )
    .await
}

async fn ingest_downloaded_file_as(
    state: &AppState,
    downloaded: &DownloadedFile,
    overwrite: bool,
    source_url: Option<&str>,
    queue_item_id: Option<&str>,
    publication: Publication,
) -> Result<IngestedDownload, IngestDownloadError> {
    let staged = ingest_staged_download(state, downloaded, overwrite, source_url, publication);
    // A row named here is this archive's origin even without a download clock around the call.
    let row = match queue_item_id {
        Some(item_id) => state.download_queue.get(item_id).await.ok().flatten(),
        None => None,
    };
    let ingested = match row {
        Some(item) => {
            let origin = crate::origin::from_queue_item(state, &item, 0).await;
            crate::origin::scoped(origin, staged).await?
        }
        None => staged.await?,
    };
    if let Some(item_id) = queue_item_id {
        let archive_id = lanrurugi_core::ids::ArchiveId(ingested.archive_id.clone());
        crate::redownload_restore::apply(state, item_id, &archive_id).await;
    }
    if ingested.is_new {
        let row = queue_item_id
            .map(str::to_string)
            .or_else(crate::ingest_clock::queue_item_id);
        crate::recycle_merge::after_ingest(state, &ingested.archive_id, row.as_deref(), true).await;
    }
    Ok(ingested)
}

/// [`ingest_downloaded_file`] for an upload, which runs a second plugin pass for the user's own
/// tags: the archive stays hidden, and the caller must [`crate::visibility::publish`] it after that
/// pass, on every path (spec 025, D7).
pub async fn ingest_uploaded_file(
    state: &AppState,
    downloaded: &DownloadedFile,
    overwrite: bool,
) -> Result<IngestedDownload, IngestDownloadError> {
    ingest_staged_download(
        state,
        downloaded,
        overwrite,
        None,
        Publication::AfterUploadPass,
    )
    .await
}

/// When a newly catalogued archive becomes visible (spec 025).
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(crate) enum Publication {
    /// Once its metadata plugins have run.
    Now,
    /// Plugins skipped and publication left to the caller: an upload runs its own pass after the
    /// user's title and tags are saved.
    AfterUploadPass,
    /// Plugins run, publication left to the caller.
    ByCaller,
}

async fn ingest_staged_download(
    state: &AppState,
    downloaded: &DownloadedFile,
    overwrite: bool,
    source_url: Option<&str>,
    publication: Publication,
) -> Result<IngestedDownload, IngestDownloadError> {
    // A site that sends no usable filename leaves the bytes without the extension the scanner
    // dispatches on; the bytes themselves still say what they are.
    let (staged, filename) = lanrurugi_core::concurrency::run_blocking({
        let path = downloaded.path.clone();
        let name = downloaded.filename.clone();
        move || -> Result<(std::path::PathBuf, String), IngestDownloadError> {
            let (mut path, mut name) = (path, name);
            repair_supported_extension(&mut path, &mut name)?;
            check_is_archive(&path)?;
            Ok((path, name))
        }
    })
    .await
    .map_err(|e| IngestDownloadError::Io(std::io::Error::other(e.to_string())))??;
    let duplicate_policy = if overwrite {
        DuplicatePolicy::Overwrite
    } else {
        DuplicatePolicy::Reject
    };
    // The fast path (rename into the library) stays; if cataloguing fails, the bytes go back to
    // this staging path so the queue row's retry can re-ingest them instead of downloading again.
    catalogue_staged_file(
        state,
        &staged,
        &filename,
        downloaded.blake3.as_deref(),
        source_url,
        duplicate_policy,
        false,
        true,
        publication,
    )
    .await
}

/// The queue row this task's download belongs to, when it has one — the carrier of the preview
/// taken before the download started (029 US3). Keyed on the task's own clock rather than passed
/// down through every cataloguing call, which has no business knowing about queue rows.
async fn download_metadata_preview(
    state: &AppState,
) -> Option<lanrurugi_storage::download_queue::DownloadQueueItem> {
    let item_id = crate::ingest_clock::queue_item_id()?;
    state.download_queue.get(&item_id).await.ok().flatten()
}

/// Applies the preview's title and tags to the archive that was just catalogued, because the
/// plugin that produced them is being skipped, not its result. Written through the same
/// `update_then` + reindex path the plugin chain uses — never a whole-record overwrite.
async fn apply_preview_metadata(state: &AppState, archive_id: &str, preview: &serde_json::Value) {
    let title = preview
        .get("title")
        .and_then(serde_json::Value::as_str)
        .filter(|t| !t.trim().is_empty())
        .map(str::to_string);
    let tags = match preview.get("tags").and_then(serde_json::Value::as_str) {
        Some(tags) if !tags.trim().is_empty() => {
            Some(match crate::plugins::get_computed_tagrules(state).await {
                Some(rules) => crate::tag_rules::apply_tag_rules(tags, &rules),
                None => tags.to_string(),
            })
        }
        _ => None,
    };
    if title.is_none() && tags.is_none() {
        return;
    }
    let updated = state
        .repos
        .archives
        .update_then(
            &lanrurugi_core::ids::ArchiveId(archive_id.to_string()),
            |archive| {
                if let Some(tags) = &tags {
                    // `set_tags(..., append=1)`: new tags after the existing ones, first occurrence
                    // wins — the same merge the plugin chain performs for a live result.
                    let mut seen = std::collections::HashSet::new();
                    let existing = archive.tags.as_string();
                    let merged: Vec<&str> = existing
                        .split(',')
                        .chain(tags.split(','))
                        .map(str::trim)
                        .filter(|t| !t.is_empty() && seen.insert(*t))
                        .collect();
                    archive.tags.set_from(&merged.join(","));
                }
                if let Some(title) = &title {
                    archive.title = title.clone();
                }
            },
            |old, new| crate::archives::reindex_title_and_tags(state, old, new),
        )
        .await;
    if let Err(e) = updated {
        tracing::warn!(%archive_id, error = %e, "failed to apply the cached metadata preview");
    }
}

/// Runs `ingest_file_with_policy` against `staging_path` with the given `intended_filename`/
/// `duplicate_policy`, then (on a successful `Catalogued`/`Rekeyed`/`Unchanged`) finishes
/// cataloguing exactly like this module's own original single-path logic always did — move into
/// `archive_dir`, stamp the `source:` tag, fix up `LRR_FILEMAP`, run auto-plugins. Shared between
/// the download-ingest path and [`adopt_pending_conflict`], the startup repair that catalogues a
/// file a pre-020 filename conflict left staged.
///
/// `keep_bytes_on_failure` keeps the copy when cataloguing fails and no record was written: a
/// download can be fetched again, but a file adopted at startup is the user's only copy.
#[allow(clippy::too_many_arguments)]
pub(crate) async fn catalogue_staged_file(
    state: &AppState,
    staging_path: &Path,
    filename: &str,
    expected_blake3: Option<&str>,
    source_url: Option<&str>,
    duplicate_policy: DuplicatePolicy,
    keep_bytes_on_failure: bool,
    restore_staging_on_failure: bool,
    publication: Publication,
) -> Result<IngestedDownload, IngestDownloadError> {
    if state.restore_gate.closed() {
        return Err(IngestDownloadError::RestoreInProgress(
            lanrurugi_core::restore_gate::RESTORE_ABORTED_MESSAGE.to_string(),
        ));
    }
    // The destination is derived from the bytes, not from the name: the id is the content hash and
    // the file is `<bucket>/<id>.<ext>`, so two downloads can never want the same path for
    // different bytes (020). That removes the filename lock, the collision policy and the
    //
    // The bytes still reach the library *before* the record exists (a record is visible to
    // `/api/search` the moment it is stored), and the cross-filesystem move is the longest part of
    // ingesting a large download. The copy goes to a dot-prefixed name inside `archive_dir` first
    // so a concurrent scan cannot catalogue a half-written file, then is renamed into its bucket.
    // The id is computed from that same copy, before the rename.
    let extension = filename_extension(filename);
    let incoming = state
        .library
        .archive_dir
        .join(format!(".ingest-{}", uuid::Uuid::new_v4().simple()));
    // 027: the copy is checked and flushed, and the source stays until the record exists. A
    // same-filesystem rename moves it instead; then failures put the bytes back (`put_bytes_back`).
    // An adopted file is the user's only copy, so it is always copied.
    let opts = lanrurugi_core::io::CopyOptions {
        strict_verify: crate::settings::read_ingest_strict_verify(state).await,
    };
    let placed = crate::download_manager::place_into_library(
        staging_path,
        &incoming,
        keep_bytes_on_failure,
        &opts,
    )
    .await
    .map_err(|source| IngestDownloadError::Copy {
        path: staging_path.display().to_string(),
        source,
    })?;
    let copied = matches!(placed, crate::download_manager::Placed::Copied(_));
    let undo = Undo {
        staging_path,
        copied,
        keep: keep_bytes_on_failure,
        restore: restore_staging_on_failure,
    };
    // The whole-file fingerprint (027 FR-009–013): a copy hashed what it read, and must match the
    // one taken when the bytes first arrived; a rename carries that one over unread.
    let fingerprint = match &placed {
        crate::download_manager::Placed::Copied(outcome) => {
            let actual = outcome.blake3.to_hex().to_string();
            if let Some(expected) = expected_blake3
                && expected != actual
            {
                let _ = tokio::fs::remove_file(&incoming).await;
                return Err(IngestDownloadError::StagedCorrupted {
                    path: staging_path.display().to_string(),
                    expected: expected.to_string(),
                    actual,
                });
            }
            Some(actual)
        }
        crate::download_manager::Placed::Moved => expected_blake3.map(str::to_string),
    };
    let id = match lanrurugi_storage::id::size_aware_id(&incoming) {
        Ok(id) => ArchiveId(id),
        Err(e) => {
            undo.failed(&incoming).await;
            return Err(IngestDownloadError::Io(std::io::Error::other(e)));
        }
    };
    let dest = lanrurugi_storage::paths::hash_layout_path(
        &state.library.archive_dir,
        id.as_str(),
        &extension,
    );

    // Only one ingest may work on a given content id at a time. The record is written *after* the
    // rename into `dest`, so two ingests of the same bytes would otherwise both see "no record"
    // and one would end up deleting the file the other was about to catalogue. Holding this lock
    // through the whole cataloguing step makes the second one wait, then see the record and hand
    // back `Unchanged`; if the first one failed, the second renames its copy in and proceeds.
    let _ingest_guard = lanrurugi_scanner::pipeline::content_lock(id.as_str()).await;

    // These exact bytes are already catalogued and on disk: nothing to move, nothing to update.
    if let Ok(Some(existing)) = state.repos.archives.get(&id).await {
        if Path::new(&existing.file).is_file() {
            // Another path (the file watcher) catalogued these bytes first. This call still owes
            // the record its download source: that URL is the one fact only the download knows.
            stamp_source_tag(state, &id, source_url).await;
            let _ = tokio::fs::remove_file(&incoming).await;
            // The library already holds these bytes, so a source left by a copy has nothing left
            // to stand in for.
            undo.succeeded().await;
            return Ok(IngestedDownload {
                archive_id: id.into_string(),
                is_new: false,
            });
        }
        // A record without bytes (an interrupted overwrite, or a restored dump): adopt the copy
        // just made instead of leaving a record pointing at nothing.
        if let Err(e) = rename_into_bucket(&incoming, &dest).await {
            undo.failed(&incoming).await;
            return Err(e);
        }
        state
            .repos
            .archives
            .update(&existing.id, |a| {
                a.file = dest.to_string_lossy().to_string();
                if a.blake3.is_none() {
                    a.blake3 = fingerprint.clone();
                }
            })
            .await
            .map_err(|e| IngestDownloadError::Io(std::io::Error::other(e)))?;
        undo.succeeded().await;
        return Ok(IngestedDownload {
            archive_id: id.into_string(),
            is_new: false,
        });
    }

    // Hidden before the bytes reach their library path: from there the watcher or the pipeline
    // below can index them at any moment, and nothing may find the archive until its metadata
    // run has finished (spec 025). Failing to hide it fails the ingest rather than showing it early.
    if let Err(e) = crate::visibility::mark_pending(state, id.as_str()).await {
        undo.failed(&incoming).await;
        return Err(IngestDownloadError::Io(std::io::Error::other(e)));
    }
    let hidden_id = id.clone();
    let mut pending = crate::visibility::PendingGuard::new(state, id.as_str());

    // `dest` can still exist without a record: an ingest killed between its rename and its save.
    // The bytes are identical by construction (the id is a hash of them), so replacing it is right;
    // a directory or other non-file in the way is a real error.
    if let Err(e) = rename_into_bucket(&incoming, &dest).await {
        pending.publish().await;
        undo.failed(&incoming).await;
        return Err(e);
    }

    // `intended_filename: None` — the on-disk name is the id now, so the legacy "reject a second
    // archive with the same filename" rule has nothing to compare. Titles still come from the real
    // name via `title_filename`.
    let origin = crate::origin::for_catalogue(state).await;
    let options = IngestOptions {
        duplicate_policy,
        intended_filename: None,
        title_filename: Some(filename),
        defer_file_path: false,
        // This function holds the same per-content lock already (taken before the rename below),
        // so `ingest_file_with_policy` must not take it again — same mutex, same task, no
        // re-entrancy.
        locked: true,
        blake3: fingerprint.as_deref(),
        origin: origin.as_ref(),
    };
    let outcome = match ingest_file_with_policy(
        &state.repos.archives,
        &state.redis.config,
        &state.redis.search,
        &state.equivalence,
        &state.library.thumb_dir,
        &dest,
        options,
    )
    .await
    {
        Ok(outcome) => outcome,
        Err(e) => {
            // `catalogue_new_archive` saves the record before the thumbnail/FILEMAP steps that can
            // fail; deleting the bytes then leaves a record pointing at nothing, and the record is
            // what tells the next scan the file was already known. Keep the bytes whenever a record
            // exists for them.
            let recorded = matches!(state.repos.archives.get(&id).await, Ok(Some(_)));
            if !recorded {
                // `dest` is the copy this call renamed in. A copied source is still in place, so
                // dropping this one loses nothing; a renamed download asks for the bytes back at
                // its staging path instead.
                undo.failed(&dest).await;
            }
            // A record that did get written is better shown with no tags than hidden for good.
            pending.publish().await;
            return Err(e.into());
        }
    };

    let (archive_id, is_new) = match outcome {
        IngestOutcome::Unchanged { id } => {
            // An archive that was already in the library is never hidden by a repeat download.
            pending.publish().await;
            // Same as the early-existing case above: the record is there, but its source tag may
            // never have been stamped if the watcher won the catalogue race.
            stamp_source_tag(state, &id, source_url).await;
            // The file at `dest` *is* this archive's bytes now (it was renamed into its canonical
            // path above) — removing it here would delete the only copy.
            undo.succeeded().await;
            return Ok(IngestedDownload {
                archive_id: id.into_string(),
                is_new: false,
            });
        }
        IngestOutcome::Catalogued { id } => (id, true),
        IngestOutcome::Rekeyed { new_id, .. } => (new_id, true),
        IngestOutcome::Rejected {
            existing_id,
            reason,
        } => {
            pending.publish().await;
            // A rejection means these exact bytes are already catalogued, but `dest` is only
            // *usually* that archive's file: a record living in `_byname/` (same content id, kept
            // by its own name) leaves this copy as a redundant duplicate in the hash layout. Drop
            // it when the recorded path differs, or it would linger forever (`LRR_FILEMAP` points
            // at the record's own path, and no sweep looks in buckets).
            if let Ok(Some(existing)) = state.repos.archives.get(&existing_id).await
                && Path::new(&existing.file) != dest.as_path()
            {
                let _ = tokio::fs::remove_file(&dest).await;
            }
            // As before 027, a rejected download leaves no staged bytes behind.
            undo.rejected().await;
            return Err(IngestDownloadError::Duplicate {
                existing_id: existing_id.into_string(),
                reason,
            });
        }
    };

    if archive_id != hidden_id {
        // The pipeline derives the id from the same bytes, so this should not happen; if it does,
        // nothing is left hidden under an id no record uses.
        tracing::warn!(%archive_id, %hidden_id, "catalogued under a different id than the one hidden");
        std::mem::replace(
            &mut pending,
            crate::visibility::PendingGuard::new(state, archive_id.as_str()),
        )
        .publish()
        .await;
    }

    // The record's `file` is already correct (catalogued from its final path), so what remains is
    // the `source:` tag. Written into the same save, retried — a Redis blip here would otherwise
    // leave a live record with no source, which dedup and the startup zombie-repair sweep both
    // look at. If every retry fails, that sweep still converges it later.
    const RETRIES: u32 = 3;
    const BACKOFF_MS: [u64; RETRIES as usize] = [200, 500, 1000];
    for (i, &delay) in BACKOFF_MS.iter().enumerate() {
        // Re-indexed from the old tags, under the lock: without the diff, the appended `source:`
        // would never get its `INDEX_source:…` set and `source:` search would not find it.
        let updated = state
            .repos
            .archives
            .update_then(
                &archive_id,
                |archive| {
                    archive.file = dest.to_string_lossy().to_string();
                    // `None` for a local upload (its callers pass the queue item's own filename-as-`url`
                    // through nothing — see `upload.rs`/`download_queue.rs::resolve_conflict`) — there's no
                    // real external source for a file the user picked off their own disk, so stamping one
                    // would be fabricated data, not metadata. Legacy's own `Utils::Minion::download_url` task
                    // (verified against source) computes `$og_url = trim_url($url)` from the URL the *user
                    // originally gave* (the gallery page, never whatever internal download link a plugin
                    // transformed it into) and passes `"source:$og_url"` into `handle_incoming_file` *before*
                    // cataloguing — this is host-side download-task code, not something a metadata plugin adds
                    // itself, and has no equivalent at all for an upload. Appended here (not a blind overwrite)
                    // since a plugin's own `execDownload` could in principle have already supplied tags via
                    // some other path; deduped the same way `set_tags(..., append=1)` does.
                    if let Some(source_url) = source_url {
                        // The URL this download actually came from is the one known to work.
                        archive.primary_source = Some(crate::plugins::trim_url(source_url));
                        let source_tag = format!("source:{}", crate::plugins::trim_url(source_url));
                        if !archive.tags.contains(&source_tag) {
                            archive.tags.merge_from(&source_tag);
                        }
                    }
                },
                |old, new| crate::archives::reindex_title_and_tags(state, old, new),
            )
            .await;
        match updated {
            Ok(Some(archive)) => {
                crate::download_sources::sync_sidecar_primary(state, &archive).await;
                break;
            }
            Ok(None) => {
                tracing::error!(%archive_id, "archive record vanished during file-path fixup");
                break;
            }
            Err(e) if i + 1 < RETRIES as usize => {
                tracing::warn!(%archive_id, attempt = i + 1, delay_ms = delay, error = %e, "failed to fix up archive file path, retrying");
                tokio::time::sleep(std::time::Duration::from_millis(delay)).await;
            }
            Err(e) => {
                tracing::error!(%archive_id, error = %e, "failed to fix up archive file path after {RETRIES} attempts — startup zombie sweep will repair");
            }
        }
    }
    // No `LRR_FILEMAP` fixup is needed any more: the pipeline mapped the final path directly,
    // because the bytes were already there when the record was catalogued.

    // Legacy's real "自动运行"/`exec_enabled_plugins_on_file` mechanism (`Model::Upload.pm`) runs
    // on every newly added archive, downloads included — this code path is only ever reached for
    // a genuinely new `Catalogued`/`Rekeyed` outcome (the `Unchanged` case returns early above,
    // before ever reaching here), so no extra `is_new` guard is needed. Runs *after* the source
    // tag above is saved, so a plugin like `mems.ts`/`ehentai.ts` that falls back to parsing
    // `existing_tags` for a `source:` tag actually finds the one just added.
    // Skipped for an upload (`AfterUploadPass`): it runs its own plugin pass *after* the user's own
    // title/tags are saved — which is the pass whose results actually matter — so running one here
    // as well made every upload pay for two full passes.
    // 029 US2/T014: the plugin chain is the publish step, marked on its own because it waits on
    // remote metadata APIs rather than on this host's disk. A no-op outside a download task (an
    // upload or share import has no job clock), and the phase is closed by the job's own finish.
    crate::ingest_clock::mark(lanrurugi_core::jobs::PHASE_PUBLISH).await;
    if publication != Publication::AfterUploadPass {
        // 029 US3: the download's start-time metadata fetch already asked one plugin; asking it
        // again here is a second round trip for an answer this row has been carrying all along.
        let preview = download_metadata_preview(state).await;
        let skip = preview
            .as_ref()
            .and_then(|item| item.metadata_preview_namespace.as_deref());
        crate::plugins::run_enabled_metadata_plugins_on_archive(
            state,
            archive_id.as_str(),
            skip,
            false,
        )
        .await;
        if let (Some(_), Some(item)) = (skip, &preview)
            && let Some(preview_data) = item.metadata_preview.as_ref()
        {
            apply_preview_metadata(state, archive_id.as_str(), preview_data).await;
        }
    }

    // Published: the archive now carries whatever the plugins found (a failure inside the run is
    // already non-fatal and logged there). An upload publishes after its own second plugin pass, a
    // download replacing an older revision once that revision's marks have moved over.
    if publication != Publication::Now {
        pending.hand_over();
    } else {
        pending.publish().await;
    }

    // The record exists and its file is flushed, so a source left by a copy is redundant now.
    undo.succeeded().await;

    // A file that catalogued with no pages is one the reader cannot open, and this is the moment
    // every upload, download and share import passes through — the damaged list learns about it
    // here instead of waiting for a scan. Cheap: one record read, and nothing is written unless
    // the count really is zero.
    if let Ok(Some(record)) = state.repos.archives.get(&archive_id).await
        && record.pagecount == 0
    {
        crate::integrity_scan::note_damage(
            state,
            &record,
            crate::integrity_scan::Problem::NoPages,
            "catalogued with no readable pages".to_string(),
        )
        .await;
    }

    Ok(IngestedDownload {
        archive_id: archive_id.into_string(),
        is_new,
    })
}

/// Default `tempmaxsize` (MB) — matches `NUMBER_FIELDS`' default in `settings.rs`, used when the
/// field is missing from Redis entirely.
pub(crate) const DEFAULT_TEMP_MAX_SIZE_MB: i64 = 500;

/// Enforces the `tempmaxsize` setting (MB, Redis `LRR_CONFIG` hash field) against the unbounded,
/// self-regenerating content under `temp_dir` (a cache miss just regenerates it; nothing is lost):
/// `resize_page/`, the reader's WebP/JXL resize cache (`archives.rs::resize_cache_path`), and the
/// rendered e-book pages under `book/` (`lanrurugi_book`'s page cache; its small `info.json` files
/// are left alone). Deliberately does not touch anything else in `temp_dir`:
/// Anything else in `temp_dir` (a download's in-flight staging file, for instance) is not a
/// cache and is left alone. Called on a periodic timer (see `main.rs`), not in response to any
/// request.
pub async fn sweep_resize_cache_size(state: &AppState) {
    let max_bytes = match state.redis.config.get().await {
        Ok(mut conn) => {
            let fields: std::collections::HashMap<String, String> =
                conn.hgetall(CONFIG_KEY).await.unwrap_or_default();
            fields
                .get("tempmaxsize")
                .and_then(|v| v.parse::<i64>().ok())
                .unwrap_or(DEFAULT_TEMP_MAX_SIZE_MB)
        }
        Err(e) => {
            tracing::warn!(error = %e, "failed to read tempmaxsize from redis, using default");
            DEFAULT_TEMP_MAX_SIZE_MB
        }
    }
    .max(0) as u64
        * 1024
        * 1024;

    let mut entries = Vec::new();
    // Merged patch copies and bao outboards are regenerable, so they join the reclaimable set;
    // `<temp>/share/import` is deliberately absent — those are resumable partial transfers.
    for dir in ["resize_page", "book", "share/merged", "share/outboards"] {
        if let Some(found) = list_resize_cache_entries(&state.library.temp_dir.join(dir)).await {
            entries.extend(found);
        }
    }

    let total_bytes: u64 = entries.iter().map(|e| e.size).sum();
    if total_bytes <= max_bytes {
        return;
    }

    // Oldest first, so the least-recently-generated pages (least likely to still be in a reader's
    // prefetch window) are evicted before anything newer.
    entries.sort_by_key(|e| e.modified);

    let mut freed = 0u64;
    let mut remaining = total_bytes;
    for entry in entries {
        if remaining <= max_bytes {
            break;
        }
        // The `.dims` sidecar (see `resize_cache_path`'s doc comment) has no independent size
        // tracked above; delete it alongside its image so a future cache hit doesn't try to read
        // stale dimensions for a file that no longer exists.
        let extension = entry
            .path
            .extension()
            .and_then(|value| value.to_str())
            .unwrap_or_default();
        let sidecar = entry.path.with_extension(format!("{extension}.dims"));
        let _ = tokio::fs::remove_file(&sidecar).await;
        match tokio::fs::remove_file(&entry.path).await {
            Ok(()) => {
                freed += entry.size;
                remaining = remaining.saturating_sub(entry.size);
            }
            Err(e) => {
                tracing::warn!(path = ?entry.path, error = %e, "failed to remove resize cache entry")
            }
        }
    }
    tracing::info!(
        freed_bytes = freed,
        max_bytes,
        "trimmed resize cache to stay under tempmaxsize"
    );
}

struct ResizeCacheEntry {
    path: PathBuf,
    size: u64,
    modified: std::time::SystemTime,
}

/// Lists every `.webp` / `.jxl` file one directory level below `cache_dir` (`resize_page/<id>/…`,
/// `book/<fingerprint>/…`) with its size and mtime. Returns `None` (rather than an empty vec) when the directory doesn't exist yet — a
/// fresh install with no resize activity yet, not a cache to trim.
async fn list_resize_cache_entries(cache_dir: &Path) -> Option<Vec<ResizeCacheEntry>> {
    let mut per_archive_dirs = match tokio::fs::read_dir(cache_dir).await {
        Ok(entries) => entries,
        Err(e) if e.kind() == std::io::ErrorKind::NotFound => return None,
        Err(e) => {
            tracing::warn!(error = %e, "failed to read resize cache dir");
            return None;
        }
    };

    let mut out = Vec::new();
    loop {
        let archive_dir = match per_archive_dirs.next_entry().await {
            Ok(Some(entry)) => entry,
            Ok(None) => break,
            Err(e) => {
                tracing::warn!(error = %e, "error scanning resize cache dir");
                break;
            }
        };
        if !archive_dir.file_type().await.is_ok_and(|t| t.is_dir()) {
            continue;
        }
        let mut files = match tokio::fs::read_dir(archive_dir.path()).await {
            Ok(entries) => entries,
            Err(_) => continue,
        };
        loop {
            let file = match files.next_entry().await {
                Ok(Some(entry)) => entry,
                Ok(None) => break,
                Err(_) => break,
            };
            let is_resize_cache = file
                .file_name()
                .to_str()
                .is_some_and(|name| name.ends_with(".webp") || name.ends_with(".jxl"));
            if !is_resize_cache {
                continue;
            }
            let Ok(metadata) = file.metadata().await else {
                continue;
            };
            let modified = metadata
                .modified()
                .unwrap_or(std::time::SystemTime::UNIX_EPOCH);
            out.push(ResizeCacheEntry {
                path: file.path(),
                size: metadata.len(),
                modified,
            });
        }
    }
    Some(out)
}

/// Removes the bits this call produced, or — when the caller kept a queue row pointing at
/// `staging_path` — puts them back there so a later retry can re-ingest instead of re-downloading.
async fn put_bytes_back(file: &Path, staging_path: &Path, restore: bool) {
    if !restore {
        let _ = tokio::fs::remove_file(file).await;
        return;
    }
    if let Some(parent) = staging_path.parent() {
        let _ = tokio::fs::create_dir_all(parent).await;
    }
    if tokio::fs::rename(file, staging_path).await.is_err() {
        // The library and `temp_dir` can sit on different filesystems. A failed copy keeps `file`.
        match lanrurugi_core::io::copy_file(
            file,
            staging_path,
            &lanrurugi_core::io::CopyOptions::default(),
        )
        .await
        {
            Ok(_) => {
                let _ = tokio::fs::remove_file(file).await;
            }
            Err(e) => {
                tracing::warn!(error = %e, path = %file.display(), "could not keep the downloaded bytes for a retry")
            }
        }
    }
}

/// What happens to the staged source once `catalogue_staged_file` knows how it ends (027): a
/// copied source stays until the archive is recorded; a renamed one only exists again if a
/// failure puts it back.
struct Undo<'a> {
    staging_path: &'a Path,
    /// The bytes were copied, so `staging_path` still exists.
    copied: bool,
    /// An adopted file: the source is the user's only copy until a record exists.
    keep: bool,
    /// The caller wants the bytes back at `staging_path` on failure.
    restore: bool,
}

impl Undo<'_> {
    /// Drops the library-side bytes `file`. A renamed source goes back to `staging_path` when the
    /// caller asked for that; a copied one is still there, and is only removed when the caller
    /// wanted no bytes kept at all (as the pre-027 move would have left it).
    async fn failed(&self, file: &Path) {
        if self.copied {
            let _ = tokio::fs::remove_file(file).await;
            if !self.keep && !self.restore {
                let _ = tokio::fs::remove_file(self.staging_path).await;
            }
        } else {
            put_bytes_back(file, self.staging_path, self.restore).await;
        }
    }

    /// The archive is recorded: a copied source is redundant.
    async fn succeeded(&self) {
        if self.copied {
            let _ = tokio::fs::remove_file(self.staging_path).await;
        }
    }

    /// A content-hash duplicate: the staged bytes are not wanted, except an adopted file, whose
    /// caller decides.
    async fn rejected(&self) {
        if self.copied && !self.keep {
            let _ = tokio::fs::remove_file(self.staging_path).await;
        }
    }
}

/// Renames the flushed `.ingest-*` copy into its bucket and flushes the bucket directory, so the
/// record written next never points at a name a crash could lose (027 FR-003).
/// Creates the bucket directory itself (`fsutil::in_dir`): a prune of empty buckets can remove it
/// between creating it and the rename.
async fn rename_into_bucket(incoming: &Path, dest: &Path) -> Result<(), IngestDownloadError> {
    lanrurugi_storage::fsutil::in_dir(dest, || tokio::fs::rename(incoming, dest))
        .await
        .map_err(IngestDownloadError::Io)?;
    if let Some(parent) = dest.parent()
        && let Err(e) = lanrurugi_core::io::sync_dir(parent).await
    {
        let _ = tokio::fs::rename(dest, incoming).await;
        return Err(IngestDownloadError::Copy {
            path: dest.display().to_string(),
            source: lanrurugi_core::io::CopyError::Durability(e),
        });
    }
    Ok(())
}

/// The extension to keep on the hash-layout file, lowercased. The name carries no meaning any
/// more, but the extension still selects a container format when the archive is opened.
fn filename_extension(filename: &str) -> String {
    Path::new(filename)
        .extension()
        .and_then(|e| e.to_str())
        .unwrap_or_default()
        .to_ascii_lowercase()
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::io::Write as _;

    /// A real (if minimal) zip: the scanner dispatches the format by extension, but the page count
    /// heuristic still opens it, so a truncated header would fail ingestion for the wrong reason.
    fn staged_zip(dir: &std::path::Path, nonce: &str) -> std::path::PathBuf {
        let path = dir.join("staging-upload.zip");
        let mut writer = zip::ZipWriter::new(std::fs::File::create(&path).unwrap());
        writer
            .start_file("0001.jpg", zip::write::SimpleFileOptions::default())
            .unwrap();
        writer.write_all(b"\xff\xd8\xff\xd9").unwrap();
        // Both tests share a Redis; identical bytes would collide on the content hash.
        writer
            .start_file("note.txt", zip::write::SimpleFileOptions::default())
            .unwrap();
        writer.write_all(nonce.as_bytes()).unwrap();
        writer.finish().unwrap();
        path
    }

    async fn state_with_temp_dirs(root: &std::path::Path) -> Option<AppState> {
        let mut state = crate::plugins::tests::test_state().await?;
        state.library.archive_dir = root.join("content");
        state.library.temp_dir = root.join("temp");
        std::fs::create_dir_all(&state.library.archive_dir).unwrap();
        std::fs::create_dir_all(&state.library.temp_dir).unwrap();
        Some(state)
    }

    /// Spec 025 (D4, FR-006, FR-010, D7): a download with no metadata plugins is published as soon
    /// as it is catalogued; an upload stays hidden until its caller publishes after the second
    /// plugin pass; ingesting the same bytes again never hides the archive that already exists.
    #[tokio::test]
    async fn ingest_publishes_at_the_right_moment_and_never_hides_an_existing_archive() {
        let root = tempfile::tempdir().unwrap();
        let Some(state) = state_with_temp_dirs(root.path()).await else {
            return;
        };
        let lock = lanrurugi_storage::test_support::RedisTestLock::acquire(
            &state.redis.archive,
            "pending_visibility",
        )
        .await;

        let download = staged_zip(root.path(), &format!("vis-{}", uuid::Uuid::new_v4()));
        let done = catalogue_staged_file(
            &state,
            &download,
            "Download.zip",
            None,
            None,
            DuplicatePolicy::Reject,
            false,
            false,
            Publication::Now,
        )
        .await
        .expect("catalogued");
        assert!(done.is_new);
        assert!(
            !crate::visibility::is_pending(&state, &done.archive_id).await,
            "no plugins: published when the ingest returns"
        );

        let again = root.path().join("again.zip");
        std::fs::copy(
            lanrurugi_storage::paths::hash_layout_path(
                &state.library.archive_dir,
                &done.archive_id,
                "zip",
            ),
            &again,
        )
        .unwrap();
        let repeat = catalogue_staged_file(
            &state,
            &again,
            "Again.zip",
            None,
            None,
            DuplicatePolicy::Reject,
            false,
            false,
            Publication::Now,
        )
        .await;
        assert!(
            !crate::visibility::is_pending(&state, &done.archive_id).await,
            "a repeat ingest ({:?}) must not hide the existing archive",
            repeat.as_ref().map(|r| r.is_new)
        );

        let upload = staged_zip(root.path(), &format!("vis-up-{}", uuid::Uuid::new_v4()));
        let uploaded = catalogue_staged_file(
            &state,
            &upload,
            "Upload.zip",
            None,
            None,
            DuplicatePolicy::Reject,
            false,
            false,
            Publication::AfterUploadPass,
        )
        .await
        .expect("catalogued");
        assert!(
            crate::visibility::is_pending(&state, &uploaded.archive_id).await,
            "deferred: still hidden for the caller's second plugin pass"
        );
        crate::visibility::publish(&state, &uploaded.archive_id).await;
        assert!(!crate::visibility::is_pending(&state, &uploaded.archive_id).await);

        lock.release().await;
    }

    /// A file adopted at startup is the user's only copy: when cataloguing cannot finish, it must
    /// still be where the queue row points (review 应修 3). A destination that is already taken
    /// makes the ingest wait and then give up, which is the failure path without needing a Redis
    /// fault.
    #[tokio::test]
    async fn a_failed_adoption_keeps_the_staged_file_where_the_row_points() {
        let root = tempfile::tempdir().unwrap();
        let Some(state) = state_with_temp_dirs(root.path()).await else {
            return;
        };
        let staged = state.library.temp_dir.join("temp_deadbeef_Broken.zip");
        std::fs::write(&staged, b"PK\x03\x04 not really a zip").unwrap();
        // Occupy the content-addressed destination with a directory so the rename can never land.
        let id = lanrurugi_storage::id::size_aware_id(&staged).unwrap();
        let dest =
            lanrurugi_storage::paths::hash_layout_path(&state.library.archive_dir, &id, "zip");
        std::fs::create_dir_all(&dest).unwrap();
        let conflict = lanrurugi_storage::download_queue::PendingFilenameConflict {
            temp_path: staged.to_string_lossy().to_string(),
            original_filename: "Broken.zip".to_string(),
            existing_id: String::new(),
            crc32: "deadbeef".to_string(),
            staged_at: 0,
        };

        let outcome = super::adopt_pending_conflict(&state, &conflict).await;

        assert!(outcome.is_err(), "a blocked destination cannot be adopted");
        assert!(
            staged.exists(),
            "the staged file must survive a failed adoption"
        );
        assert_eq!(
            std::fs::read(&staged).unwrap(),
            b"PK\x03\x04 not really a zip",
            "the staged bytes must be intact"
        );
    }

    /// 027 US1: a copy that cannot be made leaves the source where it was and nothing in the library.
    #[tokio::test]
    async fn a_failed_copy_keeps_the_source_and_records_nothing() {
        let root = tempfile::tempdir().unwrap();
        let Some(mut state) = state_with_temp_dirs(root.path()).await else {
            return;
        };
        let staged = staged_zip(&state.library.temp_dir, "027-failed-copy");
        let bytes = std::fs::read(&staged).unwrap();
        let id = lanrurugi_storage::id::size_aware_id(&staged).unwrap();
        // A library "directory" that is a file: creating the `.ingest-*` copy fails for any user.
        let blocked = root.path().join("not-a-dir");
        std::fs::write(&blocked, b"x").unwrap();
        state.library.archive_dir = blocked;

        let outcome = catalogue_staged_file(
            &state,
            &staged,
            "Failed Copy.zip",
            None,
            None,
            DuplicatePolicy::Reject,
            false,
            true,
            Publication::Now,
        )
        .await;

        assert!(outcome.is_err());
        assert_eq!(
            std::fs::read(&staged).unwrap(),
            bytes,
            "the source is intact"
        );
        assert!(state
            .repos
            .archives
            .get(&ArchiveId(id))
            .await
            .unwrap()
            .is_none());
    }

    /// #300: an E-Hentai "still being prepared" page saved under the archive's `.zip` name.
    const PREPARING_PAGE: &str = "<!DOCTYPE html><html><head><title>Archiver</title><style>div{margin:0}</style></head><body><p>The file is already being processed. Please contact staff if it is not ready within a few minutes.</p><script>function gotonext(){document.location = \"/archive/1/x/2\";}</script></body></html>";

    #[test]
    fn a_web_page_reads_back_as_its_visible_text() {
        let excerpt = html_excerpt(PREPARING_PAGE.as_bytes()).unwrap();
        assert!(
            excerpt.starts_with("Archiver The file is already being processed."),
            "{excerpt}"
        );
        assert!(
            !excerpt.contains("gotonext") && !excerpt.contains("margin"),
            "{excerpt}"
        );
        assert_eq!(html_excerpt(b"PK\x03\x04 not a page"), None);
    }

    /// #300: a download that is not an archive is refused before anything is catalogued.
    #[tokio::test]
    async fn a_web_page_saved_as_a_zip_is_refused_before_cataloguing() {
        let root = tempfile::tempdir().unwrap();
        let Some(state) = state_with_temp_dirs(root.path()).await else {
            return;
        };
        let path = state.library.temp_dir.join("3313403_token.zip");
        std::fs::write(&path, PREPARING_PAGE).unwrap();
        let downloaded = crate::download_manager::stream::DownloadedFile {
            path: path.clone(),
            filename: "3313403_token.zip".into(),
            bytes_downloaded: PREPARING_PAGE.len() as u64,
            blake3: None,
        };

        let outcome = ingest_downloaded_file(&state, &downloaded, false, None, None).await;

        match outcome {
            Err(IngestDownloadError::NotAnArchive { page_excerpt, .. }) => {
                assert!(page_excerpt.unwrap().contains("already being processed"));
            }
            other => panic!("expected NotAnArchive, got {:?}", other.as_ref().err()),
        }
        let catalogued: Vec<_> = std::fs::read_dir(&state.library.archive_dir)
            .unwrap()
            .flatten()
            .collect();
        assert!(catalogued.is_empty(), "nothing reaches the library");
    }

    /// 027 US3: a copied file is checked against the fingerprint taken when it arrived.
    #[tokio::test]
    async fn a_copy_that_does_not_match_its_fingerprint_is_refused() {
        let root = tempfile::tempdir().unwrap();
        let Some(state) = state_with_temp_dirs(root.path()).await else {
            return;
        };
        let staged = staged_zip(&state.library.temp_dir, "027-corrupted");
        let id = lanrurugi_storage::id::size_aware_id(&staged).unwrap();
        let wrong = "0".repeat(64);

        // `keep_bytes_on_failure` forces the copy path, as across filesystems.
        let outcome = catalogue_staged_file(
            &state,
            &staged,
            "Corrupted.zip",
            Some(&wrong),
            None,
            DuplicatePolicy::Reject,
            true,
            false,
            Publication::Now,
        )
        .await;

        assert!(
            matches!(outcome, Err(IngestDownloadError::StagedCorrupted { .. })),
            "{:?}",
            outcome.as_ref().err()
        );
        assert!(staged.exists(), "the source is kept");
        assert!(state
            .repos
            .archives
            .get(&ArchiveId(id))
            .await
            .unwrap()
            .is_none());
        let leftovers: Vec<_> = std::fs::read_dir(&state.library.archive_dir)
            .unwrap()
            .flatten()
            .filter(|e| e.file_name().to_string_lossy().starts_with(".ingest-"))
            .collect();
        assert!(leftovers.is_empty(), "no copy is left behind");
    }

    /// 027 US3: the record carries the whole-file BLAKE3, whether the caller supplied it or the
    /// copy computed it.
    #[tokio::test]
    async fn a_catalogued_archive_records_its_fingerprint() {
        let root = tempfile::tempdir().unwrap();
        let Some(state) = state_with_temp_dirs(root.path()).await else {
            return;
        };
        let staged = staged_zip(&state.library.temp_dir, "027-fingerprint");
        let expected = blake3::hash(&std::fs::read(&staged).unwrap())
            .to_hex()
            .to_string();

        let done = catalogue_staged_file(
            &state,
            &staged,
            "Fingerprint.zip",
            Some(&expected),
            None,
            DuplicatePolicy::Reject,
            true,
            false,
            Publication::Now,
        )
        .await
        .unwrap();

        let record = state
            .repos
            .archives
            .get(&ArchiveId(done.archive_id.clone()))
            .await
            .unwrap()
            .unwrap();
        assert_eq!(record.blake3.as_deref(), Some(expected.as_str()));
        let on_disk = blake3::hash(&std::fs::read(&record.file).unwrap())
            .to_hex()
            .to_string();
        assert_eq!(on_disk, expected);
        assert!(
            !staged.exists(),
            "the copied source is removed once the archive is recorded"
        );
    }

    /// 027 SC-001 case 3: an ingest that died after renaming into the bucket but before writing the
    /// record leaves the bytes there; ingesting the same source again still ends with one record.
    #[tokio::test]
    async fn an_ingest_interrupted_before_its_record_completes_on_retry() {
        let root = tempfile::tempdir().unwrap();
        let Some(state) = state_with_temp_dirs(root.path()).await else {
            return;
        };
        let staged = staged_zip(&state.library.temp_dir, "027-interrupted");
        let id = lanrurugi_storage::id::size_aware_id(&staged).unwrap();
        let dest =
            lanrurugi_storage::paths::hash_layout_path(&state.library.archive_dir, &id, "zip");
        std::fs::create_dir_all(dest.parent().unwrap()).unwrap();
        std::fs::copy(&staged, &dest).unwrap();

        let done = catalogue_staged_file(
            &state,
            &staged,
            "Interrupted.zip",
            None,
            None,
            DuplicatePolicy::Reject,
            true,
            false,
            Publication::Now,
        )
        .await
        .unwrap();

        assert_eq!(done.archive_id, id);
        let record = state
            .repos
            .archives
            .get(&ArchiveId(id))
            .await
            .unwrap()
            .unwrap();
        assert_eq!(Path::new(&record.file), dest.as_path());
        assert!(record.blake3.is_some());
    }

    /// Two ingests of the same bytes must not race for the same destination (review 2026-11-10
    /// 应修 2): the second waits for the first, then reports the same archive, and neither leaves a
    /// `.ingest-` copy behind for the startup sweep to find hours later.
    #[tokio::test]
    async fn two_ingests_of_the_same_bytes_agree_on_one_archive() {
        let root = tempfile::tempdir().unwrap();
        let Some(state) = state_with_temp_dirs(root.path()).await else {
            return;
        };
        let first_staging = staged_zip(root.path(), "same-bytes");
        let second_staging = root.path().join("staging-second.zip");
        std::fs::copy(&first_staging, &second_staging).unwrap();

        let (first, second) = tokio::join!(
            catalogue_staged_file(
                &state,
                &first_staging,
                "First Copy.zip",
                None,
                None,
                DuplicatePolicy::Reject,
                false,
                false,
                Publication::Now,
            ),
            catalogue_staged_file(
                &state,
                &second_staging,
                "Second Copy.zip",
                None,
                None,
                DuplicatePolicy::Reject,
                false,
                false,
                Publication::Now,
            ),
        );

        let first = first.expect("the first ingest is catalogued");
        let second = second.expect("the second ingest rides on the first");
        assert_eq!(
            first.archive_id, second.archive_id,
            "identical bytes are one archive"
        );
        assert_eq!(
            [first.is_new, second.is_new]
                .iter()
                .filter(|new| **new)
                .count(),
            1,
            "exactly one of them created the record"
        );

        let leftovers: Vec<String> = std::fs::read_dir(&state.library.archive_dir)
            .unwrap()
            .filter_map(|entry| entry.ok())
            .map(|entry| entry.file_name().to_string_lossy().to_string())
            .filter(|name| name.starts_with(".ingest-"))
            .collect();
        assert!(leftovers.is_empty(), "left {leftovers:?} behind");
    }

    /// 020 FR-001/FR-004: the bytes land under their content id, the reader-visible title comes from
    /// the name the download carried, and the original filename survives in the sidecar.
    #[tokio::test]
    async fn a_download_lands_on_its_content_id_with_its_title_and_a_sidecar() {
        let root = tempfile::tempdir().unwrap();
        let Some(state) = state_with_temp_dirs(root.path()).await else {
            return;
        };
        let staging = staged_zip(root.path(), "first");

        let ingested = catalogue_staged_file(
            &state,
            &staging,
            "Some Title [DL版].zip",
            None,
            Some("https://example.org/file"),
            DuplicatePolicy::Reject,
            false,
            false,
            Publication::Now,
        )
        .await
        .expect("the download is catalogued");

        assert!(ingested.is_new);
        assert!(!staging.exists(), "the staging file moved into the library");

        let archive = state
            .repos
            .archives
            .get(&lanrurugi_core::ids::ArchiveId::from(
                ingested.archive_id.clone(),
            ))
            .await
            .unwrap()
            .expect("a record was written");
        let expected = lanrurugi_storage::paths::hash_layout_path(
            &state.library.archive_dir,
            &ingested.archive_id,
            "zip",
        );
        assert_eq!(std::path::Path::new(&archive.file), expected);
        assert!(expected.exists());
        assert_eq!(archive.name, "Some Title [DL版]");
        assert_eq!(archive.title, "Some Title");

        let sidecar =
            lanrurugi_storage::sidecar::read(&state.library.archive_dir, &ingested.archive_id)
                .expect("the sidecar travels with the archive");
        assert_eq!(sidecar.original_filename, "Some Title [DL版].zip");
        assert_eq!(sidecar.title, "Some Title");
    }

    /// 020 FR-001: a name no filesystem accepts is no longer a reason to fail an ingest — the
    /// library path is derived from the bytes, and only the record keeps the long title.
    #[tokio::test]
    async fn a_name_longer_than_any_filesystem_allows_still_ingests() {
        let root = tempfile::tempdir().unwrap();
        let Some(state) = state_with_temp_dirs(root.path()).await else {
            return;
        };
        let staging = staged_zip(root.path(), "second");
        let long = format!("{}.zip", "長い名前 ".repeat(40));

        let ingested = catalogue_staged_file(
            &state,
            &staging,
            &long,
            None,
            None,
            DuplicatePolicy::Reject,
            false,
            false,
            Publication::Now,
        )
        .await
        .expect("the title length is not the filename length");

        let archive = state
            .repos
            .archives
            .get(&lanrurugi_core::ids::ArchiveId::from(
                ingested.archive_id.clone(),
            ))
            .await
            .unwrap()
            .expect("a record was written");
        assert!(archive.name.len() > 255);
        assert_eq!(archive.file.rsplit('/').next().unwrap().len(), 44);
    }

    /// 020 adoption pass: a queue row parked by a pre-020 build (waiting for a filename decision)
    /// is catalogued by its bytes on the next start. The same bytes arriving twice must not create a
    /// second archive, and the second staged copy is discarded rather than left in the temp dir.
    #[tokio::test]
    async fn a_legacy_pending_conflict_is_adopted_by_content_once() {
        let root = tempfile::tempdir().unwrap();
        let Some(state) = state_with_temp_dirs(root.path()).await else {
            return;
        };
        let conflict =
            |path: &std::path::Path| lanrurugi_storage::download_queue::PendingFilenameConflict {
                temp_path: path.to_string_lossy().into_owned(),
                original_filename: "Legacy Title [DL版].zip".to_string(),
                existing_id: String::new(),
                crc32: "deadbeef".to_string(),
                staged_at: 0,
            };

        let first = staged_zip(root.path(), "legacy");
        let id = adopt_pending_conflict(&state, &conflict(&first))
            .await
            .expect("catalogued");
        assert!(!first.exists());
        let archive = state
            .repos
            .archives
            .get(&lanrurugi_core::ids::ArchiveId::from(id.clone()))
            .await
            .unwrap()
            .expect("a record was written");
        assert_eq!(archive.name, "Legacy Title [DL版]");
        assert_eq!(archive.title, "Legacy Title");

        // The same bytes staged again resolve to the archive that already holds them.
        // A byte-identical copy of what the library holds: a second `staged_zip` call would embed a
        // different zip mtime and so hash differently, which is not the case under test.
        let staged_dir = root.path().join("again");
        std::fs::create_dir_all(&staged_dir).unwrap();
        let second = staged_dir.join("staging-upload.zip");
        std::fs::copy(&archive.file, &second).unwrap();
        let same = adopt_pending_conflict(&state, &conflict(&second))
            .await
            .expect("already catalogued");
        assert_eq!(same, id);
        assert!(!second.exists(), "the duplicate staged copy is discarded");
    }

    /// 020 FR-003: a name that is nothing but release markers must not end up with an empty title —
    /// the filename is the fallback, brackets and all, because an empty title is unsearchable.
    #[tokio::test]
    async fn a_name_made_only_of_release_markers_keeps_a_non_empty_title() {
        let root = tempfile::tempdir().unwrap();
        let Some(state) = state_with_temp_dirs(root.path()).await else {
            return;
        };
        let staging = staged_zip(root.path(), "markers-only");

        let ingested = catalogue_staged_file(
            &state,
            &staging,
            "[DL版] (中国翻訳).zip",
            None,
            None,
            DuplicatePolicy::Reject,
            false,
            false,
            Publication::Now,
        )
        .await
        .expect("catalogued");
        let archive = state
            .repos
            .archives
            .get(&lanrurugi_core::ids::ArchiveId::from(ingested.archive_id))
            .await
            .unwrap()
            .expect("a record was written");
        assert_eq!(archive.name, "[DL版] (中国翻訳)");
        assert_eq!(archive.title, archive.name, "an empty title is unusable");
    }
    /// 029 FR-005: skipping the plugin whose answer the queue row already carries must still land
    /// that answer on the archive — the round trip is what is being skipped, not its result.
    #[tokio::test]
    async fn a_skipped_plugin_still_contributes_its_preview_title_and_tags() {
        let root = tempfile::tempdir().unwrap();
        let Some(state) = state_with_temp_dirs(root.path()).await else {
            return;
        };
        let _lock = lanrurugi_storage::test_support::RedisTestLock::acquire(
            &state.redis.archive,
            "preview_metadata",
        )
        .await;

        let download = staged_zip(root.path(), &format!("preview-{}", uuid::Uuid::new_v4()));
        let done = catalogue_staged_file(
            &state,
            &download,
            "Preview.zip",
            None,
            None,
            DuplicatePolicy::Reject,
            false,
            false,
            Publication::Now,
        )
        .await
        .expect("catalogued");
        // A catalogued file's own title is derived from the filename; the preview must replace it.
        state
            .repos
            .archives
            .update(
                &lanrurugi_core::ids::ArchiveId(done.archive_id.clone()),
                |archive| {
                    archive.title = "from-the-filename".to_string();
                    // Every stored archive keeps a `date_added:` (the repository adds one if missing).
                    archive.tags = "date_added:1000,language:japanese,artist:existing".into();
                },
            )
            .await
            .unwrap();

        let preview = serde_json::json!({
            "title": "Plugin Title",
            // `artist:existing` is already on the archive: the merge keeps one copy.
            "tags": "artist:existing,language:english",
        });
        apply_preview_metadata(&state, done.archive_id.as_str(), &preview).await;

        let record = state
            .repos
            .archives
            .get(&lanrurugi_core::ids::ArchiveId(done.archive_id.clone()))
            .await
            .unwrap()
            .expect("the archive is still there");
        assert_eq!(record.title, "Plugin Title");
        assert_eq!(
            record.tags.as_string(),
            "date_added:1000,language:japanese,artist:existing,language:english"
        );
    }
}

/// Removes `.ingest-*` staging copies a crash left in the library root. Ingestion renames the copy
/// into its bucket within the same call, so anything old enough to be here is dead weight — and
/// because the name starts with a dot, no scan will ever pick it up either.
pub async fn sweep_stale_ingest_copies(library: &Path, older_than: std::time::Duration) -> usize {
    let Ok(mut entries) = tokio::fs::read_dir(library).await else {
        return 0;
    };
    let now = std::time::SystemTime::now();
    let mut removed = 0usize;
    while let Ok(Some(entry)) = entries.next_entry().await {
        let name = entry.file_name();
        let Some(name) = name.to_str() else { continue };
        if !name.starts_with(".ingest-") {
            continue;
        }
        let Ok(metadata) = entry.metadata().await else {
            continue;
        };
        let old_enough = metadata
            .modified()
            .ok()
            .and_then(|mtime| now.duration_since(mtime).ok())
            .map(|age| age >= older_than)
            .unwrap_or(false);
        if old_enough && tokio::fs::remove_file(entry.path()).await.is_ok() {
            removed += 1;
        }
    }
    removed
}

/// Keeps the download URL's `source:` tag on a record another path already catalogued — the file
/// watcher can ingest the same bytes concurrently (the download manager renames into the library
/// before cataloguing), and when the watcher's catalogue wins this call's own fixup never runs.
async fn stamp_source_tag(state: &AppState, archive_id: &str, source_url: Option<&str>) {
    let Some(source_url) = source_url else {
        return;
    };
    let source_tag = format!("source:{}", crate::plugins::trim_url(source_url));
    let updated = state
        .repos
        .archives
        .update_then(
            &ArchiveId(archive_id.to_string()),
            |archive| {
                archive.primary_source = Some(crate::plugins::trim_url(source_url));
                if archive.tags.contains(&source_tag) {
                    return;
                }
                archive.tags.merge_from(&source_tag);
            },
            |old, new| crate::archives::reindex_title_and_tags(state, old, new),
        )
        .await;
    match updated {
        Ok(Some(archive)) => crate::download_sources::sync_sidecar_primary(state, &archive).await,
        Ok(None) => {}
        Err(e) => tracing::warn!(archive_id, error = %e, "failed to stamp the download source tag"),
    }
}

#[cfg(test)]
mod sweep_tests {
    use super::*;

    #[tokio::test]
    async fn only_old_dot_ingest_copies_are_removed() {
        let tmp = tempfile::tempdir().unwrap();
        let stale = tmp.path().join(".ingest-abc");
        let fresh = tmp.path().join(".ingest-fresh");
        let keep = tmp.path().join("real.zip");
        for path in [&stale, &fresh, &keep] {
            std::fs::write(path, b"x").unwrap();
        }
        // Backdate the stale one past the threshold; the rest must survive.
        let old = std::time::SystemTime::now() - std::time::Duration::from_secs(7200);
        std::fs::File::options()
            .write(true)
            .open(&stale)
            .unwrap()
            .set_modified(old)
            .unwrap();

        let removed =
            sweep_stale_ingest_copies(tmp.path(), std::time::Duration::from_secs(3600)).await;
        assert_eq!(removed, 1);
        assert!(!stale.exists());
        assert!(fresh.exists());
        assert!(keep.exists());
    }
    #[test]
    fn a_download_without_an_extension_is_named_after_its_bytes() {
        let dir = tempfile::tempdir().unwrap();
        let original = dir.path().join("some name");
        std::fs::write(&original, b"PK\x03\x04rest").unwrap();
        let mut path = original.clone();
        let mut name = "some name".to_string();

        repair_supported_extension(&mut path, &mut name).unwrap();

        assert_eq!(name, "some name.zip");
        assert!(path.exists(), "the renamed file is where the caller looks");
        assert!(!original.exists(), "the old name is gone, not copied");
    }

    #[test]
    fn a_download_with_a_supported_extension_is_left_alone() {
        let dir = tempfile::tempdir().unwrap();
        let original = dir.path().join("archive.cbz");
        std::fs::write(&original, b"PK\x03\x04rest").unwrap();
        let mut path = original.clone();
        let mut name = "archive.cbz".to_string();

        repair_supported_extension(&mut path, &mut name).unwrap();

        assert_eq!(path, original);
        assert_eq!(name, "archive.cbz");
    }
}
