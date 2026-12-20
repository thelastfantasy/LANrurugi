//! Within-archive duplicate page check (`GET /archives/{id}/duplicate-pages`) and the explicit
//! delete-and-overwrite step (`POST /archives/{id}/duplicate-pages/delete`).
//!
//! Reuses the shared page fingerprint cache (031): the archive directory gives every page's size
//! and (for zip) CRC32, then pages that could be byte-identical are confirmed with SHA-1. Pages
//! that are not byte-identical are also compared by picture fingerprint, so the same page kept at
//! another resolution or re-encoding is still found. Removing pages is a separate request that
//! rewrites and replaces the archive and inherits its marks through `crate::archive_replace`. A
//! TANK_ id checks every live member archive separately (pages are never compared across
//! archives) and cannot be rewritten directly.

use std::collections::{HashMap, HashSet};
use std::path::Path;
use std::time::Duration;

use axum::extract::{Path as UrlPath, Query, State};
use axum::http::StatusCode;
use axum::response::sse::{Event, KeepAlive, Sse};
use axum::response::{IntoResponse, Response};
use axum::routing::{get, post};
use axum::{Extension, Json, Router};
use lanrurugi_core::entities::PageIdentity;
use lanrurugi_core::ids::ArchiveId;
use lanrurugi_scanner::archive_format;
use lanrurugi_scanner::duplicate_cache::StampedJsonCache;
use lanrurugi_scanner::fingerprints::{FingerprintStore, PageFingerprint};
use lanrurugi_scanner::page_duplicates::{DuplicateGroup, PictureMatcher};
#[cfg(test)]
use lanrurugi_scanner::page_duplicates::{DuplicatePage, DuplicateReason};
use lanrurugi_scanner::pipeline::{DuplicatePolicy, IngestOptions, IngestOutcome};
use serde::{Deserialize, Serialize};
use serde_json::json;
use tokio::sync::{broadcast, mpsc};
use tokio_stream::wrappers::BroadcastStream;
use tokio_stream::StreamExt;

use crate::archive_replace::{ExactPages, Replacement};
use crate::common::{error, ok};
use crate::AppState;

const OPERATION: &str = "duplicate_pages";

pub fn router() -> Router<AppState> {
    Router::new()
        .route(
            "/archives/{id}/duplicate-pages",
            get(get_duplicate_pages).delete(clear_duplicate_pages),
        )
        .route(
            "/archives/{id}/duplicate-pages/delete",
            post(delete_duplicate_pages),
        )
        .route(
            "/archives/{id}/duplicate-pages/delete-batch",
            post(delete_duplicate_pages_batch),
        )
        .route(
            "/archives/{id}/duplicate-pages/delete-batch/stream",
            get(delete_duplicate_pages_batch_stream),
        )
}

#[derive(Debug, Deserialize)]
struct DeleteDuplicatePagesBody {
    /// 1-based page numbers to delete, as reported by the GET endpoint.
    pages: Vec<u32>,
}

#[derive(Debug, Deserialize)]
struct DeleteDuplicatePagesBatchBody {
    archives: Vec<DeleteDuplicatePagesBatchTarget>,
}

#[derive(Debug, Deserialize)]
struct DeleteDuplicatePagesBatchTarget {
    archive_id: String,
    /// 1-based page numbers to delete from this archive.
    pages: Vec<u32>,
}

#[cfg(test)]
type DuplicatePageJson = DuplicatePage;
type DuplicateGroupJson = DuplicateGroup;

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
struct ArchiveDuplicatePagesJson {
    archive_id: String,
    title: String,
    page_count: u32,
    duplicate_group_count: usize,
    extra_page_count: usize,
    extra_bytes: u64,
    /// Sum of every page's uncompressed size in this archive: lets the UI preview the rewritten
    /// archive's approximate size as duplicate pages are selected (`total_bytes - extra_bytes`).
    total_bytes: u64,
    groups: Vec<DuplicateGroupJson>,
}

/// Bumped when the duplicate grouping algorithm or [`ArchiveDuplicatePagesJson`] shape changes.
const DUPLICATE_PAGES_CACHE_VERSION: u32 = 1;

/// Per-archive duplicate-page inspection report cache, stored next to the page fingerprints so it
/// dies with the archive's file identity (length + mtime) and the cache directory.
struct DuplicatePagesCache {
    store: StampedJsonCache,
}

impl DuplicatePagesCache {
    fn new(cache_dir: &Path) -> Self {
        Self {
            store: StampedJsonCache::new(cache_dir, "duplicate-pages"),
        }
    }

    fn load(&self, id: &str, archive: &Path, title: &str) -> Option<ArchiveDuplicatePagesJson> {
        let mut report = self.store.load::<ArchiveDuplicatePagesJson>(
            id,
            archive,
            DUPLICATE_PAGES_CACHE_VERSION,
        )?;
        report.title = title.to_string();
        Some(report)
    }

    fn save(&self, id: &str, archive: &Path, report: &ArchiveDuplicatePagesJson) {
        self.store
            .save(id, archive, DUPLICATE_PAGES_CACHE_VERSION, report);
    }

    fn remove(&self, id: &str) {
        self.store.remove(id);
    }

    fn prune(&self, keep: &HashSet<String>, settle: Duration) -> usize {
        self.store.prune(keep, settle)
    }
}

/// Drops an archive's cached duplicate-page report; absent is fine.
pub(crate) fn invalidate_cache(cache_dir: &Path, id: &str) {
    DuplicatePagesCache::new(cache_dir).remove(id);
}

/// Removes reports of archives no longer in `keep`; mirrors the fingerprint cache's startup prune.
pub fn prune_cache(cache_dir: &Path, keep: &HashSet<String>, settle: Duration) -> usize {
    DuplicatePagesCache::new(cache_dir).prune(keep, settle)
}

#[derive(Debug, Deserialize)]
struct DuplicatePagesQuery {
    /// `false` answers from earlier scans only; archives never scanned come back in `unchecked`.
    #[serde(default = "default_scan")]
    scan: bool,
}

fn default_scan() -> bool {
    true
}

/// The archives a duplicate-page check covers, as (id, title, file): the archive itself, or every
/// live member of a Tankoubon. Books are skipped: their pages are rendered, not stored.
async fn check_targets(
    state: &AppState,
    id: &str,
) -> Result<Vec<(String, String, String)>, (StatusCode, String)> {
    let mut targets: Vec<(String, String, String)> = Vec::new();
    let grouping = match state.repos.groupings.get_if_tank(id).await {
        Ok(grouping) => grouping,
        Err(e) => return Err((StatusCode::INTERNAL_SERVER_ERROR, e.to_string())),
    };
    if let Some(grouping) = grouping {
        for member in grouping.archives {
            let Ok(Some(archive)) = state.repos.archives.get(&member).await else {
                continue;
            };
            if archive.file.is_empty() || archive_format::is_book(Path::new(&archive.file)) {
                continue;
            }
            targets.push((
                member.as_str().to_string(),
                archive.title.clone(),
                archive.file.clone(),
            ));
        }
    } else {
        let archive_id = ArchiveId::from(id.to_string());
        let archive = match state.repos.archives.get(&archive_id).await {
            Ok(Some(archive)) => archive,
            Ok(None) => return Err((StatusCode::NOT_FOUND, format!("{id} does not exist."))),
            Err(e) => return Err((StatusCode::INTERNAL_SERVER_ERROR, e.to_string())),
        };
        if !archive.file.is_empty() && !archive_format::is_book(Path::new(&archive.file)) {
            targets.push((id.to_string(), archive.title, archive.file));
        }
    }
    Ok(targets)
}

async fn get_duplicate_pages(
    State(state): State<AppState>,
    UrlPath(id): UrlPath<String>,
    Query(query): Query<DuplicatePagesQuery>,
) -> Response {
    let running_job_id = state
        .duplicate_delete_progress_tx
        .lock()
        .await
        .get(&id)
        .map(|(_, job_id)| job_id.clone());
    let running = running_job_id.is_some();
    let targets = match check_targets(&state, &id).await {
        Ok(targets) => targets,
        Err((status, message)) => return error(status, OPERATION, message),
    };

    let store = FingerprintStore::new(&state.library.cache_dir);
    let cache = DuplicatePagesCache::new(&state.library.cache_dir);
    let scan = query.scan;
    let inspected = tokio::task::spawn_blocking(move || {
        let mut reports = Vec::with_capacity(targets.len());
        let mut unchecked = Vec::new();
        for (archive_id, title, file) in targets {
            let path = Path::new(&file);
            if let Some(report) = cache.load(&archive_id, path, &title) {
                reports.push(report);
                continue;
            }
            if !scan {
                unchecked.push(json!({ "archive_id": archive_id, "title": title }));
                continue;
            }
            match inspect_archive(&store, &archive_id, &title, path) {
                Ok(report) => {
                    cache.save(&archive_id, path, &report);
                    reports.push(report);
                }
                Err(e) => tracing::warn!(archive = %archive_id, error = %e, "could not check duplicate pages"),
            }
        }
        (reports, unchecked)
    })
    .await;
    let (archives, unchecked) = match inspected {
        Ok(found) => found,
        Err(e) => return error(StatusCode::INTERNAL_SERVER_ERROR, OPERATION, e.to_string()),
    };
    // Keep the searchable "has duplicate pages" property in step with what this inspection found.
    for report in &archives {
        let id = ArchiveId::from(report.archive_id.as_str());
        if let Ok(Some(current)) = state.repos.archives.get(&id).await {
            let has = report.duplicate_group_count > 0;
            if current.has_duplicate_pages != has {
                let _ = state
                    .lifecycle
                    .update_archive(&id, move |a| a.has_duplicate_pages = has)
                    .await;
            }
        }
    }
    let total_groups: usize = archives.iter().map(|r| r.duplicate_group_count).sum();
    let total_extra_pages: usize = archives.iter().map(|r| r.extra_page_count).sum();
    let total_extra_bytes: u64 = archives.iter().map(|r| r.extra_bytes).sum();
    ok(
        OPERATION,
        [
            ("archives", json!(archives)),
            ("unchecked", json!(unchecked)),
            ("total_groups", json!(total_groups)),
            ("total_extra_pages", json!(total_extra_pages)),
            ("total_extra_bytes", json!(total_extra_bytes)),
            ("running", json!(running)),
            ("running_job_id", json!(running_job_id)),
        ],
    )
}

/// `DELETE /archives/{id}/duplicate-pages`: forgets the scan results and drops the "has duplicate
/// pages" mark, for pages the user does not consider duplicates. Nothing is rescanned until asked.
async fn clear_duplicate_pages(
    State(state): State<AppState>,
    UrlPath(id): UrlPath<String>,
) -> Response {
    let targets = match check_targets(&state, &id).await {
        Ok(targets) => targets,
        Err((status, message)) => return error(status, OPERATION, message),
    };
    let cache = DuplicatePagesCache::new(&state.library.cache_dir);
    for (archive_id, _, _) in &targets {
        cache.remove(archive_id);
        let archive_id = ArchiveId::from(archive_id.as_str());
        if let Ok(Some(current)) = state.repos.archives.get(&archive_id).await
            && current.has_duplicate_pages
            && let Err(e) = state
                .lifecycle
                .update_archive(&archive_id, |a| a.has_duplicate_pages = false)
                .await
        {
            return error(StatusCode::INTERNAL_SERVER_ERROR, OPERATION, e.to_string());
        }
    }
    ok(OPERATION, [("cleared", json!(targets.len()))])
}

/// Groups the archive's own pages into exact byte-duplicate sets. SHA-1 is only computed for pages
/// that share a size (and CRC32 when every entry in that size group has one), so ordinary archives
/// do no decompression at all.
fn inspect_archive(
    store: &FingerprintStore,
    archive_id: &str,
    title: &str,
    path: &Path,
) -> Result<ArchiveDuplicatePagesJson, String> {
    let fp = store
        .layer1(archive_id, path)
        .map_err(|e| format!("could not read page directory: {e}"))?;
    let pages = fp.pages;
    let groups = duplicate_groups(store, archive_id, path, &pages)?;
    let extra_page_count: usize = groups.iter().map(|g| g.duplicates.len()).sum();
    let extra_bytes: u64 = groups
        .iter()
        .flat_map(|g| g.duplicates.iter())
        .map(|p| p.size)
        .sum();
    let total_bytes: u64 = pages.iter().map(|p| p.size.unwrap_or(0)).sum();
    Ok(ArchiveDuplicatePagesJson {
        archive_id: archive_id.to_string(),
        title: title.to_string(),
        page_count: pages.len() as u32,
        duplicate_group_count: groups.len(),
        extra_page_count,
        extra_bytes,
        total_bytes,
        groups,
    })
}

struct AnchoringMatcher;

impl PictureMatcher for AnchoringMatcher {
    fn is_current(&self, raw: &str) -> bool {
        crate::page_relocate::picture_is_current(raw)
    }

    fn compute(&self, bytes: &[u8]) -> Option<lanrurugi_scanner::fingerprints::PagePicture> {
        crate::page_relocate::picture_details(bytes)
    }
}

fn duplicate_groups(
    store: &FingerprintStore,
    archive_id: &str,
    path: &Path,
    pages: &[PageFingerprint],
) -> Result<Vec<DuplicateGroupJson>, String> {
    lanrurugi_scanner::page_duplicates::duplicate_groups(
        store,
        archive_id,
        path,
        pages,
        &AnchoringMatcher,
    )
    .map_err(|e| e.to_string())
}

#[derive(Debug, Clone, Serialize)]
struct DeleteDuplicatePagesResult {
    archive_id: String,
    previous_archive_id: String,
    page_count: u32,
    removed_page_count: usize,
    removed_pages: Vec<u32>,
}

/// Rewrites an archive without the selected duplicate pages and catalogues the result as a new
/// archive, carrying over the old record's metadata, bookmarks, stamps, reading progress, ToC and
/// category/Tankoubon memberships.
fn send_archive_delete_progress(
    sender: &Option<mpsc::UnboundedSender<serde_json::Value>>,
    archive_id: &str,
    title: &str,
    progress: f32,
    stage: &str,
    done: Option<usize>,
    total: Option<usize>,
) {
    if let Some(tx) = sender {
        let _ = tx.send(json!({
            "progress": progress.clamp(0.0, 1.0),
            "stage": stage,
            "done": done,
            "total": total,
            "archive_id": archive_id,
            "title": title,
        }));
    }
}

async fn delete_duplicate_pages_for_archive(
    state: &AppState,
    id: &str,
    pages: &[u32],
    auth: Option<&crate::auth_context::AuthContext>,
    progress: Option<mpsc::UnboundedSender<serde_json::Value>>,
) -> Result<DeleteDuplicatePagesResult, (StatusCode, String)> {
    if lanrurugi_storage::repository::is_tank_id(id) {
        return Err((
            StatusCode::BAD_REQUEST,
            "duplicate pages of a Tankoubon are deleted per member archive".to_string(),
        ));
    }
    let old_id = ArchiveId::from(id.to_string());
    let old = match state.repos.archives.get(&old_id).await {
        Ok(Some(archive)) => archive,
        Ok(None) => return Err((StatusCode::NOT_FOUND, format!("{id} does not exist."))),
        Err(e) => return Err((StatusCode::INTERNAL_SERVER_ERROR, e.to_string())),
    };
    if old.file.is_empty() || archive_format::is_book(Path::new(&old.file)) {
        return Err((
            StatusCode::BAD_REQUEST,
            "this archive has no pages that can be rewritten".to_string(),
        ));
    }

    let title = old.title.clone();
    let inspect_id = old_id.as_str().to_string();
    let old_total = old.pagecount as usize;
    send_archive_delete_progress(
        &progress,
        &inspect_id,
        &title,
        0.05,
        "inspecting",
        Some(0),
        Some(old_total),
    );
    let cache_dir = state.library.cache_dir.clone();
    let old_file = old.file.clone();
    let progress_analysis = progress.clone();
    let title_analysis = title.clone();
    let id_analysis = inspect_id.clone();
    let analysis = tokio::task::spawn_blocking(
        move || -> Result<(Vec<String>, Vec<DuplicateGroupJson>), String> {
            let store = FingerprintStore::new(&cache_dir);
            let path = Path::new(&old_file);
            let fp = store
                .layer1(&id_analysis, path)
                .map_err(|e| format!("could not read page directory: {e}"))?;
            send_archive_delete_progress(
                &progress_analysis,
                &id_analysis,
                &title_analysis,
                0.07,
                "inspecting",
                Some(fp.pages.len()),
                Some(fp.pages.len()),
            );
            let groups = duplicate_groups(&store, &id_analysis, path, &fp.pages)?;
            Ok((fp.pages.into_iter().map(|p| p.name).collect(), groups))
        },
    )
    .await;
    let (old_pages, groups) = match analysis {
        Ok(Ok(v)) => v,
        Ok(Err(e)) => return Err((StatusCode::INTERNAL_SERVER_ERROR, e)),
        Err(e) => return Err((StatusCode::INTERNAL_SERVER_ERROR, e.to_string())),
    };
    let plan = match plan_removal(&old_pages, &groups, pages) {
        Ok(plan) => plan,
        Err(e) => return Err((StatusCode::BAD_REQUEST, e)),
    };
    let kept_pages = old_pages.len().saturating_sub(pages.len());
    send_archive_delete_progress(
        &progress,
        &inspect_id,
        &title,
        0.10,
        "inspecting",
        Some(old_pages.len()),
        Some(old_pages.len()),
    );

    // Read everything the old record carries before anything is changed.
    let replacement = Replacement::capture_rewrite(state, old.clone()).await;

    // Rewrite into a temporary zip outside the library, then place and catalogue it.
    let stamp = std::time::SystemTime::now()
        .duration_since(std::time::UNIX_EPOCH)
        .map(|d| d.as_nanos())
        .unwrap_or(0);
    let temp_path = state
        .library
        .temp_dir
        .join(format!("dedup-{}-{stamp}.zip", old_id.as_str()));
    let source_path = Path::new(&old.file).to_path_buf();
    let removed_names = plan.removed_names.clone();
    let temp_for_rewrite = temp_path.clone();
    send_archive_delete_progress(
        &progress,
        &inspect_id,
        &title,
        0.12,
        "rewriting",
        Some(0),
        Some(kept_pages),
    );
    let progress_rewrite = progress.clone();
    let id_rewrite = inspect_id.clone();
    let title_rewrite = title.clone();
    let rewritten = tokio::task::spawn_blocking(move || {
        let mut last_sent = 0usize;
        let pages = archive_format::rewrite_archive_without_with_progress(
            &source_path,
            &temp_for_rewrite,
            &removed_names,
            |done, total| {
                let step = (total / 50).max(1);
                if done == total || done.saturating_sub(last_sent) >= step {
                    last_sent = done;
                    let frac = if total > 0 {
                        done as f32 / total as f32
                    } else {
                        0.0
                    };
                    send_archive_delete_progress(
                        &progress_rewrite,
                        &id_rewrite,
                        &title_rewrite,
                        0.12 + 0.43 * frac.clamp(0.0, 1.0),
                        "rewriting",
                        Some(done),
                        Some(total),
                    );
                }
            },
        )
        .map_err(|e| e.to_string())?;
        let new_id =
            lanrurugi_storage::id::size_aware_id(&temp_for_rewrite).map_err(|e| e.to_string())?;
        Ok::<_, String>((pages, new_id))
    })
    .await;
    let (new_pages, new_id_str) = match rewritten {
        Ok(Ok(v)) => v,
        Ok(Err(e)) => {
            let _ = lanrurugi_storage::fsutil::remove_file_if_exists(&temp_path).await;
            return Err((StatusCode::INTERNAL_SERVER_ERROR, e));
        }
        Err(e) => {
            let _ = lanrurugi_storage::fsutil::remove_file_if_exists(&temp_path).await;
            return Err((StatusCode::INTERNAL_SERVER_ERROR, e.to_string()));
        }
    };
    if new_pages.len() + pages.len() != old_pages.len()
        || new_pages.iter().any(|p| plan.removed_names.contains(p))
    {
        let _ = lanrurugi_storage::fsutil::remove_file_if_exists(&temp_path).await;
        return Err((
            StatusCode::INTERNAL_SERVER_ERROR,
            "rewritten archive does not match the selected pages".to_string(),
        ));
    }
    let new_id = ArchiveId::from(new_id_str);
    if new_id == old_id {
        let _ = lanrurugi_storage::fsutil::remove_file_if_exists(&temp_path).await;
        return Err((
            StatusCode::BAD_REQUEST,
            "no pages would be removed".to_string(),
        ));
    }
    // Hold the content lock across the existence check, placement and ingestion: checking before
    // taking it lets a concurrent rewrite of the same remaining pages overwrite the winner.
    let _content_guard = lanrurugi_scanner::pipeline::content_lock(new_id.as_str()).await;
    if matches!(state.repos.archives.get(&new_id).await, Ok(Some(_))) {
        let _ = lanrurugi_storage::fsutil::remove_file_if_exists(&temp_path).await;
        return Err((
            StatusCode::CONFLICT,
            "an archive with the remaining pages already exists".to_string(),
        ));
    }
    send_archive_delete_progress(
        &progress,
        &inspect_id,
        &title,
        0.55,
        "ingesting",
        Some(0),
        Some(1),
    );
    let extension = if old.file.to_ascii_lowercase().ends_with(".cbz") {
        "cbz"
    } else {
        "zip"
    };
    let dest = lanrurugi_storage::paths::hash_layout_path(
        &state.library.archive_dir,
        new_id.as_str(),
        extension,
    );
    let copy_options = lanrurugi_core::io::CopyOptions {
        strict_verify: crate::settings::read_ingest_strict_verify(state).await,
    };
    let placed = lanrurugi_storage::fsutil::in_dir(&dest, || {
        let (from, to) = (temp_path.clone(), dest.clone());
        async move {
            crate::download_manager::place_into_library(&from, &to, false, &copy_options)
                .await
                .map_err(|e| match e {
                    lanrurugi_core::io::CopyError::Io(inner) => inner,
                    other => std::io::Error::other(other.to_string()),
                })
        }
    })
    .await;
    if let Err(e) = placed {
        let _ = lanrurugi_storage::fsutil::remove_file_if_exists(&temp_path).await;
        return Err((StatusCode::INTERNAL_SERVER_ERROR, e.to_string()));
    }
    if matches!(placed, Ok(crate::download_manager::Placed::Copied(_))) {
        let _ = lanrurugi_storage::fsutil::remove_file_if_exists(&temp_path).await;
    }
    send_archive_delete_progress(
        &progress,
        &inspect_id,
        &title,
        0.66,
        "ingesting",
        Some(0),
        Some(1),
    );
    let ingest = lanrurugi_scanner::pipeline::ingest_file_with_policy(
        &state.lifecycle,
        &state.redis.config,
        &state.library.thumb_dir,
        &dest,
        IngestOptions {
            duplicate_policy: DuplicatePolicy::Reject,
            intended_filename: None,
            title_filename: None,
            defer_file_path: false,
            locked: true,
            blake3: None,
            origin: None,
        },
    )
    .await;
    let ingested_ok = match ingest {
        Ok(IngestOutcome::Catalogued { id })
        | Ok(IngestOutcome::Unchanged { id })
        | Ok(IngestOutcome::Rekeyed { new_id: id, .. })
            if id == new_id =>
        {
            true
        }
        Ok(IngestOutcome::Rejected { .. }) => {
            if !matches!(state.repos.archives.get(&new_id).await, Ok(Some(_))) {
                let _ = lanrurugi_storage::fsutil::remove_file_if_exists(&dest).await;
            }
            return Err((
                StatusCode::CONFLICT,
                "an archive with the remaining pages already exists".to_string(),
            ));
        }
        Ok(_) => false,
        Err(e) => {
            let _ = lanrurugi_storage::fsutil::remove_file_if_exists(&dest).await;
            return Err((StatusCode::INTERNAL_SERVER_ERROR, e.to_string()));
        }
    };
    if !ingested_ok {
        let _ = lanrurugi_storage::fsutil::remove_file_if_exists(&dest).await;
        return Err((
            StatusCode::INTERNAL_SERVER_ERROR,
            "the rewritten archive was not catalogued".to_string(),
        ));
    }

    send_archive_delete_progress(
        &progress,
        &inspect_id,
        &title,
        0.82,
        "ingesting",
        Some(1),
        Some(1),
    );
    send_archive_delete_progress(
        &progress,
        &inspect_id,
        &title,
        0.85,
        "finishing",
        Some(0),
        Some(1),
    );
    let new_pagecount = new_pages.len() as u32;
    let marked_new_pages: Vec<u32> = replacement
        .marked_pages()
        .into_iter()
        .filter_map(|old_page| plan.old_to_new_page.get(&old_page).copied())
        .collect();
    let new_identities = rewritten_page_identities(state, &new_id, marked_new_pages).await;
    let mapping =
        ExactPages::with_identities(plan.old_to_new_page.clone(), &new_pages, new_identities);
    // Copies the record's metadata, moves reading statistics, and carries bookmarks, stamps,
    // chapters, category membership and origin through the same code revision replacement uses.
    let _ = replacement
        .apply_rewrite(state, auth, &new_id, &mapping, pages)
        .await;
    let remaining_duplicates = groups.iter().any(|g| {
        let total = 1 + g.duplicates.len();
        let removed = std::iter::once(g.keep.page)
            .chain(g.duplicates.iter().map(|d| d.page))
            .filter(|page| pages.contains(page))
            .count();
        total.saturating_sub(removed) >= 2
    });
    if let Err(e) = state
        .lifecycle
        .update_archive(&new_id, move |a| {
            a.has_duplicate_pages = remaining_duplicates
        })
        .await
    {
        tracing::warn!(new = %new_id, error = %e, "could not update the duplicate-pages flag on the rewritten archive");
    }

    // Tankoubons: swap the member, remapping its chapter entry, cover source and progress through
    // the same replacement path newer revisions use — and record the change on each tank.
    let map_page = |local: u32| Some(plan.old_to_new_page.get(&local).copied().unwrap_or(local));
    let _ = crate::tank_members::replace_member_with(
        state,
        &old_id,
        &new_id,
        crate::tank_members::MemberPageMapping::Explicit(&map_page),
        auth,
        Some(pages),
    )
    .await;

    // Retire the old record through the one archive-purge path every other delete uses:
    // removes the record and its derived data, old bookmarks/stamps, filemap entry, cover and
    // page thumbnails, fingerprint cache, recommendation cache, download-queue rows, journal,
    // and the old archive file.
    if let crate::archives::DeleteOneOutcome::Deleted { .. } = crate::archives::purge_one_archive(
        state,
        &old_id,
        auth,
        crate::archives::PurgeOptions::SUPERSEDED,
    )
    .await
    {
        crate::successors::record(state, &old_id, std::slice::from_ref(&new_id)).await;
    }

    send_archive_delete_progress(
        &progress,
        &inspect_id,
        &title,
        0.98,
        "finishing",
        Some(1),
        Some(1),
    );
    Ok(DeleteDuplicatePagesResult {
        archive_id: new_id.to_string(),
        previous_archive_id: old_id.to_string(),
        page_count: new_pagecount,
        removed_page_count: pages.len(),
        removed_pages: pages.to_vec(),
    })
}

async fn delete_duplicate_pages(
    State(state): State<AppState>,
    UrlPath(id): UrlPath<String>,
    auth: Option<Extension<crate::auth_context::AuthContext>>,
    Json(body): Json<DeleteDuplicatePagesBody>,
) -> Response {
    match delete_duplicate_pages_for_archive(
        &state,
        &id,
        &body.pages,
        auth.as_ref().map(|e| &e.0),
        None,
    )
    .await
    {
        Ok(result) => ok(
            OPERATION,
            [
                ("archive_id", json!(result.archive_id)),
                ("previous_archive_id", json!(result.previous_archive_id)),
                ("page_count", json!(result.page_count)),
                ("removed_page_count", json!(result.removed_page_count)),
                ("removed_pages", json!(result.removed_pages)),
            ],
        ),
        Err((status, message)) => error(status, OPERATION, message),
    }
}

async fn emit_duplicate_batch_progress(state: &AppState, id: &str, frame: serde_json::Value) {
    if let Some((tx, _job_id)) = state
        .duplicate_delete_progress_tx
        .lock()
        .await
        .get(id)
        .cloned()
    {
        let _ = tx.send(frame);
    }
}

/// Runs the same rewrite as `delete_duplicate_pages` for each target archive, one after another,
/// while reporting progress over `GET /archives/{id}/duplicate-pages/delete-batch/stream`.
/// The work happens in a spawned task so a page refresh does not cancel it.
async fn delete_duplicate_pages_batch(
    State(state): State<AppState>,
    UrlPath(id): UrlPath<String>,
    auth: Option<Extension<crate::auth_context::AuthContext>>,
    Json(body): Json<DeleteDuplicatePagesBatchBody>,
) -> Response {
    if body.archives.is_empty() {
        return error(
            StatusCode::BAD_REQUEST,
            OPERATION,
            "select at least one archive to process".to_string(),
        );
    }
    let mut seen = HashSet::new();
    for target in &body.archives {
        if target.pages.is_empty() {
            return error(
                StatusCode::BAD_REQUEST,
                OPERATION,
                "select at least one duplicate page per archive".to_string(),
            );
        }
        if !seen.insert(target.archive_id.as_str()) {
            return error(
                StatusCode::BAD_REQUEST,
                OPERATION,
                "an archive may appear only once in a batch".to_string(),
            );
        }
    }
    if lanrurugi_storage::repository::is_tank_id(&id) {
        let grouping = match state.repos.groupings.get_if_tank(&id).await {
            Ok(Some(grouping)) => grouping,
            Ok(None) => {
                return crate::common::not_found(OPERATION, format!("{id} does not exist."))
            }
            Err(e) => return error(StatusCode::INTERNAL_SERVER_ERROR, OPERATION, e.to_string()),
        };
        let members: HashSet<&str> = grouping.archives.iter().map(|a| a.as_str()).collect();
        if let Some(bad) = body
            .archives
            .iter()
            .find(|target| !members.contains(target.archive_id.as_str()))
        {
            return error(
                StatusCode::BAD_REQUEST,
                OPERATION,
                format!("{} is not a member of this Tankoubon", bad.archive_id),
            );
        }
    } else if body.archives.len() != 1 || body.archives[0].archive_id != id {
        return error(
            StatusCode::BAD_REQUEST,
            OPERATION,
            "a single-archive batch must target that archive".to_string(),
        );
    }

    let (tx, _rx) = broadcast::channel(64);
    let job_id = state.jobs.create("duplicate-pages-delete").await;
    {
        let mut map = state.duplicate_delete_progress_tx.lock().await;
        if map.contains_key(&id) {
            let _ = state
                .jobs
                .fail(
                    &job_id,
                    "duplicate pages of this archive are already being processed",
                )
                .await;
            return error(
                StatusCode::CONFLICT,
                OPERATION,
                "duplicate pages of this archive are already being processed".to_string(),
            );
        }
        map.insert(id.clone(), (tx, job_id.clone()));
    }
    let job_id_for_task = job_id.clone();
    let task_state = state.clone();
    let scope_id = id.clone();
    let auth_ctx = auth.map(|e| e.0);
    let targets = body.archives;
    let total = targets.len();
    tokio::spawn(async move {
        emit_duplicate_batch_progress(
            &task_state,
            &scope_id,
            json!({ "progress": 0.0, "stage": "started" }),
        )
        .await;
        let mut results: Vec<serde_json::Value> = Vec::new();
        let mut errors: Vec<serde_json::Value> = Vec::new();
        for (index, target) in targets.into_iter().enumerate() {
            let title = task_state
                .repos
                .archives
                .get(&ArchiveId::from(target.archive_id.clone()))
                .await
                .ok()
                .flatten()
                .map(|archive| archive.title)
                .unwrap_or_default();
            let (local_tx, mut local_rx) = mpsc::unbounded_channel::<serde_json::Value>();
            let forward_state = task_state.clone();
            let forward_scope = scope_id.clone();
            let forward_job = job_id_for_task.clone();
            let forward_archive = target.archive_id.clone();
            let forward_title = title.clone();
            let base_progress = index as f32 / total as f32;
            let forward = tokio::spawn(async move {
                let mut last_overall = base_progress;
                while let Some(mut frame) = local_rx.recv().await {
                    let local = frame
                        .get("progress")
                        .and_then(|value| value.as_f64())
                        .unwrap_or(0.0)
                        .clamp(0.0, 1.0) as f32;
                    let overall = ((index as f32 + local) / total as f32).clamp(0.0, 1.0);
                    let overall = overall.max(last_overall);
                    last_overall = overall;
                    frame["progress"] = json!(overall);
                    frame["archive_id"] = json!(forward_archive);
                    frame["title"] = json!(forward_title);
                    emit_duplicate_batch_progress(&forward_state, &forward_scope, frame).await;
                    forward_state.jobs.set_progress(&forward_job, overall).await;
                }
            });
            let outcome = delete_duplicate_pages_for_archive(
                &task_state,
                &target.archive_id,
                &target.pages,
                auth_ctx.as_ref(),
                Some(local_tx),
            )
            .await;
            let _ = forward.await;
            match outcome {
                Ok(result) => {
                    let progress = (index + 1) as f32 / total as f32;
                    task_state
                        .jobs
                        .set_progress(&job_id_for_task, progress)
                        .await;
                    emit_duplicate_batch_progress(
                        &task_state,
                        &scope_id,
                        json!({
                            "progress": progress,
                            "stage": "archive_done",
                            "done": index + 1,
                            "total": total,
                            "archive_id": target.archive_id,
                            "title": title,
                            "new_archive_id": result.archive_id,
                        }),
                    )
                    .await;
                    results.push(serde_json::to_value(&result).unwrap_or(serde_json::Value::Null));
                }
                Err((_status, message)) => {
                    let progress = (index + 1) as f32 / total as f32;
                    task_state
                        .jobs
                        .set_progress(&job_id_for_task, progress)
                        .await;
                    emit_duplicate_batch_progress(
                        &task_state,
                        &scope_id,
                        json!({
                            "progress": progress,
                            "stage": "archive_failed",
                            "done": index + 1,
                            "total": total,
                            "archive_id": target.archive_id,
                            "title": title,
                            "error": message,
                        }),
                    )
                    .await;
                    errors.push(json!({ "archive_id": target.archive_id, "error": message }));
                }
            }
        }
        let success = errors.is_empty();
        emit_duplicate_batch_progress(
            &task_state,
            &scope_id,
            json!({
                "progress": 1.0,
                "stage": "finished",
                "done": total,
                "total": total,
                "success": success,
                "results": &results,
                "errors": &errors,
            }),
        )
        .await;
        task_state
            .duplicate_delete_progress_tx
            .lock()
            .await
            .remove(&scope_id);
        let _ = task_state
            .jobs
            .finish(
                &job_id_for_task,
                json!({ "success": success, "results": results, "errors": errors }),
            )
            .await;
    });

    axum::Json(json!({ "job_id": job_id, "success": 1 })).into_response()
}

async fn delete_duplicate_pages_batch_stream(
    State(state): State<AppState>,
    UrlPath(id): UrlPath<String>,
) -> Response {
    let rx = state
        .duplicate_delete_progress_tx
        .lock()
        .await
        .get(&id)
        .cloned();
    let Some((tx, _job_id)) = rx else {
        return crate::common::not_found(
            "duplicate_pages_batch_stream",
            "No active duplicate-page batch for this archive.",
        );
    };
    let rx = tx.subscribe();
    let events = BroadcastStream::new(rx).filter_map(|r| {
        let v = r.ok()?;
        Some(Ok::<_, std::convert::Infallible>(
            Event::default().json_data(v).unwrap_or_default(),
        ))
    });
    Sse::new(events)
        .keep_alive(KeepAlive::default())
        .into_response()
}

#[derive(Debug, Clone)]
struct RemovalPlan {
    removed_names: HashSet<String>,
    old_to_new_page: HashMap<u32, u32>,
}

/// Validates the selected pages against the reported duplicate groups and builds the old→new page
/// mapping (a removed page points at the first remaining page of its group).
fn plan_removal(
    pages: &[String],
    groups: &[DuplicateGroupJson],
    requested: &[u32],
) -> Result<RemovalPlan, String> {
    if requested.is_empty() {
        return Err("select at least one duplicate page".to_string());
    }
    let selected: HashSet<u32> = requested.iter().copied().collect();
    let total = pages.len() as u32;
    if let Some(bad) = selected.iter().find(|p| **p == 0 || **p > total) {
        return Err(format!("page {bad} does not exist in this archive"));
    }
    let mut group_of: HashMap<u32, usize> = HashMap::new();
    for (index, group) in groups.iter().enumerate() {
        group_of.insert(group.keep.page, index);
        for duplicate in &group.duplicates {
            group_of.insert(duplicate.page, index);
        }
    }
    if let Some(bad) = selected.iter().find(|p| !group_of.contains_key(p)) {
        return Err(format!("page {bad} is not part of a duplicate group"));
    }
    let mut survivor_by_group: HashMap<usize, u32> = HashMap::new();
    for (index, group) in groups.iter().enumerate() {
        let group_pages: Vec<u32> = std::iter::once(group.keep.page)
            .chain(group.duplicates.iter().map(|d| d.page))
            .collect();
        let survivor = group_pages.iter().copied().find(|p| !selected.contains(p));
        match survivor {
            Some(page) => {
                survivor_by_group.insert(index, page);
            }
            None => {
                return Err(format!(
                    "the duplicate group at page {} would be removed entirely; keep at least one page",
                    group.keep.page
                ));
            }
        }
    }
    let removed_names: HashSet<String> = selected
        .iter()
        .filter_map(|p| pages.get((*p - 1) as usize).cloned())
        .collect();
    let new_page_by_name: HashMap<&str, u32> = pages
        .iter()
        .filter(|name| !removed_names.contains(*name))
        .enumerate()
        .map(|(i, name)| (name.as_str(), i as u32 + 1))
        .collect();
    let mut old_to_new_page = HashMap::with_capacity(total as usize);
    for old_page in 1..=total {
        let name = &pages[(old_page - 1) as usize];
        if removed_names.contains(name) {
            let group_index = group_of[&old_page];
            let survivor = survivor_by_group[&group_index];
            let survivor_name = &pages[(survivor - 1) as usize];
            let mapped = new_page_by_name
                .get(survivor_name.as_str())
                .copied()
                .ok_or_else(|| "could not map a removed page to its kept duplicate".to_string())?;
            old_to_new_page.insert(old_page, mapped);
        } else {
            let mapped = new_page_by_name
                .get(name.as_str())
                .copied()
                .ok_or_else(|| "could not map a kept page".to_string())?;
            old_to_new_page.insert(old_page, mapped);
        }
    }
    Ok(RemovalPlan {
        removed_names,
        old_to_new_page,
    })
}

/// The new file's page identities for the pages a carried mark lands on. A same-picture rewrite
/// keeps the image content but replaces the file (and maybe resolution/name), so an old page's
/// identity cannot simply be renamed onto the new page.
async fn rewritten_page_identities(
    state: &crate::AppState,
    id: &ArchiveId,
    wanted: Vec<u32>,
) -> HashMap<u32, PageIdentity> {
    if wanted.is_empty() {
        return HashMap::new();
    }
    let Ok(Some(archive)) = state.repos.archives.get(id).await else {
        return HashMap::new();
    };
    let cache_dir = state.library.cache_dir.clone();
    let id_str = id.as_str().to_string();
    let path = Path::new(&archive.file).to_path_buf();
    let blake3 = archive.blake3.clone();
    tokio::task::spawn_blocking(move || {
        let store = FingerprintStore::new(&cache_dir);
        let pages = crate::page_relocate::new_pages(&store, &id_str, &path, blake3.as_deref());
        wanted
            .into_iter()
            .filter_map(|page| {
                let identity =
                    crate::page_relocate::page_identity(&store, &id_str, &path, &pages, page)?;
                Some((page, identity))
            })
            .collect()
    })
    .await
    .unwrap_or_default()
}

#[cfg(test)]
mod tests {
    use super::*;

    fn visual_duplicate_indices(
        indices: &[usize],
        pictures: &[Option<crate::page_relocate::Picture>],
    ) -> Vec<Vec<usize>> {
        lanrurugi_scanner::page_duplicates::visual_duplicate_indices(indices, pictures, |a, b| {
            a.visual_distance(b)
        })
    }

    fn dup_group(keep: u32, dup: u32) -> DuplicateGroupJson {
        let p = |page: u32| DuplicatePageJson {
            page,
            name: format!("{page:03}.jpg"),
            size: 10,
            crc32: Some(1),
            sha1: "00".to_string(),
            image: lanrurugi_scanner::fingerprints::PageImageInfo::empty(),
        };
        DuplicateGroupJson {
            reason: DuplicateReason::IdenticalBytes,
            keep: p(keep),
            duplicates: vec![p(dup)],
        }
    }

    #[test]
    fn removing_a_duplicate_maps_its_mark_to_the_kept_page() {
        let pages = vec!["001.jpg", "002.jpg", "003.jpg", "004.jpg"]
            .into_iter()
            .map(str::to_string)
            .collect::<Vec<_>>();
        let groups = vec![dup_group(1, 3), dup_group(2, 4)];
        let plan = plan_removal(&pages, &groups, &[3]).unwrap();
        assert!(plan.removed_names.contains("003.jpg"));
        assert_eq!(plan.old_to_new_page.get(&1), Some(&1));
        assert_eq!(plan.old_to_new_page.get(&2), Some(&2));
        assert_eq!(plan.old_to_new_page.get(&3), Some(&1));
        assert_eq!(plan.old_to_new_page.get(&4), Some(&3));
    }

    #[test]
    fn removing_every_page_of_a_group_is_rejected() {
        let pages = vec!["001.jpg", "002.jpg", "003.jpg"]
            .into_iter()
            .map(str::to_string)
            .collect::<Vec<_>>();
        let groups = vec![dup_group(1, 3)];
        assert!(plan_removal(&pages, &groups, &[1, 3]).is_err());
        let plan = plan_removal(&pages, &groups, &[1]).unwrap();
        assert_eq!(plan.old_to_new_page.get(&1), Some(&2));
        assert_eq!(plan.old_to_new_page.get(&2), Some(&1));
        assert_eq!(plan.old_to_new_page.get(&3), Some(&2));
    }

    #[test]
    fn pages_outside_a_duplicate_group_cannot_be_removed() {
        let pages = vec!["001.jpg", "002.jpg", "003.jpg"]
            .into_iter()
            .map(str::to_string)
            .collect::<Vec<_>>();
        let groups = vec![dup_group(1, 3)];
        assert!(plan_removal(&pages, &groups, &[2]).is_err());
        assert!(plan_removal(&pages, &groups, &[]).is_err());
        assert!(plan_removal(&pages, &groups, &[9]).is_err());
    }

    #[test]
    fn visually_identical_pages_at_another_resolution_are_grouped() {
        use crate::page_relocate::Picture;
        let still = |plain: u64, normalized: Option<u64>| {
            Some(Picture::Still {
                plain: plain.to_be_bytes(),
                normalized: normalized.map(u64::to_be_bytes),
            })
        };
        let indices = vec![3usize, 35, 7, 39, 41];
        let pictures = vec![
            still(0x0F0F_0F0F_0F0F_0F0F, Some(0x3333_3333_3333_3333)),
            still(0x0F0F_0F0F_0F0F_0F0E, Some(0x3333_3333_3333_3337)),
            still(0x0F0F_0F0F_0F0F_0F0F, Some(0x3333_3333_3333_3333)),
            still(0xF0F0_F0F0_F0F0_F0F0, Some(0xCCCC_CCCC_CCCC_CCCC)),
            // Three bits off: a similar but distinct version must stay in its own group.
            still(
                0x0F0F_0F0F_0F0F_0F0F ^ 0b111,
                Some(0x3333_3333_3333_3333 ^ 0b111),
            ),
        ];
        let groups = visual_duplicate_indices(&indices, &pictures);
        assert_eq!(groups, vec![vec![3, 7, 35]]);
    }

    #[test]
    fn flat_blank_hashes_never_make_visual_duplicates() {
        use crate::page_relocate::Picture;
        let blank = Picture::Still {
            plain: [0u8; 8],
            normalized: Some([0xff; 8]),
        };
        let indices = vec![1usize, 2];
        let pictures = vec![Some(blank.clone()), Some(blank)];
        assert!(visual_duplicate_indices(&indices, &pictures).is_empty());
    }
    #[test]
    fn duplicate_report_cache_round_trips_and_invalidates_with_file_identity() {
        let dir = tempfile::tempdir().unwrap();
        let cache_dir = dir.path().join("cache");
        let archive = dir.path().join("archive.zip");
        std::fs::write(&archive, b"abc").unwrap();
        let cache = DuplicatePagesCache::new(&cache_dir);
        let report = ArchiveDuplicatePagesJson {
            archive_id: "abcdef".to_string(),
            title: "Old".to_string(),
            page_count: 2,
            duplicate_group_count: 1,
            extra_page_count: 1,
            extra_bytes: 10,
            total_bytes: 20,
            groups: vec![dup_group(1, 2)],
        };
        cache.save("abcdef", &archive, &report);

        let loaded = cache.load("abcdef", &archive, "New").expect("cache hit");
        assert_eq!(loaded.title, "New");
        assert_eq!(loaded.groups, report.groups);

        std::fs::write(&archive, b"abcdef").unwrap();
        assert!(cache.load("abcdef", &archive, "New").is_none());

        cache.save("abcdef", &archive, &report);
        let keep = std::collections::HashSet::new();
        assert_eq!(cache.prune(&keep, std::time::Duration::ZERO), 1);
        assert!(cache.load("abcdef", &archive, "New").is_none());
    }
}
