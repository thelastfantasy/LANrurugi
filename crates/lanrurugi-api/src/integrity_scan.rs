//! Finds archives whose file is damaged (#292): a background job that opens every archive's
//! container structure without decompressing any page, plus the list of what it found.
//!
//! The check is `list_pages` — for libarchive containers a header-only walk, for e-books the book
//! worker's own inspection — which is exactly what the reader needs to open an archive at all, so a
//! file that fails here is one the reader cannot show. Results are kept per archive in one Redis
//! hash, so a later scan only replaces what it re-checked. Archives whose self-heal already failed
//! (`heal_failed_at`) are listed too, since they are known broken without a scan.
//!
//! A finding also sets that same `heal_failed_at` marker, which is what the library's badge and
//! `is:damaged` read (#291); a file that opens again clears it and gets its page count back.

use std::path::PathBuf;
use std::sync::atomic::{AtomicUsize, Ordering};

use axum::extract::{Path, State};
use axum::response::{IntoResponse, Response};
use axum::routing::{get, post};
use axum::Router;
use deadpool_redis::redis::AsyncCommands;
use lanrurugi_core::ids::ArchiveId;
use serde::{Deserialize, Serialize};
use serde_json::json;
use tokio_util::sync::CancellationToken;

use crate::AppState;

pub fn router() -> Router<AppState> {
    Router::new()
        .route(
            "/database/integrity-scan",
            get(status).post(start).delete(stop),
        )
        .route("/database/integrity-scan/archives/{id}", post(recheck))
        .route(
            "/database/integrity-scan/archives/{id}/redownload",
            post(redownload),
        )
}

/// `archive id -> Finding` for every archive the last scans found damaged.
const FINDINGS_KEY: &str = "LANRURUGI_INTEGRITY_FINDINGS";
/// Summary of the last finished scan.
const LAST_RUN_KEY: &str = "LANRURUGI_INTEGRITY_LAST_RUN";
/// Files checked per batch before progress, cancellation and load are checked again.
const BATCH: usize = 16;

struct Running {
    job: String,
    cancel: CancellationToken,
}

/// The running scan, if any: one at a time, so a second click joins the first.
static RUNNING: tokio::sync::Mutex<Option<Running>> = tokio::sync::Mutex::const_new(None);
static DONE: AtomicUsize = AtomicUsize::new(0);
static TOTAL: AtomicUsize = AtomicUsize::new(0);

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub(crate) enum Problem {
    /// The file is gone from disk.
    Missing,
    /// The container (or book) cannot be opened: truncated, corrupt, encrypted, unsupported.
    Unreadable,
    /// It opens, but holds no page at all.
    NoPages,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub(crate) struct Finding {
    pub problem: Problem,
    /// The reader-facing error text, untranslated.
    pub detail: String,
    pub checked_at: i64,
    /// File size when checked, next to the catalogued size: a shrunken file is the usual sign of
    /// a write that never finished.
    pub size_on_disk: Option<u64>,
}

pub(crate) fn now_secs() -> i64 {
    std::time::SystemTime::now()
        .duration_since(std::time::UNIX_EPOCH)
        .map(|d| d.as_secs() as i64)
        .unwrap_or(0)
}

/// What one check of a file found.
pub(crate) enum Inspection {
    /// It opens and has this many pages.
    Readable {
        pages: usize,
        size: u64,
    },
    Damaged(Finding),
    /// A momentary I/O failure: says nothing about the file, so the next scan tries again.
    Unknown,
}

pub(crate) fn inspect(path: &std::path::Path) -> Inspection {
    let size_on_disk = match std::fs::metadata(path) {
        Ok(m) => m.len(),
        Err(e) if e.kind() == std::io::ErrorKind::NotFound => {
            return Inspection::Damaged(Finding {
                problem: Problem::Missing,
                detail: e.to_string(),
                checked_at: now_secs(),
                size_on_disk: None,
            })
        }
        Err(_) => return Inspection::Unknown,
    };
    let (problem, detail) = match lanrurugi_scanner::archive_format::list_pages(path) {
        Ok(pages) if pages.is_empty() => (Problem::NoPages, String::new()),
        Ok(pages) => {
            return Inspection::Readable {
                pages: pages.len(),
                size: size_on_disk,
            }
        }
        Err(e) if !e.is_permanent() => return Inspection::Unknown,
        Err(e) => (Problem::Unreadable, e.to_string()),
    };
    Inspection::Damaged(Finding {
        problem,
        detail,
        checked_at: now_secs(),
        size_on_disk: Some(size_on_disk),
    })
}

/// Checks one file; `None` means it opened and has pages, or could not be checked right now.
#[cfg(test)]
pub(crate) fn check_file(path: &std::path::Path) -> Option<Finding> {
    match inspect(path) {
        Inspection::Damaged(f) => Some(f),
        _ => None,
    }
}

/// Brings the archive record in line with a check: a finding sets `heal_failed_at` (if not set
/// already), a file that opens clears it and restores the page count and size.
async fn apply_to_record(
    archives: &lanrurugi_storage::repository::ArchiveRepository,
    id: &ArchiveId,
    inspection: &Inspection,
) {
    let updated = archives
        .update(id, |archive| match inspection {
            Inspection::Damaged(_) if archive.heal_failed_at.is_none() => {
                archive.heal_failed_at = Some(now_secs().max(0) as u64);
            }
            Inspection::Readable { pages, size }
                if archive.heal_failed_at.is_some() || archive.pagecount == 0 =>
            {
                archive.heal_failed_at = None;
                archive.pagecount = *pages as u32;
                archive.arcsize = *size;
            }
            _ => {}
        })
        .await;
    if let Err(e) = updated {
        tracing::warn!(%id, error = %e, "could not update an archive's damaged marker");
    }
}

/// The last integrity check's verdict on this archive, if it recorded one. Cleared by a scan or a
/// recheck that finds the file readable again, so this is "is it broken *now*", not "was it ever".
pub(crate) async fn recorded_finding(state: &AppState, id: &ArchiveId) -> Option<Finding> {
    let mut conn = state.redis.config.get().await.ok()?;
    let raw: Option<String> = conn.hget(FINDINGS_KEY, id.as_str()).await.ok()?;
    serde_json::from_str(&raw?).ok()
}

/// Records damage noticed outside a scan — an ingest that produced no pages, or a read that found
/// the container unreadable — so the settings list, the library badge and `is:damaged` learn about
/// it at the moment it shows, without waiting for the next scan. Idempotent: the same problem
/// recorded twice writes nothing.
pub(crate) async fn note_damage(
    state: &AppState,
    archive: &lanrurugi_core::entities::Archive,
    problem: Problem,
    detail: String,
) {
    if recorded_finding(state, &archive.id)
        .await
        .is_some_and(|existing| existing.problem == problem)
    {
        return;
    }
    let size_on_disk = tokio::fs::metadata(&archive.file)
        .await
        .ok()
        .map(|metadata| metadata.len());
    let finding = Finding {
        problem,
        detail,
        checked_at: now_secs(),
        size_on_disk,
    };
    if let Ok(mut conn) = state.redis.config.get().await {
        let _: Result<(), _> = conn
            .hset(
                FINDINGS_KEY,
                archive.id.as_str(),
                serde_json::to_string(&finding).unwrap_or_default(),
            )
            .await;
    }
    apply_to_record(
        &state.repos.archives,
        &archive.id,
        &Inspection::Damaged(finding),
    )
    .await;
}

/// The container opened, so an earlier verdict against it no longer holds: drop the finding and
/// clear `heal_failed_at`. Only called when the record still carries a mark, so a healthy archive
/// costs nothing.
pub(crate) async fn note_readable(
    state: &AppState,
    archive: &lanrurugi_core::entities::Archive,
    pages: u32,
) {
    // A listing with no pages is damage, not health — never clear a mark on the strength of it.
    if pages == 0 || (archive.heal_failed_at.is_none() && archive.pagecount > 0) {
        return;
    }
    if let Ok(mut conn) = state.redis.config.get().await {
        let _: Result<(), _> = conn.hdel(FINDINGS_KEY, archive.id.as_str()).await;
    }
    let size = tokio::fs::metadata(&archive.file)
        .await
        .map(|metadata| metadata.len())
        .unwrap_or(archive.arcsize);
    apply_to_record(
        &state.repos.archives,
        &archive.id,
        &Inspection::Readable {
            pages: pages.max(1) as usize,
            size,
        },
    )
    .await;
}

async fn store_finding(
    conn: &mut deadpool_redis::Connection,
    id: &ArchiveId,
    inspection: &Inspection,
) -> Result<(), deadpool_redis::redis::RedisError> {
    match inspection {
        Inspection::Damaged(f) => {
            conn.hset(
                FINDINGS_KEY,
                id.as_str(),
                serde_json::to_string(f).unwrap_or_default(),
            )
            .await
        }
        Inspection::Readable { .. } => conn.hdel(FINDINGS_KEY, id.as_str()).await,
        Inspection::Unknown => Ok(()),
    }
}

/// `POST /database/integrity-scan/archives/{id}` — checks one archive again, typically after its
/// file was replaced, and clears the damaged mark when it now opens.
async fn recheck(State(state): State<AppState>, Path(id): Path<ArchiveId>) -> Response {
    let archive = match state.repos.archives.get(&id).await {
        Ok(Some(a)) => a,
        Ok(None) => {
            return crate::common::not_found("integrity_recheck", format!("{id} does not exist."))
        }
        Err(e) => {
            return crate::common::error(
                axum::http::StatusCode::INTERNAL_SERVER_ERROR,
                "integrity_recheck",
                e.to_string(),
            )
        }
    };
    let path = PathBuf::from(&archive.file);
    let inspection = match lanrurugi_core::concurrency::run_blocking(move || inspect(&path)).await {
        Ok(i) => i,
        Err(e) => {
            return crate::common::error(
                axum::http::StatusCode::INTERNAL_SERVER_ERROR,
                "integrity_recheck",
                e.to_string(),
            )
        }
    };
    if let Ok(mut conn) = state.redis.config.get().await
        && let Err(e) = store_finding(&mut conn, &id, &inspection).await
    {
        tracing::warn!(%id, error = %e, "could not store an integrity finding");
    }
    apply_to_record(&state.repos.archives, &id, &inspection).await;
    let (damaged, finding) = match &inspection {
        Inspection::Damaged(f) => (true, Some(f)),
        Inspection::Unknown => (true, None),
        Inspection::Readable { .. } => (false, None),
    };
    axum::Json(json!({ "success": 1, "damaged": damaged, "finding": finding })).into_response()
}

/// Moves a damaged archive to the recycle bin and queues its source for download again: the
/// `source:` tag taken by the highest-priority download plugin. The record has to go first — an
/// archive id is the hash of the file's first 512 KB, which a complete copy of a truncated file
/// shares, so the new download would otherwise be refused as already in the library.
async fn redownload(
    State(state): State<AppState>,
    auth: Option<axum::extract::Extension<crate::auth_context::AuthContext>>,
    Path(id): Path<ArchiveId>,
) -> Response {
    const OP: &str = "integrity_redownload";
    let internal =
        |e: String| crate::common::error(axum::http::StatusCode::INTERNAL_SERVER_ERROR, OP, e);
    let archive = match state.repos.archives.get(&id).await {
        Ok(Some(a)) => a,
        Ok(None) => return crate::common::not_found(OP, format!("{id} does not exist.")),
        Err(e) => return internal(e.to_string()),
    };
    let Some((url, plugin)) = crate::plugins::pick_redownload_source(&state, &archive).await else {
        return crate::common::error(
            axum::http::StatusCode::BAD_REQUEST,
            OP,
            "No source: tag of this archive matches an installed download plugin.",
        );
    };
    // The new copy lands in the category the damaged one was in, when there was a plain one.
    let category = state
        .repos
        .categories
        .for_archive(&id)
        .await
        .unwrap_or_default()
        .into_iter()
        .find(|c| !c.is_dynamic())
        .map(|c| c.catid.to_string());

    // Captured before the delete: a re-download produces a new archive record, and this is what
    // puts it back where the old one was (its Tankoubons, its chapter names, its progress).
    let restore_plan = crate::redownload_restore::capture(&state, &archive).await;

    match crate::recycle::recycle_archive(&state, &id, auth.as_ref().map(|e| &e.0)).await {
        crate::archives::DeleteOneOutcome::Deleted { .. } => {}
        crate::archives::DeleteOneOutcome::NotFound => {
            return crate::common::not_found(OP, format!("{id} does not exist."))
        }
        crate::archives::DeleteOneOutcome::Error(e) => return internal(e),
    }
    if let Ok(mut conn) = state.redis.config.get().await {
        let _: Result<(), _> = conn.hdel(FINDINGS_KEY, id.as_str()).await;
    }

    let overwrite_on_duplicate =
        crate::plugins::resolve_queue_overwrite_on_duplicate(&state, &plugin).await;
    let item = match state
        .download_queue
        .add(lanrurugi_storage::download_queue::NewQueueItem {
            origin: lanrurugi_storage::download_queue::QueueItemOrigin::Download,
            subscription_id: None,
            url: url.clone(),
            plugin_namespace: plugin.clone(),
            file_size: None,
            category,
            metadata_tags: Vec::new(),
            auto_fetch_metadata: true,
            overwrite_on_duplicate,
            state: lanrurugi_storage::download_queue::DownloadQueueState::Queued,
        })
        .await
    {
        Ok(item) => item,
        // The archive is already in the recycle bin, where it can be restored from.
        Err(e) => return internal(e.to_string()),
    };
    // Keyed by this queue item, so only this re-download applies the plan: a later manual download
    // of the same URL is a different item and leaves the archive out of the Tankoubon.
    crate::redownload_restore::store(&state, &item.id, &restore_plan).await;
    // Queued but not started (another download of the same source running, say) is still a
    // success: the row is in the queue with its reason.
    let started = crate::download_queue::start_item_from_subscription(&state, &item.id).await;
    axum::Json(json!({
        "operation": OP,
        "success": 1,
        "url": url,
        "plugin": plugin,
        "queue_item": item.id,
        "start_error": started.err(),
    }))
    .into_response()
}

async fn start(State(state): State<AppState>) -> Response {
    let cancel = CancellationToken::new();
    let job = {
        let mut running = RUNNING.lock().await;
        if let Some(r) = running.as_ref() {
            return axum::Json(json!({ "success": 1, "job": r.job, "already_running": true }))
                .into_response();
        }
        let job = state.jobs.create("integrity_scan").await;
        *running = Some(Running {
            job: job.clone(),
            cancel: cancel.clone(),
        });
        job
    };
    let task_state = state.clone();
    let task_job = job.clone();
    tokio::spawn(async move {
        run(&task_state, &task_job, &cancel).await;
        *RUNNING.lock().await = None;
    });
    axum::Json(json!({ "success": 1, "job": job })).into_response()
}

async fn stop() -> Response {
    let running = RUNNING.lock().await;
    if let Some(r) = running.as_ref() {
        r.cancel.cancel();
    }
    axum::Json(json!({ "success": 1, "stopped": running.is_some() })).into_response()
}

async fn status(State(state): State<AppState>) -> Response {
    let running = RUNNING.lock().await.as_ref().map(|r| {
        json!({
            "job": r.job,
            "done": DONE.load(Ordering::Relaxed),
            "total": TOTAL.load(Ordering::Relaxed),
        })
    });
    let archives = match state.repos.archives.list_all().await {
        Ok(a) => a,
        Err(e) => {
            return crate::common::error(
                axum::http::StatusCode::INTERNAL_SERVER_ERROR,
                "integrity_scan",
                e.to_string(),
            )
        }
    };
    let (findings, last_run) = match state.redis.config.get().await {
        Ok(mut conn) => {
            let raw: std::collections::HashMap<String, String> =
                conn.hgetall(FINDINGS_KEY).await.unwrap_or_default();
            let last: Option<String> = conn.get(LAST_RUN_KEY).await.unwrap_or_default();
            (
                raw.into_iter()
                    .filter_map(|(id, v)| serde_json::from_str::<Finding>(&v).ok().map(|f| (id, f)))
                    .collect::<std::collections::HashMap<_, _>>(),
                last.and_then(|s| serde_json::from_str::<serde_json::Value>(&s).ok()),
            )
        }
        Err(_) => Default::default(),
    };
    let mut items: Vec<serde_json::Value> = Vec::new();
    for a in &archives {
        let finding = findings.get(a.id.as_str());
        if finding.is_none() && a.heal_failed_at.is_none() {
            continue;
        }
        // What "delete and download again" would fetch, so the list can say so (or disable it).
        let redownload = crate::plugins::pick_redownload_source(&state, a)
            .await
            .map(|(url, plugin)| json!({ "url": url, "plugin": plugin }));
        items.push(json!({
            "id": a.id.as_str(),
            "title": a.title,
            "file": a.file,
            "arcsize": a.arcsize,
            "heal_failed_at": a.heal_failed_at,
            "finding": finding,
            "sources": crate::plugins::source_urls(&a.tags.as_string()),
            "primary_source": a.primary_source.as_deref().map(|p| format!("https://{p}")),
            "redownload": redownload,
        }));
    }
    items.sort_by(|a, b| a["title"].as_str().cmp(&b["title"].as_str()));
    axum::Json(json!({
        "running": running,
        "last_run": last_run,
        "archives": items,
    }))
    .into_response()
}

#[derive(Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
pub(crate) struct ScanSummary {
    pub checked: usize,
    pub damaged: usize,
    pub cancelled: bool,
}

async fn run(state: &AppState, job: &str, cancel: &CancellationToken) {
    state.jobs.mark_active(job).await;
    // Runs in a `job-worker` child (032); `report` turns its progress into this process's counters.
    let report = {
        let jobs = state.jobs.clone();
        let job = job.to_string();
        move |done: usize, total: usize| {
            DONE.store(done, Ordering::Relaxed);
            TOTAL.store(total, Ordering::Relaxed);
            let jobs = jobs.clone();
            let job = job.clone();
            tokio::spawn(async move {
                jobs.set_progress(&job, done as f32 / total.max(1) as f32)
                    .await
            });
        }
    };
    let in_process_report = report.clone();
    let outcome =
        crate::job_worker::run_job(
            state,
            crate::job_worker::JobKind::IntegrityScan,
            serde_json::Value::Null,
            cancel,
            crate::job_worker::on_progress(report),
            |ctx| async move {
                scan_job(&ctx, cancel, in_process_report, serde_json::Value::Null).await
            },
        )
        .await
        .and_then(|value| serde_json::from_value::<ScanSummary>(value).map_err(|e| e.to_string()));
    match outcome {
        Ok(summary) => {
            tracing::info!(?summary, "integrity scan finished");
            if let Ok(mut conn) = state.redis.config.get().await {
                let last = json!({
                    "finished_at": now_secs(),
                    "checked": summary.checked,
                    "damaged": summary.damaged,
                    "cancelled": summary.cancelled,
                });
                let _: Result<(), _> = conn.set(LAST_RUN_KEY, last.to_string()).await;
            }
            state
                .jobs
                .finish(job, serde_json::to_value(&summary).unwrap_or_default())
                .await;
        }
        Err(e) => state.jobs.fail(job, e).await,
    }
    DONE.store(0, Ordering::Relaxed);
    TOTAL.store(0, Ordering::Relaxed);
}

/// [`scan`] as a `job-worker` job: the summary as JSON.
pub(crate) async fn scan_job(
    ctx: &crate::job_worker::JobContext,
    cancel: &CancellationToken,
    progress: impl Fn(usize, usize),
    _params: serde_json::Value,
) -> Result<serde_json::Value, String> {
    let summary = scan(ctx, cancel, |done, total| {
        progress(done, total);
        async {}
    })
    .await?;
    serde_json::to_value(summary).map_err(|e| e.to_string())
}

/// Checks every catalogued archive and records the damaged ones, clearing earlier findings for
/// archives that now open (a replaced file) or no longer exist.
pub(crate) async fn scan<F, Fut>(
    ctx: &crate::job_worker::JobContext,
    cancel: &CancellationToken,
    progress: F,
) -> Result<ScanSummary, String>
where
    F: Fn(usize, usize) -> Fut,
    Fut: std::future::Future<Output = ()>,
{
    let archives = ctx
        .repos
        .archives
        .list_all()
        .await
        .map_err(|e| e.to_string())?;
    let known: std::collections::HashSet<String> =
        archives.iter().map(|a| a.id.as_str().to_string()).collect();
    // Whether the record needs touching is decided from these two fields, so an archive that was
    // fine and still is costs no write.
    let needs_record = |marked: bool, pagecount: u32, inspection: &Inspection| match inspection {
        Inspection::Damaged(_) => !marked,
        Inspection::Readable { .. } => marked || pagecount == 0,
        Inspection::Unknown => false,
    };
    let pending: Vec<(ArchiveId, PathBuf, bool, u32)> = archives
        .into_iter()
        .filter(|a| !a.file.trim().is_empty())
        .map(|a| {
            (
                a.id,
                PathBuf::from(a.file),
                a.heal_failed_at.is_some(),
                a.pagecount,
            )
        })
        .collect();
    let mut summary = ScanSummary::default();
    let total = pending.len();
    progress(0, total).await;

    let mut conn = ctx.redis.config.get().await.map_err(|e| e.to_string())?;
    let stale: Vec<String> = conn.hkeys(FINDINGS_KEY).await.unwrap_or_default();
    let stale: Vec<String> = stale.into_iter().filter(|id| !known.contains(id)).collect();
    if !stale.is_empty() {
        let _: () = conn
            .hdel(FINDINGS_KEY, &stale)
            .await
            .map_err(|e| e.to_string())?;
    }

    // Disk-bound like the BLAKE3 backfill: parallel reads on spinning disks seek against each
    // other, so two at most, and the job backs off when the host is busy.
    let threads = crate::recommend_precompute::precompute_worker_budget().min(2);
    let pool = std::sync::Arc::new(
        rayon::ThreadPoolBuilder::new()
            .exit_handler(|_| lanrurugi_core::concurrency::release_this_thread())
            .num_threads(threads)
            .thread_name(|i| format!("integrity-scan-{i}"))
            .build()
            .map_err(|e| e.to_string())?,
    );
    let mut throttle = crate::recommend_precompute::LoadThrottle::new();
    for batch in pending.chunks(BATCH) {
        if cancel.is_cancelled() {
            summary.cancelled = true;
            break;
        }
        let started = std::time::Instant::now();
        let batch = batch.to_vec();
        let pool = pool.clone();
        let checked = lanrurugi_core::concurrency::run_blocking(move || {
            use rayon::prelude::*;
            pool.install(|| {
                batch
                    .into_par_iter()
                    .map(|(id, path, marked, pagecount)| (id, marked, pagecount, inspect(&path)))
                    .collect::<Vec<_>>()
            })
        })
        .await
        .map_err(|e| e.to_string())?;
        for (id, marked, pagecount, inspection) in checked {
            summary.checked += 1;
            if matches!(inspection, Inspection::Damaged(_)) {
                summary.damaged += 1;
            }
            if let Err(e) = store_finding(&mut conn, &id, &inspection).await {
                tracing::warn!(%id, error = %e, "could not store an integrity finding");
            }
            if needs_record(marked, pagecount, &inspection) {
                apply_to_record(&ctx.repos.archives, &id, &inspection).await;
            }
        }
        progress(summary.checked, total).await;
        let delay = throttle.sample_and_backoff(started.elapsed());
        if !delay.is_zero() {
            tokio::select! {
                _ = tokio::time::sleep(delay) => {}
                _ = cancel.cancelled() => {}
            }
        }
    }
    Ok(summary)
}

#[cfg(test)]
mod tests {
    use super::*;

    fn zip_with_pages(path: &std::path::Path, pages: usize) {
        let file = std::fs::File::create(path).unwrap();
        let mut zip = zip::ZipWriter::new(file);
        let options = zip::write::SimpleFileOptions::default()
            .compression_method(zip::CompressionMethod::Stored);
        for n in 0..pages {
            zip.start_file(format!("{n:03}.png"), options).unwrap();
            std::io::Write::write_all(&mut zip, &vec![n as u8; 8192]).unwrap();
        }
        zip.finish().unwrap();
    }

    #[test]
    fn a_whole_archive_passes_and_a_truncated_one_is_unreadable() {
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join("a.zip");
        zip_with_pages(&path, 4);
        assert_eq!(check_file(&path), None);

        // What an interrupted copy leaves behind: the head of the file, cut on a block boundary.
        let len = std::fs::metadata(&path).unwrap().len();
        std::fs::OpenOptions::new()
            .write(true)
            .open(&path)
            .unwrap()
            .set_len(len / 2 / 4096 * 4096 + 4096)
            .unwrap();
        let finding = check_file(&path).expect("a truncated zip is a finding");
        assert_eq!(finding.problem, Problem::Unreadable);
        assert!(finding.size_on_disk.unwrap() < len);
    }

    #[test]
    fn a_missing_file_and_an_empty_archive_are_findings() {
        let dir = tempfile::tempdir().unwrap();
        let missing = check_file(&dir.path().join("gone.zip")).unwrap();
        assert_eq!(missing.problem, Problem::Missing);

        let empty = dir.path().join("empty.zip");
        zip_with_pages(&empty, 0);
        assert_eq!(check_file(&empty).unwrap().problem, Problem::NoPages);
    }
}
