//! 031's background work, visible on the Jobs page:
//!
//! - `/database/fingerprint-backfill` (settings page, stoppable, same shape as
//!   `integrity_backfill`) records the directory layer of every archive's page fingerprints;
//!   hashes stay on demand.
//! - [`anchor_marks_once`] runs by itself after startup: it gives every bookmark and stamp that
//!   has no anchor the identity of the page it is on, and marks itself done. Interrupted by a
//!   restart, it simply runs again; a mark whose anchor still matches its page is left alone.

use std::collections::{BTreeMap, HashMap};
use std::path::{Path, PathBuf};

use axum::extract::State;
use axum::response::{IntoResponse, Response};
use axum::routing::post;
use axum::Router;
use lanrurugi_core::entities::PageIdentity;
use lanrurugi_core::ids::{ArchiveId, StampId};
use lanrurugi_scanner::fingerprints::FingerprintStore;
use serde_json::{json, Value};
use tokio::sync::Mutex;
use tokio_util::sync::CancellationToken;

use crate::AppState;

pub fn router() -> Router<AppState> {
    Router::new().route(
        "/database/fingerprint-backfill",
        post(start_fingerprints).delete(stop_fingerprints),
    )
}

type Running = Mutex<Option<(String, CancellationToken)>>;

static FINGERPRINTS: Running = Mutex::const_new(None);
/// Set once every bookmark and stamp has been given an anchor in the current form; stops
/// [`anchor_marks_once`]. 034 added the normalized picture hash and 035 gave ToC entries their own
/// anchors, so this pass runs once more and rewrites only what is missing or stale.
const ANCHORS_DONE_KEY: &str = "LANRURUGI_PAGE_ANCHORS_035";
/// Older markers, superseded by [`ANCHORS_DONE_KEY`] and deleted when that is set.
const ANCHORS_DONE_KEY_034: &str = "LANRURUGI_PAGE_ANCHORS_034";
const ANCHORS_DONE_KEY_031: &str = "LANRURUGI_PAGE_ANCHORS_031";

/// Archives per batch before progress, cancellation and load are checked again.
const BATCH: usize = 32;

async fn start_fingerprints(State(state): State<AppState>) -> Response {
    if crate::storage_warnings::cache_work_held() {
        return crate::common::error(
            axum::http::StatusCode::CONFLICT,
            "fingerprint_backfill",
            "the cache directory is not mounted; mount it or choose to go ahead first",
        );
    }
    start(
        &state,
        &FINGERPRINTS,
        "fingerprint_backfill",
        |state, job, cancel| async move {
            // Runs in a `job-worker` child (032).
            let report = crate::job_worker::job_progress(&state, &job);
            let in_process_report = report.clone();
            let cancel = &cancel;
            crate::job_worker::run_job(
                &state,
                crate::job_worker::JobKind::FingerprintBackfill,
                Value::Null,
                cancel,
                crate::job_worker::on_progress(report),
                |ctx| async move { fingerprint_job(&ctx, cancel, in_process_report, Value::Null).await },
            )
            .await
        },
    )
    .await
}

async fn stop_fingerprints() -> Response {
    stop(&FINGERPRINTS, "fingerprint_backfill_stop").await
}

/// One at a time: a second start joins the running job.
async fn start<F, Fut>(state: &AppState, running: &'static Running, name: &str, work: F) -> Response
where
    F: FnOnce(AppState, String, CancellationToken) -> Fut + Send + 'static,
    Fut: std::future::Future<Output = Result<Value, String>> + Send + 'static,
{
    let cancel = CancellationToken::new();
    let job_id = {
        let mut guard = running.lock().await;
        if let Some((id, _)) = guard.as_ref() {
            return axum::Json(json!({
                "operation": name,
                "success": 1,
                "job": id,
                "already_running": true,
            }))
            .into_response();
        }
        let id = state.jobs.create(name).await;
        *guard = Some((id.clone(), cancel.clone()));
        id
    };
    let task_state = state.clone();
    let task_job = job_id.clone();
    tokio::spawn(async move {
        task_state.jobs.mark_active(&task_job).await;
        match work(task_state.clone(), task_job.clone(), cancel).await {
            Ok(result) => task_state.jobs.finish(&task_job, result).await,
            Err(e) => task_state.jobs.fail(&task_job, e).await,
        }
        *running.lock().await = None;
    });
    axum::Json(json!({ "operation": name, "success": 1, "job": job_id })).into_response()
}

async fn stop(running: &'static Running, name: &str) -> Response {
    let guard = running.lock().await.clone();
    if let Some((_, cancel)) = &guard {
        cancel.cancel();
    }
    axum::Json(json!({ "operation": name, "success": 1, "stopped": guard.is_some() }))
        .into_response()
}

/// Waits out the throttle's backoff, or returns early on cancellation.
async fn pause(
    throttle: &mut crate::recommend_precompute::LoadThrottle,
    started: std::time::Instant,
    cancel: &CancellationToken,
) {
    let delay = throttle.sample_and_backoff(started.elapsed());
    if !delay.is_zero() {
        tokio::select! {
            _ = tokio::time::sleep(delay) => {}
            _ = cancel.cancelled() => {}
        }
    }
}

/// Records the directory layer of every archive's page fingerprints; a `job-worker` job.
pub(crate) async fn fingerprint_job(
    ctx: &crate::job_worker::JobContext,
    cancel: &CancellationToken,
    progress: impl Fn(usize, usize),
    _params: Value,
) -> Result<Value, String> {
    let archives = ctx
        .repos
        .archives
        .list_all()
        .await
        .map_err(|e| e.to_string())?;
    let all: Vec<(ArchiveId, PathBuf)> = archives
        .into_iter()
        .filter(|a| !a.file.trim().is_empty())
        .map(|a| (a.id, PathBuf::from(a.file)))
        .collect();
    let total = all.len();
    // Disk-bound like the BLAKE3 backfill: parallel reads on spinning disks seek against each other.
    let threads = crate::recommend_precompute::precompute_worker_budget().min(2);
    let pool = std::sync::Arc::new(
        rayon::ThreadPoolBuilder::new()
            .exit_handler(|_| lanrurugi_core::concurrency::release_this_thread())
            .num_threads(threads)
            .thread_name(|i| format!("fingerprint-backfill-{i}"))
            .build()
            .map_err(|e| e.to_string())?,
    );
    let store = FingerprintStore::new(&ctx.library.cache_dir);
    let mut throttle = crate::recommend_precompute::LoadThrottle::new();
    let (mut done, mut filled, mut failed, mut cancelled) = (0usize, 0usize, 0usize, false);
    for batch in all.chunks(BATCH) {
        if cancel.is_cancelled() {
            cancelled = true;
            break;
        }
        let started = std::time::Instant::now();
        let batch = batch.to_vec();
        let pool = pool.clone();
        let store = store.clone();
        let outcomes = lanrurugi_core::concurrency::run_blocking(move || {
            use rayon::prelude::*;
            pool.install(|| {
                batch
                    .into_par_iter()
                    .map(|(id, path)| {
                        if store.load(id.as_str(), &path).is_some() {
                            return Ok(false);
                        }
                        store.layer1(id.as_str(), &path).map(|_| true).map_err(|e| {
                            tracing::debug!(%id, error = %e, "could not record page fingerprints");
                        })
                    })
                    .collect::<Vec<_>>()
            })
        })
        .await
        .map_err(|e| e.to_string())?;
        for outcome in outcomes {
            match outcome {
                Ok(true) => filled += 1,
                Ok(false) => {}
                Err(()) => failed += 1,
            }
            done += 1;
        }
        progress(done, total);
        pause(&mut throttle, started, cancel).await;
    }
    Ok(json!({
        "archives": total,
        "filled": filled,
        "failed": failed,
        "cancelled": cancelled,
    }))
}

#[derive(Debug, Default, PartialEq, Eq)]
pub(crate) struct AnchorSummary {
    pub bookmarks: usize,
    pub stamps: usize,
    pub chapters: usize,
    pub anchored: usize,
    pub skipped: usize,
}

/// Runs [`anchor_marks`] as a Jobs-page job unless it already completed once.
pub async fn anchor_marks_once(state: &AppState) {
    // Held for an unmounted cache directory; started again when the administrator goes ahead.
    if crate::storage_warnings::cache_work_held() {
        return;
    }
    let done = match state.redis.config.get().await {
        Ok(mut conn) => {
            deadpool_redis::redis::AsyncCommands::exists::<_, bool>(&mut conn, ANCHORS_DONE_KEY)
                .await
                .unwrap_or(false)
        }
        Err(_) => return,
    };
    if done {
        return;
    }
    let job_id = state.jobs.create("page_anchors").await;
    state.jobs.mark_active(&job_id).await;
    match anchor_marks(state, &job_id).await {
        Ok(summary) => {
            if let Ok(mut conn) = state.redis.config.get().await {
                let _: Result<(), _> =
                    deadpool_redis::redis::AsyncCommands::set(&mut conn, ANCHORS_DONE_KEY, "1")
                        .await;
                let _: Result<(), _> = deadpool_redis::redis::AsyncCommands::del(
                    &mut conn,
                    &[ANCHORS_DONE_KEY_034, ANCHORS_DONE_KEY_031],
                )
                .await;
            }
            state
                .jobs
                .finish(
                    &job_id,
                    json!({
                        "bookmarks": summary.bookmarks,
                        "stamps": summary.stamps,
                        "chapters": summary.chapters,
                        "anchored": summary.anchored,
                        "skipped": summary.skipped,
                    }),
                )
                .await;
        }
        Err(e) => state.jobs.fail(&job_id, e).await,
    }
}

/// A bookmark or stamp to anchor.
enum Mark {
    Bookmark(u32, bool),
    Stamp(StampId, u32),
    /// A ToC entry, matched by name because a chapter code can move pages.
    Chapter(String, u32),
}

impl Mark {
    fn page(&self) -> u32 {
        match self {
            Mark::Bookmark(page, _) | Mark::Stamp(_, page) | Mark::Chapter(_, page) => *page,
        }
    }
}

/// Gives each bookmark and stamp whose anchor is missing or stale the identity of the page it is
/// on. Those of an archive that is gone or unreadable stay without one (`skipped`).
pub(crate) async fn anchor_marks(state: &AppState, job_id: &str) -> Result<AnchorSummary, String> {
    let mut summary = AnchorSummary::default();
    let mut by_archive: BTreeMap<String, Vec<(Mark, Option<PageIdentity>)>> = BTreeMap::new();
    for bookmark in state
        .bookmarks
        .list_all()
        .await
        .map_err(|e| e.to_string())?
    {
        summary.bookmarks += 1;
        by_archive.entry(bookmark.archive_id).or_default().push((
            Mark::Bookmark(bookmark.page, bookmark.quick),
            bookmark.anchor,
        ));
    }
    let archives = state
        .repos
        .archives
        .list_all()
        .await
        .map_err(|e| e.to_string())?;
    let mut records: HashMap<String, lanrurugi_core::entities::Archive> = HashMap::new();
    for archive in archives {
        for stamp_id in &archive.stamp_ids {
            let Ok(Some(stamp)) = state.repos.stamps.get(stamp_id).await else {
                continue;
            };
            let Some(page) = stamp.page() else { continue };
            summary.stamps += 1;
            by_archive
                .entry(archive.id.as_str().to_string())
                .or_default()
                .push((Mark::Stamp(stamp_id.clone(), page), stamp.anchor));
        }
        for entry in &archive.toc {
            summary.chapters += 1;
            by_archive
                .entry(archive.id.as_str().to_string())
                .or_default()
                .push((
                    Mark::Chapter(entry.name.clone(), entry.page),
                    entry.anchor.clone(),
                ));
        }
        records.insert(archive.id.as_str().to_string(), archive);
    }

    let total = by_archive.len();
    let store = FingerprintStore::new(&state.library.cache_dir);
    let mut throttle = crate::recommend_precompute::LoadThrottle::new();
    for (done, (archive_id, marks)) in by_archive.into_iter().enumerate() {
        let started = std::time::Instant::now();
        let Some(archive) = records.get(&archive_id) else {
            // No archive to read a page from; the mark keeps working without an anchor.
            summary.skipped += marks.iter().filter(|(_, a)| a.is_none()).count();
            continue;
        };
        let store = store.clone();
        let id = archive_id.clone();
        let file = archive.file.clone();
        let blake3 = archive.blake3.clone();
        let stored: Vec<(u32, Option<PageIdentity>)> =
            marks.iter().map(|(m, a)| (m.page(), a.clone())).collect();
        let fresh: Vec<Option<Option<PageIdentity>>> = tokio::task::spawn_blocking(move || {
            let path = Path::new(&file);
            let current = crate::page_relocate::new_pages(&store, &id, path, blake3.as_deref());
            let mut known: HashMap<u32, Option<PageIdentity>> = HashMap::new();
            stored
                .into_iter()
                .map(|(page, anchor)| {
                    if anchor_still_matches(anchor.as_ref(), &current, page) {
                        return None;
                    }
                    Some(
                        known
                            .entry(page)
                            .or_insert_with(|| {
                                crate::page_relocate::page_identity(
                                    &store, &id, path, &current, page,
                                )
                            })
                            .clone(),
                    )
                })
                .collect()
        })
        .await
        .map_err(|e| e.to_string())?;
        for ((mark, _), fresh) in marks.into_iter().zip(fresh) {
            let Some(fresh) = fresh else { continue };
            let Some(anchor) = fresh else {
                summary.skipped += 1;
                continue;
            };
            let written = match &mark {
                Mark::Bookmark(page, quick) => state
                    .bookmarks
                    .set_anchor(&archive_id, *page, *quick, &anchor)
                    .await
                    .map_err(|e| e.to_string()),
                Mark::Stamp(stamp_id, _) => state
                    .repos
                    .stamps
                    .set_anchor(stamp_id, &anchor)
                    .await
                    .map_err(|e| e.to_string()),
                Mark::Chapter(name, _) => {
                    let archive_id = ArchiveId::from(archive_id.as_str());
                    let name = name.clone();
                    let anchor = anchor.clone();
                    state
                        .lifecycle
                        .update_archive(&archive_id, move |archive| {
                            if let Some(entry) = archive.toc.iter_mut().find(|t| t.name == name) {
                                entry.anchor = Some(anchor);
                            }
                        })
                        .await
                        .map(|found| found.is_some())
                        .map_err(|e| e.to_string())
                }
            };
            match written {
                Ok(true) => summary.anchored += 1,
                // Deleted meanwhile.
                Ok(false) => {}
                Err(e) => {
                    tracing::warn!(%archive_id, page = mark.page(), error = %e, "could not record which page a mark is on");
                    summary.skipped += 1;
                }
            }
        }
        state
            .jobs
            .set_progress(job_id, (done + 1) as f32 / total.max(1) as f32)
            .await;
        pause(&mut throttle, started, &CancellationToken::new()).await;
    }
    Ok(summary)
}

/// Whether a stored anchor still describes the archive's page at that number.
fn anchor_still_matches(
    anchor: Option<&PageIdentity>,
    pages: &[crate::page_relocate::NewPage],
    page: u32,
) -> bool {
    let (Some(anchor), Some(current)) = (anchor, pages.get((page as usize).wrapping_sub(1))) else {
        return false;
    };
    anchor.name == current.name
        && anchor.size == current.size
        && (!current.hashable
            || (anchor.sha1.is_some()
                && anchor
                    .phash
                    .as_deref()
                    .is_some_and(crate::page_relocate::picture_is_current)))
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::page_relocate::NewPage;

    #[test]
    fn a_matching_anchor_is_kept_and_a_stale_one_is_not() {
        let pages = vec![NewPage {
            name: "1.jpg".into(),
            size: Some(5),
            hashable: true,
        }];
        let good = PageIdentity {
            name: "1.jpg".into(),
            size: Some(5),
            sha1: Some("ab".repeat(20)),
            phash: Some(format!("{}/{}", "cd".repeat(8), "ef".repeat(8))),
        };
        assert!(anchor_still_matches(Some(&good), &pages, 1));
        // Recorded before 034: only the plain picture hash, so it is anchored again.
        let plain_only = PageIdentity {
            phash: Some("cd".repeat(8)),
            ..good.clone()
        };
        assert!(!anchor_still_matches(Some(&plain_only), &pages, 1));
        let resized = PageIdentity {
            size: Some(6),
            ..good.clone()
        };
        assert!(!anchor_still_matches(Some(&resized), &pages, 1));
        let unhashed = PageIdentity {
            sha1: None,
            ..good.clone()
        };
        assert!(!anchor_still_matches(Some(&unhashed), &pages, 1));
        assert!(!anchor_still_matches(Some(&good), &pages, 2));
        assert!(!anchor_still_matches(None, &pages, 1));
    }
}
