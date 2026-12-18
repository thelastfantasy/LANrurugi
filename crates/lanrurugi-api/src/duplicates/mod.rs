//! Duplicate detection and review (spec 024).
//!
//! Replaces legacy's cover-SHA-1 grouping with a perceptual hash plus metadata evidence, keeps the
//! legacy `LRR_DUPLICATE_GROUPS` hash in sync, and exposes the group/compare/decision endpoints the
//! new `/duplicates` page uses. The legacy read endpoint (`GET /database/duplicates`) is unchanged.

pub mod compare_cache;
pub mod cover;
pub mod decisions;
pub mod deep;
pub mod detect;
pub mod listing;
pub mod model;
pub mod patching;
pub mod review;
pub mod scan;

use std::collections::{HashMap, HashSet};
use std::sync::atomic::{AtomicU64, Ordering};
use std::sync::OnceLock;
use std::time::{Duration, Instant};

use axum::extract::{Path, Query, State};
use axum::http::StatusCode;
use axum::response::sse::{Event, KeepAlive, Sse};
use axum::response::{IntoResponse, Response};
use axum::routing::{delete, get, post};
use axum::Router;
use deadpool_redis::redis::AsyncCommands;
use futures_util::StreamExt;
use serde::Deserialize;
use serde_json::json;
use tokio::sync::broadcast;
use tokio_stream::wrappers::BroadcastStream;

use crate::common::error;
use crate::AppState;
use model::{ArchiveMeta, DecisionRecord, GroupRecord};

const GROUPS_KEY: &str = "LANRURUGI_DUP_GROUPS";

pub fn router() -> Router<AppState> {
    Router::new()
        .route("/database/duplicates", delete(clear_duplicates))
        .route(
            "/database/duplicates/scan",
            post(scan_duplicates).delete(stop_duplicates),
        )
        .route("/database/duplicates/events", get(scan_events))
        .route("/database/duplicates/groups", get(list_groups))
        .route("/database/duplicates/pending", get(pending_index))
        .route("/database/duplicates/groups/{key}", get(group_detail))
        .route("/database/duplicates/compare", get(compare_pair))
        .route(
            "/database/duplicates/compare/progress",
            get(compare_progress),
        )
        .route("/database/duplicates/patch", post(patching::create_patch))
        .route(
            "/database/duplicates/decisions",
            get(get_decisions).post(put_decisions),
        )
}

#[derive(Debug, Deserialize, Default)]
struct ScanParams {
    threshold: Option<u32>,
    /// `cover` (default) or `deep` (034).
    mode: Option<scan::ScanMode>,
}

async fn scan_duplicates(
    State(state): State<AppState>,
    Query(params): Query<ScanParams>,
) -> Response {
    let threshold = params.threshold.unwrap_or(detect::DEFAULT_THRESHOLD);
    if threshold > detect::MAX_THRESHOLD {
        return error(
            StatusCode::BAD_REQUEST,
            "find_duplicates",
            "threshold must be between 0 and 7",
        );
    }
    let mode = params.mode.unwrap_or_default();
    if mode == scan::ScanMode::Deep && crate::storage_warnings::cache_work_held() {
        return error(
            StatusCode::CONFLICT,
            "find_duplicates",
            "the cache directory is not mounted; mount it or choose to go ahead first",
        );
    }
    let Some(job_id) = scan::start_scan(&state, threshold, mode).await else {
        return error(
            StatusCode::CONFLICT,
            "find_duplicates",
            "a duplicate scan is already running",
        );
    };

    axum::Json(json!({"operation": "find_duplicates", "success": 1, "job": job_id})).into_response()
}

/// `DELETE /database/duplicates/scan` — stops the running scan between covers; the groups stored so
/// far stay.
async fn stop_duplicates() -> Response {
    axum::Json(
        json!({ "operation": "find_duplicates_stop", "success": 1, "stopped": scan::stop_scan() }),
    )
    .into_response()
}

/// The message a scan stopped by its caller ends with; the server turns it into "cancelled" (or,
/// when a restore was the reason, the restore message).
pub(crate) const SCAN_CANCELLED: &str = "duplicate scan stopped";

/// [`run_scan`] as a `job-worker` job: `params` carries the threshold and the mode.
pub(crate) async fn scan_job(
    ctx: &crate::job_worker::JobContext,
    cancel: &tokio_util::sync::CancellationToken,
    report: &(dyn Fn(crate::job_worker::Message) + Send + Sync),
    params: serde_json::Value,
) -> Result<serde_json::Value, String> {
    let threshold = params
        .get("threshold")
        .and_then(|t| t.as_u64())
        .map(|t| t as u32)
        .unwrap_or(detect::DEFAULT_THRESHOLD);
    let mode = params
        .get("mode")
        .and_then(|m| serde_json::from_value(m.clone()).ok())
        .unwrap_or_default();
    let found = run_scan(ctx, threshold, mode, cancel, report).await?;
    Ok(json!({ "groups_found": found }))
}

/// What a scan reports while it runs: a fraction for the Jobs page, its phase for the duplicates
/// page, and a notice whenever the stored groups (`groups`) or anything else on that page
/// (`changed`) changed. The server turns these into its own progress and page events.
fn phase(
    report: &(dyn Fn(crate::job_worker::Message) + Send + Sync),
    phase: scan::ScanPhase,
    done: usize,
    total: usize,
) {
    let phase = serde_json::to_value(phase)
        .ok()
        .and_then(|v| v.as_str().map(str::to_string))
        .unwrap_or_default();
    report(crate::job_worker::Message::Phase { phase, done, total });
}

fn notice(report: &(dyn Fn(crate::job_worker::Message) + Send + Sync), what: &str) {
    report(crate::job_worker::Message::Notice(what.to_string()));
}

pub(crate) async fn run_scan(
    ctx: &crate::job_worker::JobContext,
    threshold: u32,
    mode: scan::ScanMode,
    cancel: &tokio_util::sync::CancellationToken,
    report: &(dyn Fn(crate::job_worker::Message) + Send + Sync),
) -> Result<usize, String> {
    // A restore replaces the keyspace; stop before hashing covers into records that may not exist
    // afterwards.
    if cancel.is_cancelled() {
        return Err(SCAN_CANCELLED.to_string());
    }
    let archives = ctx
        .repos
        .archives
        .list_all()
        .await
        .map_err(|e| e.to_string())?;
    // Only catalogued archives with a real file are candidates; an unfinished ingest has no cover,
    // and one still in its metadata run is not offered for deletion (spec 025). A record whose
    // `file` is a directory (seen on a real library: empty name, path ending in `/`) has no file.
    let pending = crate::visibility::pending_ids_in(&ctx.redis.archive).await;
    let mut metas: Vec<ArchiveMeta> = archives
        .iter()
        .filter(|a| has_archive_file(&a.file) && a.pagecount > 0)
        .filter(|a| !pending.contains(a.id.as_str()))
        .map(|a| ArchiveMeta {
            id: a.id.as_str().to_string(),
            title: a.title.clone(),
            tags: split_tags(&a.tags.as_string()),
            pages: a.pagecount,
            size: a.arcsize,
        })
        .collect();
    let library_ids: HashSet<String> = archives.iter().map(|a| a.id.as_str().to_string()).collect();

    // Members are compared as the reader shows them: a `.patch.zip` adds pages.
    let files: HashMap<String, String> = archives
        .iter()
        .map(|a| (a.id.as_str().to_string(), a.file.clone()))
        .collect();
    let blake3s: HashMap<String, String> = archives
        .iter()
        .filter_map(|a| {
            Some((
                a.id.as_str().to_string(),
                a.blake3.clone()?.to_ascii_lowercase(),
            ))
        })
        .collect();
    let candidates: Vec<(String, String, Option<String>)> = metas
        .iter()
        .filter_map(|m| {
            files
                .get(&m.id)
                .map(|f| (m.id.clone(), f.clone(), blake3s.get(&m.id).cloned()))
        })
        .collect();
    let files_for_sweep = files.clone();
    let mut patch_states: HashMap<String, patching::PatchState> =
        lanrurugi_core::concurrency::run_blocking(move || {
            let swept = scan::sweep_patch_temps(&files_for_sweep);
            if swept > 0 {
                tracing::info!(swept, "removed leftover patch temp files");
            }
            candidates
                .iter()
                .filter_map(|(id, file, blake3)| {
                    patching::patch_state(std::path::Path::new(file), blake3.as_deref())
                        .map(|s| (id.clone(), s))
                })
                .collect()
        })
        .await
        .map_err(|e| e.to_string())?;
    for meta in metas.iter_mut() {
        if let Some(patch) = patch_states.get(&meta.id) {
            meta.pages += patch.pages;
        }
    }
    report(crate::job_worker::Message::Fraction(0.05));

    let ids: Vec<String> = metas.iter().map(|m| m.id.clone()).collect();
    let rejects = decisions::load_rejects(ctx).await;
    // Cached covers first, then the rest one by one. The groups found so far are published as they
    // grow, so the page can show them while the scan runs (it warns they may still change).
    let mut hashes = cover::cached(ctx, &ids).await;
    let missing: Vec<&String> = ids.iter().filter(|id| !hashes.contains_key(*id)).collect();
    let mut published: Option<Vec<String>> = None;
    phase(report, scan::ScanPhase::Covers, 0, missing.len());
    publish_partial(
        ctx,
        report,
        &metas,
        &hashes,
        threshold,
        &rejects,
        &mut published,
    )
    .await?;
    let mut last_tick = Instant::now();
    let mut last_publish = Instant::now();
    let mut no_cover = 0usize;
    let deep = mode == scan::ScanMode::Deep;
    // A deep scan leaves room in the job's fraction for its two page phases.
    let cover_span = if deep { 0.3 } else { 0.55 };
    for (done, id) in missing.iter().enumerate() {
        if cancel.is_cancelled() {
            return Err(SCAN_CANCELLED.to_string());
        }
        match cover::hash_and_store(ctx, id).await {
            Some(bytes) => {
                hashes.insert((*id).clone(), bytes);
            }
            None => no_cover += 1,
        }
        if last_tick.elapsed() >= PROGRESS_INTERVAL {
            phase(report, scan::ScanPhase::Covers, done + 1, missing.len());
            let fraction = (done + 1) as f32 / missing.len() as f32;
            report(crate::job_worker::Message::Fraction(
                0.05 + cover_span * fraction,
            ));
            if last_publish.elapsed() >= PARTIAL_PUBLISH_INTERVAL {
                publish_partial(
                    ctx,
                    report,
                    &metas,
                    &hashes,
                    threshold,
                    &rejects,
                    &mut published,
                )
                .await?;
                last_publish = Instant::now();
            }
            notice(report, "changed");
            last_tick = Instant::now();
        }
    }
    scan::store_no_cover(ctx, no_cover).await;
    if no_cover > 0 {
        tracing::info!(
            no_cover,
            "duplicate scan skipped archives without a cover thumbnail"
        );
    }
    let deep_found = if deep {
        deep_pass(ctx, &metas, &files, &rejects, cancel, report).await?
    } else {
        deep::Verified::default()
    };
    report(crate::job_worker::Message::Fraction(0.6));

    phase(report, scan::ScanPhase::Grouping, 0, 0);
    notice(report, "changed");
    let metas_for_task = metas.clone();
    let hashes_for_task = hashes.clone();
    // A pair its pages show to be containment is never a duplicate edge, however alike the covers.
    let mut rejects_for_task = rejects.clone();
    rejects_for_task.extend(
        deep_found
            .containment
            .iter()
            .map(|p| detect_ordered(&p.a, &p.b)),
    );
    let page_pairs = deep_found.duplicates.clone();
    let mut groups = lanrurugi_core::concurrency::run_blocking(move || {
        detect::build_groups(
            &metas_for_task,
            &hashes_for_task,
            threshold,
            now_secs(),
            &rejects_for_task,
            &page_pairs,
        )
    })
    .await
    .map_err(|e| e.to_string())?;
    let hashes_for_regroup = hashes.clone();
    groups = groups
        .iter()
        .flat_map(|group| detect::regroup_by_pairs(group, &hashes_for_regroup))
        .collect();
    let containment: Vec<_> = deep_found
        .containment
        .iter()
        .filter(|p| !rejects.contains(&detect_ordered(&p.a, &p.b)))
        .cloned()
        .collect();
    groups.extend(deep::containment_groups(&containment, now_secs()));
    phase(report, scan::ScanPhase::Patches, 0, 0);
    notice(report, "changed");
    attach_patch_info(&mut groups, &mut patch_states, &files, &blake3s).await?;

    store_groups(ctx, &groups).await?;
    notice(report, "groups");
    notice(report, "changed");
    // Semantic review: one model call per group without a cached verdict. `ensure_with` reuses one
    // loaded map for the whole pass and stores both the content-keyed verdict and the group-keyed
    // copy the read endpoints use.
    let mut reviews = review::load_all(ctx).await;
    for (done, group) in groups.iter().enumerate() {
        if cancel.is_cancelled() {
            return Err(SCAN_CANCELLED.to_string());
        }
        if last_tick.elapsed() >= PROGRESS_INTERVAL {
            phase(report, scan::ScanPhase::Reviewing, done, groups.len());
            report(crate::job_worker::Message::Fraction(
                0.6 + 0.35 * done as f32 / groups.len() as f32,
            ));
            notice(report, "changed");
            last_tick = Instant::now();
        }
        // Containment is not a duplicate: nothing to keep or discard.
        if group.containment {
            continue;
        }
        if group.patch_links.is_empty() {
            review::ensure_with(ctx, group, &metas, &mut reviews).await;
        } else {
            review::store_patched_verdict(ctx, group, &mut reviews).await;
        }
    }

    phase(report, scan::ScanPhase::Cleanup, 0, 0);
    notice(report, "changed");
    scan::prune(ctx, &library_ids, &groups, &metas).await;

    report(crate::job_worker::Message::Fraction(1.0));
    Ok(groups.len())
}

fn detect_ordered(a: &str, b: &str) -> (String, String) {
    if a <= b {
        (a.to_string(), b.to_string())
    } else {
        (b.to_string(), a.to_string())
    }
}

/// The deep scan's page phases (034): fingerprints for every archive with a file, candidate pairs
/// from identical page files and sampled pictures, then a page-by-page check of each candidate.
async fn deep_pass(
    ctx: &crate::job_worker::JobContext,
    metas: &[ArchiveMeta],
    files: &HashMap<String, String>,
    rejects: &HashSet<(String, String)>,
    cancel: &tokio_util::sync::CancellationToken,
    report: &(dyn Fn(crate::job_worker::Message) + Send + Sync),
) -> Result<deep::Verified, String> {
    let store = lanrurugi_scanner::fingerprints::FingerprintStore::new(&ctx.library.cache_dir);
    let inputs: HashMap<String, deep::DeepInput> = metas
        .iter()
        .filter_map(|m| {
            let file = files.get(&m.id)?;
            Some((
                m.id.clone(),
                deep::DeepInput {
                    id: m.id.clone(),
                    path: file.into(),
                },
            ))
        })
        .collect();
    let mut ordered_inputs: Vec<deep::DeepInput> = inputs.values().cloned().collect();
    ordered_inputs.sort_by(|a, b| a.id.cmp(&b.id));

    phase(
        report,
        scan::ScanPhase::Fingerprints,
        0,
        ordered_inputs.len(),
    );
    notice(report, "changed");
    let started = Instant::now();
    let tick = |phase_name: scan::ScanPhase, base: f32, span: f32| {
        move |done: usize, total: usize| {
            phase(report, phase_name, done, total);
            report(crate::job_worker::Message::Fraction(
                base + span * done as f32 / total.max(1) as f32,
            ));
            notice(report, "changed");
        }
    };
    let prepared = deep::prepare(
        &store,
        ordered_inputs,
        cancel,
        &tick(scan::ScanPhase::Fingerprints, 0.35, 0.15),
    )
    .await?;

    let mut candidates: HashSet<(String, String)> =
        deep::identical_page_candidates(&prepared.files);
    let identical = candidates.len();
    candidates.extend(deep::sampled_candidates(&prepared.samples));
    candidates.retain(|pair| !rejects.contains(pair));
    let mut candidates: Vec<(String, String)> = candidates.into_iter().collect();
    candidates.sort();

    phase(report, scan::ScanPhase::Verify, 0, candidates.len());
    notice(report, "changed");
    let candidate_count = candidates.len();
    let verified = deep::verify(
        &store,
        candidates,
        &inputs,
        cancel,
        &tick(scan::ScanPhase::Verify, 0.5, 0.1),
    )
    .await?;
    tracing::info!(
        archives = inputs.len(),
        skipped = prepared.skipped,
        candidates = candidate_count,
        identical_file_candidates = identical,
        duplicates = verified.duplicates.len(),
        containment = verified.containment.len(),
        decoded_for_samples = prepared.decoded,
        decoded_for_verify = verified.decoded,
        elapsed_ms = started.elapsed().as_millis() as u64,
        "deep duplicate scan: page phases done"
    );
    Ok(verified)
}

/// Whether an archive record points at a file: not empty, and not a directory path (a damaged
/// record seen on a real library had its library folder, ending in `/`, as its file).
fn has_archive_file(file: &str) -> bool {
    let file = file.trim();
    !file.is_empty() && !file.ends_with('/') && !file.ends_with(std::path::MAIN_SEPARATOR)
}

/// How often a running scan updates the progress it reports.
const PROGRESS_INTERVAL: Duration = Duration::from_secs(1);

/// How often a running scan republishes the groups found so far.
const PARTIAL_PUBLISH_INTERVAL: Duration = Duration::from_secs(2);

/// Groups the covers hashed so far and stores them, without the patch links or model reviews the
/// final pass adds.
async fn publish_partial(
    ctx: &crate::job_worker::JobContext,
    report: &(dyn Fn(crate::job_worker::Message) + Send + Sync),
    metas: &[ArchiveMeta],
    hashes: &HashMap<String, [u8; 8]>,
    threshold: u32,
    rejects: &HashSet<(String, String)>,
    published: &mut Option<Vec<String>>,
) -> Result<(), String> {
    let metas = metas.to_vec();
    let hashes = hashes.clone();
    let rejects = rejects.clone();
    let groups = lanrurugi_core::concurrency::run_blocking(move || {
        detect::build_groups(&metas, &hashes, threshold, now_secs(), &rejects, &[])
            .iter()
            .flat_map(|group| detect::regroup_by_pairs(group, &hashes))
            .collect::<Vec<_>>()
    })
    .await
    .map_err(|e| e.to_string())?;
    // Nothing to write or announce when the same groups came out again — the usual case on a
    // rescan, where nearly every cover hash is already cached.
    let mut keys: Vec<String> = groups.iter().map(|g| group_key(&g.members)).collect();
    keys.sort();
    if published.as_ref() == Some(&keys) {
        return Ok(());
    }
    store_groups(ctx, &groups).await?;
    *published = Some(keys);
    notice(report, "groups");
    Ok(())
}

/// Replaces the stored groups in one transaction, so a reader never sees the
/// set half-written.
async fn store_groups(
    ctx: &crate::job_worker::JobContext,
    groups: &[GroupRecord],
) -> Result<(), String> {
    let mut conn = ctx.redis.config.get().await.map_err(|e| e.to_string())?;
    let mut pipe = deadpool_redis::redis::pipe();
    pipe.atomic().del(GROUPS_KEY);
    for group in groups {
        pipe.hset(
            GROUPS_KEY,
            group_key(&group.members),
            serde_json::to_string(group).unwrap_or_default(),
        );
    }
    pipe.query_async::<()>(&mut conn)
        .await
        .map_err(|e| e.to_string())?;
    Ok(())
}

/// Drops `archive_id` from the stored groups when it is purged from the library: a group left with
/// fewer than two members goes, and so do the pairs, the chained middle and the patch links that
/// named it. Running this as the record disappears keeps the listing honest until the next scan
/// would rebuild it anyway.
///
/// `WATCH` guards the read-modify-write against a scan's `store_groups` replacement landing between
/// them; a lost race just retries with the fresh table.
pub async fn forget_archive(state: &AppState, archive_id: &str) -> Result<usize, String> {
    let mut conn = state.redis.config.get().await.map_err(|e| e.to_string())?;
    let touched = forget_archive_in(&mut conn, archive_id).await?;
    if touched > 0 {
        GROUPS_REVISION.fetch_add(1, Ordering::Relaxed);
        notify_changed();
    }
    Ok(touched)
}

async fn forget_archive_in(
    conn: &mut deadpool_redis::Connection,
    archive_id: &str,
) -> Result<usize, String> {
    use deadpool_redis::redis::cmd;
    for attempt in 0..4 {
        cmd("WATCH")
            .arg(GROUPS_KEY)
            .query_async::<()>(&mut *conn)
            .await
            .map_err(|e| e.to_string())?;
        let raw: HashMap<String, String> = match conn.hgetall(GROUPS_KEY).await {
            Ok(raw) => raw,
            Err(e) => {
                let _ = cmd("UNWATCH").query_async::<()>(&mut *conn).await;
                return Err(e.to_string());
            }
        };
        let mut pipe = deadpool_redis::redis::pipe();
        pipe.atomic();
        let mut touched = 0usize;
        for (field, stored) in raw {
            let Ok(mut group) = serde_json::from_str::<GroupRecord>(&stored) else {
                continue;
            };
            if !group.members.iter().any(|member| member == archive_id) {
                continue;
            }
            touched += 1;
            group.members.retain(|member| member != archive_id);
            group
                .pairs
                .retain(|pair| pair.a != archive_id && pair.b != archive_id);
            group.patch_pages.remove(archive_id);
            group
                .patch_links
                .retain(|link| link.target != archive_id && link.source != archive_id);
            if group.middle.as_deref() == Some(archive_id) {
                group.middle = None;
            }
            pipe.hdel(GROUPS_KEY, &field).ignore();
            if group.members.len() >= 2 {
                pipe.hset(
                    GROUPS_KEY,
                    group_key(&group.members),
                    serde_json::to_string(&group).unwrap_or_default(),
                )
                .ignore();
            }
        }
        if touched == 0 {
            let _ = cmd("UNWATCH").query_async::<()>(&mut *conn).await;
            return Ok(0);
        }
        // A transaction aborted by the `WATCH` answers nil, which `()` would accept as success.
        match pipe.query_async::<Option<()>>(&mut *conn).await {
            Ok(Some(())) => return Ok(touched),
            Ok(None) | Err(_) if attempt < 3 => continue,
            Ok(None) => break,
            Err(e) => {
                let _ = cmd("UNWATCH").query_async::<()>(conn).await;
                return Err(e.to_string());
            }
        }
    }
    Err("duplicate groups kept changing while the archive was dropped from them".to_string())
}

/// Bumped whenever the stored groups are replaced or cleared, so the page refetches them only when
/// they changed rather than on every progress update. A scan's replacements arrive as a `groups`
/// notice ([`scan_event`]), since the scan may run in a `job-worker` child.
static GROUPS_REVISION: AtomicU64 = AtomicU64::new(0);

/// Bumped whenever a decision is written: the pending index depends on which groups are still
/// waiting for a review, not just on the scan that produced them.
static DECISIONS_REVISION: AtomicU64 = AtomicU64::new(0);

/// The last index handed out, rebuilt only when the scan or a decision changed. A page load asks
/// for this once and keeps it for the session, so the answer is cached rather than re-read.
static PENDING_INDEX: std::sync::Mutex<Option<PendingIndex>> = std::sync::Mutex::new(None);

#[derive(Clone)]
struct PendingIndex {
    groups_revision: u64,
    decisions_revision: u64,
    payload: serde_json::Value,
}

/// Turns one message from a running scan into this process's page state.
pub(crate) fn scan_event(message: crate::job_worker::Message) {
    use crate::job_worker::Message;
    match message {
        Message::Phase { phase, done, total } => {
            if let Ok(phase) = serde_json::from_value::<scan::ScanPhase>(json!(phase)) {
                scan::set_progress(phase, done, total);
            }
        }
        Message::Notice(what) => {
            if what == "groups" {
                GROUPS_REVISION.fetch_add(1, Ordering::Relaxed);
            }
            notify_changed();
        }
        _ => {}
    }
}

/// Wakes `GET /database/duplicates/events` subscribers whenever the stored groups or the scan's
/// state change.
fn scan_changes() -> &'static broadcast::Sender<()> {
    static TX: OnceLock<broadcast::Sender<()>> = OnceLock::new();
    TX.get_or_init(|| broadcast::channel(16).0)
}

fn notify_changed() {
    let _ = scan_changes().send(());
}

/// Whether a duplicate scan is queued or running, and how far it is.
async fn scan_status(state: &AppState) -> (bool, f32) {
    state
        .jobs
        .by_name("find_duplicates")
        .await
        .iter()
        .find(|job| !job.state.is_terminal())
        .map_or((false, 1.0), |job| (true, job.progress))
}

/// The scan's state as the page reads it, in both the events and the groups listing.
async fn status_json(state: &AppState) -> serde_json::Value {
    let (scanning, progress) = scan_status(state).await;
    let phase = scanning.then(scan::progress).flatten();
    let settings = scan::running_settings(state).await;
    json!({
        "scanning": scanning,
        "progress": progress,
        "revision": GROUPS_REVISION.load(Ordering::Relaxed),
        "phase": phase.map(|p| p.phase),
        "done": phase.map_or(0, |p| p.done),
        "total": phase.map_or(0, |p| p.total),
        "interrupted": scan::interrupted(state, scanning).await,
        "no_cover": scan::no_cover(state).await,
        "threshold": settings.map(|(threshold, _)| threshold),
        "mode": settings.map(|(_, mode)| mode),
    })
}

/// `GET /database/duplicates/events` — SSE: a `status` event (see `status_json`) on connect
/// and again whenever the stored groups or the scan's state change, so the page can refetch the
/// groups as a scan finds them.
async fn scan_events(State(state): State<AppState>) -> Response {
    let rx = scan_changes().subscribe();
    let first = futures_util::stream::once(async {});
    let changes = BroadcastStream::new(rx).map(|_| ());
    let stream = first.chain(changes).then(move |()| {
        let state = state.clone();
        async move {
            Ok::<_, std::convert::Infallible>(
                Event::default()
                    .event("status")
                    .data(status_json(&state).await.to_string()),
            )
        }
    });
    Sse::new(stream)
        .keep_alive(KeepAlive::default())
        .into_response()
}

/// A patch whose sources are still CRC32s, with the files and BLAKE3s of the other members of its
/// group — the only archives those CRC32s can still be matched against.
struct LegacyPatch {
    target: String,
    file: String,
    blake3: Option<String>,
    others: Vec<(String, String)>,
}

/// Records each member's patch page count and which members' patches came from another member,
/// by the members' BLAKE3s. A patch whose sources are still CRC32s is migrated first, which costs
/// the CRC32 of the other members of its groups (a full read of each) once.
async fn attach_patch_info(
    groups: &mut [GroupRecord],
    patch_states: &mut HashMap<String, patching::PatchState>,
    files: &HashMap<String, String>,
    blake3s: &HashMap<String, String>,
) -> Result<(), String> {
    let mut legacy: Vec<LegacyPatch> = Vec::new();
    for group in groups.iter() {
        for target in &group.members {
            if !patch_states
                .get(target)
                .is_some_and(|p| !p.legacy_sources.is_empty())
            {
                continue;
            }
            let Some(file) = files.get(target) else {
                continue;
            };
            let others: Vec<(String, String)> = group
                .members
                .iter()
                .filter(|m| *m != target)
                .filter_map(|m| Some((files.get(m)?.clone(), blake3s.get(m)?.clone())))
                .collect();
            legacy.push(LegacyPatch {
                target: target.clone(),
                file: file.clone(),
                blake3: blake3s.get(target).cloned(),
                others,
            });
        }
    }
    if !legacy.is_empty() {
        let migrated: Vec<(String, Vec<String>)> = lanrurugi_core::concurrency::run_blocking(move || {
            legacy
                .into_iter()
                .filter_map(|LegacyPatch { target, file, blake3, others }| {
                    let found: HashMap<String, String> = others
                        .into_iter()
                        .filter_map(|(path, hash)| {
                            let crc = lanrurugi_scanner::patch::crc32_of_file(std::path::Path::new(&path)).ok()?;
                            Some((crc.to_ascii_lowercase(), hash))
                        })
                        .collect();
                    match patching::migrate_legacy_sources(std::path::Path::new(&file), blake3.as_deref(), &found) {
                        Ok(sources) => Some((target, sources)),
                        Err(e) => {
                            tracing::warn!(id = %target, error = %e, "could not convert a patch's CRC32 sources");
                            None
                        }
                    }
                })
                .collect()
        })
        .await
        .map_err(|e| e.to_string())?;
        for (target, sources) in migrated {
            if let Some(state) = patch_states.get_mut(&target) {
                state.sources = sources;
                state.legacy_sources.clear();
            }
        }
    }

    for group in groups.iter_mut() {
        for target in &group.members {
            let Some(patch) = patch_states.get(target) else {
                continue;
            };
            if patch.pages > 0 {
                group.patch_pages.insert(target.clone(), patch.pages);
            }
            for source in &group.members {
                if source != target
                    && blake3s
                        .get(source)
                        .is_some_and(|hash| patch.sources.contains(hash))
                {
                    group.patch_links.push(model::PatchLink {
                        target: target.clone(),
                        source: source.clone(),
                    });
                }
            }
        }
    }
    Ok(())
}

pub fn group_key(members: &[String]) -> String {
    let mut sorted = members.to_vec();
    sorted.sort();
    sorted.join(",")
}

async fn load_groups(state: &AppState) -> Vec<GroupRecord> {
    let Ok(mut conn) = state.redis.config.get().await else {
        return Vec::new();
    };
    let raw: HashMap<String, String> = conn.hgetall(GROUPS_KEY).await.unwrap_or_default();
    let mut groups: Vec<GroupRecord> = raw
        .into_values()
        .filter_map(|v| serde_json::from_str(&v).ok())
        .collect();
    groups.sort_by(|a, b| a.members.first().cmp(&b.members.first()));
    keep_live_groups(state, groups).await
}

/// Drops stored groups that fewer than two live archives still belong to: a purge before
/// [`forget_archive`] existed, or one that raced it, leaves the members behind. One pipelined
/// `EXISTS` per distinct member, and the stored members are left untouched so a group's key (and
/// therefore its decisions) does not shift.
async fn keep_live_groups(state: &AppState, groups: Vec<GroupRecord>) -> Vec<GroupRecord> {
    let mut ids: Vec<&str> = groups
        .iter()
        .flat_map(|group| group.members.iter().map(String::as_str))
        .collect();
    ids.sort_unstable();
    ids.dedup();
    if ids.is_empty() {
        return groups;
    }
    // Archive records live in the archive database, not the config one this module stores its
    // groups in; asking the wrong pool made every member look deleted and hid every group.
    let Ok(mut conn) = state.redis.archive.get().await else {
        return groups;
    };
    let mut pipe = deadpool_redis::redis::pipe();
    for id in &ids {
        pipe.exists(*id);
    }
    let live: HashMap<String, bool> = match pipe.query_async::<Vec<bool>>(&mut conn).await {
        Ok(flags) => ids
            .iter()
            .zip(flags)
            .map(|(id, live)| ((*id).to_string(), live))
            .collect(),
        Err(error) => {
            tracing::warn!(%error, "failed to check which duplicate members still exist");
            return groups;
        }
    };
    groups
        .into_iter()
        .filter(|group| {
            group
                .members
                .iter()
                .filter(|id| live.get(*id).copied().unwrap_or(true))
                .count()
                >= 2
        })
        .collect()
}

/// Every member's title and tags, one pipelined read: enough to classify and search the groups
/// without loading whole records.
async fn member_texts(
    state: &AppState,
    groups: &[GroupRecord],
) -> HashMap<String, listing::MemberText> {
    let ids: Vec<&String> = groups
        .iter()
        .flat_map(|g| g.members.iter())
        .collect::<HashSet<_>>()
        .into_iter()
        .collect();
    let mut out = HashMap::with_capacity(ids.len());
    let Ok(mut conn) = state.redis.archive.get().await else {
        return out;
    };
    for chunk in ids.chunks(2000) {
        let mut pipe = deadpool_redis::redis::pipe();
        for id in chunk {
            pipe.cmd("HMGET").arg(id.as_str()).arg("title").arg("tags");
        }
        let Ok(rows): Result<Vec<(Option<String>, Option<String>)>, _> =
            pipe.query_async(&mut conn).await
        else {
            continue;
        };
        for (id, (title, tags)) in chunk.iter().zip(rows) {
            let tags =
                lanrurugi_core::entities::TagList::from_stored(tags.as_deref().unwrap_or(""));
            out.insert(
                (*id).clone(),
                listing::MemberText {
                    title: title.unwrap_or_default(),
                    tags: tags.iter().map(|t| t.tag.trim().to_string()).collect(),
                },
            );
        }
    }
    out
}

/// `GET /database/duplicates/pending` — which archives and Tankoubons sit in a group that still
/// awaits a decision, so a card can show a mark without asking per archive (#525). The judgement
/// is the list page's own: `!decisions.keeps_all(members)`, and containment groups never count
/// because they are never reviewed.
async fn pending_index(State(state): State<AppState>) -> Response {
    let groups_revision = GROUPS_REVISION.load(Ordering::Relaxed);
    let decisions_revision = DECISIONS_REVISION.load(Ordering::Relaxed);
    let cached_payload = match PENDING_INDEX.lock() {
        Ok(cached) => cached
            .as_ref()
            .filter(|hit| {
                hit.groups_revision == groups_revision
                    && hit.decisions_revision == decisions_revision
            })
            .map(|hit| hit.payload.clone()),
        Err(_) => None,
    };
    if let Some(mut payload) = cached_payload {
        let archives = payload
            .get("by_archive")
            .and_then(serde_json::Value::as_object)
            .map(|map| map.keys().cloned().collect())
            .unwrap_or_default();
        let by_tankoubon = tankoubons_holding(&state, archives).await;
        if let Some(object) = payload.as_object_mut() {
            object.insert("by_tankoubon".to_string(), by_tankoubon);
        }
        return axum::Json(payload).into_response();
    }

    let groups = load_groups(&state).await;
    let decisions = decisions::load_all(&state).await;
    let texts = member_texts(&state, &groups).await;
    let mut by_archive = serde_json::Map::new();
    let mut by_group = serde_json::Map::new();
    for group in &groups {
        if group.members.len() < 2 || group.containment {
            continue;
        }
        let key = group_key(&group.members);
        let resolved = decisions
            .get(&key)
            .is_some_and(|decision| decision.keeps_all(&group.members));
        if resolved {
            continue;
        }
        by_group.insert(
            key.clone(),
            json!({
                "members": group.members,
                "reason": listing::reason(group, &texts),
            }),
        );
        for member in &group.members {
            by_archive.insert(member.clone(), json!(key));
        }
    }
    let by_tankoubon = tankoubons_holding(&state, by_archive.keys().cloned().collect()).await;
    // `by_tankoubon` depends on Tankoubon membership, not only on the duplicate groups and their
    // decisions, so the cached payload leaves it empty and every response fills it from the
    // grouping reverse index.
    let cached_payload = json!({
        "revision": groups_revision,
        "by_archive": by_archive,
        "by_tankoubon": {},
        "groups": by_group,
    });
    if let Ok(mut cached) = PENDING_INDEX.lock() {
        *cached = Some(PendingIndex {
            groups_revision,
            decisions_revision,
            payload: cached_payload.clone(),
        });
    }
    let mut payload = cached_payload;
    if let Some(object) = payload.as_object_mut() {
        object.insert("by_tankoubon".to_string(), by_tankoubon);
    }
    axum::Json(payload).into_response()
}

/// Tankoubons whose members include one of `archives`, from the reverse index the grouping
/// repository maintains. One pipelined read: a marked archive is rare enough that this stays small.
async fn tankoubons_holding(state: &AppState, archives: Vec<String>) -> serde_json::Value {
    match state.repos.groupings.holding(&archives).await {
        Ok(held) => json!(held),
        // A read failure only costs the Tankoubon part of the map; archives still mark themselves.
        Err(_) => json!({}),
    }
}

/// `GET /database/duplicates/groups?reason=&status=&q=&cursor=&limit=` — one page of groups, with
/// how many each reason and status would show. `cursor` (a first member id) is what the client
/// should send for later pages; `offset` remains for compatibility.
async fn list_groups(
    State(state): State<AppState>,
    Query(query): Query<listing::ListQuery>,
) -> Response {
    let groups = load_groups(&state).await;
    let decisions = decisions::load_all(&state).await;
    let reviews = review::load_all(&crate::job_worker::JobContext::from_state(&state)).await;
    let texts = member_texts(&state, &groups).await;
    let found = listing::list(
        &groups,
        &texts,
        &decisions,
        |g| group_key(&g.members),
        &query,
    );
    let mut views = Vec::with_capacity(found.page.len());
    for (group, reason) in &found.page {
        let key = group_key(&group.members);
        let decision = decisions.get(&key).cloned().unwrap_or_default();
        let review = reviews.get(&key).cloned();
        let mut view = group_view(&state, group, &key, &decision, review).await;
        view["reason"] = json!(reason);
        views.push(view);
    }
    let reasons: serde_json::Map<String, serde_json::Value> = listing::Reason::ALL
        .iter()
        .map(|r| {
            (
                r.as_str().to_string(),
                json!(found.reasons.get(r).copied().unwrap_or(0)),
            )
        })
        .collect();
    axum::Json(json!({
        "status": status_json(&state).await,
        "scanned_at": scan::scanned_at(
            &state,
            groups.first().map(|g| g.built_at).unwrap_or(0)
        )
        .await,
        "algorithm": detect::ALGORITHM,
        "chained_groups": groups.iter().filter(|g| g.chained).count(),
        "all_groups": groups.iter().filter(|g| g.members.len() >= 2).count(),
        "total": found.total,
        "offset": query.offset,
        "next_cursor": found.next_cursor,
        "reasons": reasons,
        "pending": found.pending,
        "handled": found.handled,
        "groups": views,
    }))
    .into_response()
}

async fn group_view(
    state: &AppState,
    group: &GroupRecord,
    key: &str,
    decision: &DecisionRecord,
    review: Option<model::ReviewVerdict>,
) -> serde_json::Value {
    let mut members = Vec::with_capacity(group.members.len());
    let mut pages_by_id = HashMap::new();
    let mut sizes_by_id = HashMap::new();
    for id in &group.members {
        let archive = state
            .repos
            .archives
            .get(&lanrurugi_core::ids::ArchiveId(id.clone()))
            .await
            .ok()
            .flatten();
        let Some(archive) = archive else { continue };
        let patch_pages = group.patch_pages.get(id).copied().unwrap_or(0);
        let pages = archive.pagecount + patch_pages;
        pages_by_id.insert(id.clone(), pages);
        sizes_by_id.insert(id.clone(), archive.arcsize);
        let recommended = review
            .as_ref()
            .map(|r| r.keep.iter().any(|k| k == id))
            .unwrap_or(false);
        members.push(json!({
            "id": id,
            "title": archive.title,
            "size": archive.arcsize,
            "pages": pages,
            "patch_pages": patch_pages,
            "cover": format!("/api/archives/{id}/thumbnail"),
            "tags": split_tags(&archive.tags.as_string()),
            "decision": decision.state(id),
            "recommended": recommended,
        }));
    }
    let best = detect::best_member(group, &pages_by_id, &sizes_by_id);
    if let Some(best_id) = best.as_deref()
        && let Some(index) = members
            .iter()
            .position(|m| m.get("id").and_then(|v| v.as_str()) == Some(best_id))
        && let Some(object) = members[index].as_object_mut()
    {
        object.insert("best".to_string(), serde_json::Value::Bool(true));
    }
    json!({
        "key": key,
        "resolved": decision.keeps_all(&group.members),
        "chained": group.chained,
        "middle": group.middle,
        "members": members,
        "pairs": group.pairs.iter().map(|p| json!({
            "a": p.a, "b": p.b, "similarity": p.similarity,
            "distance": p.distance, "title_similarity": p.title_similarity,
            "method": p.method, "pages_matched": p.pages_matched,
            "coverage_a": p.coverage_a, "coverage_b": p.coverage_b, "contains": p.contains,
        })).collect::<Vec<_>>(),
        "review": if group.containment { None } else { review },
        "patch_links": group.patch_links,
        "containment": group.containment,
        "threshold": group.threshold,
    })
}

async fn group_detail(State(state): State<AppState>, Path(key): Path<String>) -> Response {
    let groups = load_groups(&state).await;
    let Some(group) = groups.into_iter().find(|g| group_key(&g.members) == key) else {
        return error(StatusCode::NOT_FOUND, "duplicates", "group not found");
    };
    let decision = decisions::load_all(&state)
        .await
        .get(&key)
        .cloned()
        .unwrap_or_default();
    let review = review::load_all(&crate::job_worker::JobContext::from_state(&state))
        .await
        .get(&key)
        .cloned();
    let mut view = group_view(&state, &group, &key, &decision, review).await;

    let matrix: Vec<Vec<f64>> = group
        .members
        .iter()
        .map(|a| {
            group
                .members
                .iter()
                .map(|b| {
                    if a == b {
                        1.0
                    } else {
                        group
                            .pairs
                            .iter()
                            .find(|p| (&p.a == a && &p.b == b) || (&p.a == b && &p.b == a))
                            .map(|p| p.similarity)
                            .unwrap_or(0.0)
                    }
                })
                .collect()
        })
        .collect();
    view["matrix"] = json!(matrix);
    axum::Json(view).into_response()
}

#[derive(Debug, Deserialize)]
struct CompareParams {
    a: String,
    b: String,
}

async fn compare_pair(
    State(state): State<AppState>,
    Query(params): Query<CompareParams>,
) -> Response {
    match review::compare(&state, &params.a, &params.b).await {
        Ok(value) => axum::Json(value).into_response(),
        Err((status, message)) => error(status, "duplicates", message),
    }
}

/// `GET /database/duplicates/compare/progress?a=&b=` — how many pages of each side the running
/// comparison of that pair has fingerprinted (`null` when it is not running).
async fn compare_progress(Query(params): Query<CompareParams>) -> Response {
    let key = compare_cache::progress_key(&params.a, &params.b);
    let body = compare_cache::current(&key).map(|[a, b]| {
        json!({
            "a": { "done": a.0, "total": a.1 },
            "b": { "done": b.0, "total": b.1 },
        })
    });
    axum::Json(json!({ "progress": body })).into_response()
}

#[derive(Debug, Deserialize)]
struct DecisionsQuery {
    group_key: String,
}

async fn get_decisions(
    State(state): State<AppState>,
    Query(query): Query<DecisionsQuery>,
) -> Response {
    let record = decisions::load_all(&state)
        .await
        .get(&query.group_key)
        .cloned()
        .unwrap_or_default();
    axum::Json(json!({
        "group_key": query.group_key,
        "decisions": record.decisions,
        "not_duplicate_pairs": record.not_duplicate,
        "updated_at": record.updated_at,
    }))
    .into_response()
}

#[derive(Debug, Deserialize)]
struct DecisionsBody {
    group_key: String,
    #[serde(default)]
    decisions: HashMap<String, String>,
    #[serde(default)]
    not_duplicate_pairs: Vec<[String; 2]>,
}

async fn put_decisions(
    State(state): State<AppState>,
    axum::Json(body): axum::Json<DecisionsBody>,
) -> Response {
    let groups = load_groups(&state).await;
    let Some(group) = groups
        .into_iter()
        .find(|g| group_key(&g.members) == body.group_key)
    else {
        return error(StatusCode::NOT_FOUND, "duplicates", "group not found");
    };
    let members: HashSet<&str> = group.members.iter().map(String::as_str).collect();
    for (id, state_value) in &body.decisions {
        if !members.contains(id.as_str()) {
            return error(
                StatusCode::BAD_REQUEST,
                "duplicates",
                "decision names an archive outside this group",
            );
        }
        if !matches!(state_value.as_str(), "keep" | "discard" | "undecided") {
            return error(
                StatusCode::BAD_REQUEST,
                "duplicates",
                "decision state must be keep, discard or undecided",
            );
        }
    }
    for [a, b] in &body.not_duplicate_pairs {
        if !members.contains(a.as_str()) || !members.contains(b.as_str()) {
            return error(
                StatusCode::BAD_REQUEST,
                "duplicates",
                "a not-duplicate pair names an archive outside this group",
            );
        }
    }
    let mut record = decisions::load_all(&state)
        .await
        .get(&body.group_key)
        .cloned()
        .unwrap_or_default();
    for (id, value) in body.decisions {
        if value == "undecided" {
            record.decisions.remove(&id);
        } else {
            record.decisions.insert(id, value);
        }
    }
    for pair in body.not_duplicate_pairs {
        if !record.rejects(&pair[0], &pair[1]) {
            record.not_duplicate.push(pair);
        }
    }
    record.updated_at = now_secs();
    if let Err(e) = decisions::save(&state, &body.group_key, &record).await {
        return error(StatusCode::INTERNAL_SERVER_ERROR, "duplicates", e);
    }
    if let Err(e) = decisions::add_rejects(&state, &record.not_duplicate).await {
        return error(StatusCode::INTERNAL_SERVER_ERROR, "duplicates", e);
    }
    DECISIONS_REVISION.fetch_add(1, Ordering::Relaxed);
    axum::Json(json!({"operation": "duplicate_decisions", "success": 1})).into_response()
}

async fn clear_duplicates(State(state): State<AppState>) -> Response {
    let Ok(mut conn) = state.redis.config.get().await else {
        return error(
            StatusCode::INTERNAL_SERVER_ERROR,
            "clear_duplicates",
            "redis unavailable",
        );
    };
    for key in [
        GROUPS_KEY,
        cover::COVER_HASH_KEY,
        decisions::DECISIONS_KEY,
        review::REVIEW_KEY,
    ] {
        let _: Result<(), _> = conn.del(key).await;
    }
    GROUPS_REVISION.fetch_add(1, Ordering::Relaxed);
    DECISIONS_REVISION.fetch_add(1, Ordering::Relaxed);
    notify_changed();
    axum::Json(json!({"operation": "clear_duplicates", "success": 1})).into_response()
}

fn split_tags(tags: &str) -> Vec<String> {
    tags.split(',')
        .map(str::trim)
        .filter(|t| !t.is_empty())
        .map(str::to_string)
        .collect()
}

pub use lanrurugi_core::clock::now_secs;

#[cfg(test)]
mod tests {
    use super::*;

    #[tokio::test]
    async fn forgetting_a_purged_archive_shrinks_a_group_and_drops_a_two_member_one() {
        use lanrurugi_storage::test_support::{test_pool_for_url, RedisTestLock};

        let Ok(base) = std::env::var("LANRURUGI_TEST_REDIS_URL") else {
            return;
        };
        let url = format!("{}/2", base.trim_end_matches('/'));
        let Some(pool) = test_pool_for_url(&url).await else {
            return;
        };
        let lock = RedisTestLock::acquire(&pool, "dup_groups").await;
        let mut conn = pool.get().await.unwrap();
        let _: () = deadpool_redis::redis::cmd("DEL")
            .arg(GROUPS_KEY)
            .query_async(&mut conn)
            .await
            .unwrap();

        let mut three = GroupRecord {
            members: vec!["a".into(), "b".into(), "c".into()],
            pairs: vec![
                model::PairEvidence {
                    a: "a".into(),
                    b: "b".into(),
                    ..Default::default()
                },
                model::PairEvidence {
                    a: "b".into(),
                    b: "c".into(),
                    ..Default::default()
                },
            ],
            middle: Some("a".into()),
            patch_pages: [("c".to_string(), 3u32)].into_iter().collect(),
            patch_links: vec![model::PatchLink {
                target: "c".into(),
                source: "a".into(),
            }],
            ..Default::default()
        };
        three.members.sort();
        let two = GroupRecord {
            members: vec!["a".into(), "d".into()],
            pairs: vec![model::PairEvidence {
                a: "a".into(),
                b: "d".into(),
                ..Default::default()
            }],
            ..Default::default()
        };
        for group in [&three, &two] {
            let _: () = conn
                .hset(
                    GROUPS_KEY,
                    group_key(&group.members),
                    serde_json::to_string(group).unwrap(),
                )
                .await
                .unwrap();
        }

        let touched = forget_archive_in(&mut conn, "a").await.unwrap();
        assert_eq!(touched, 2);

        let stored: HashMap<String, String> = conn.hgetall(GROUPS_KEY).await.unwrap();
        // The two-member group went entirely; the three-member one is now b,c.
        assert_eq!(stored.len(), 1);
        let group: GroupRecord = serde_json::from_str(stored.values().next().unwrap()).unwrap();
        assert_eq!(group.members, vec!["b".to_string(), "c".to_string()]);
        assert!(group
            .pairs
            .iter()
            .all(|pair| pair.a != "a" && pair.b != "a"));
        assert_eq!(group.middle, None);
        assert!(!group.patch_pages.contains_key("a"));
        assert!(group.patch_links.is_empty());

        let _: () = deadpool_redis::redis::cmd("DEL")
            .arg(GROUPS_KEY)
            .query_async(&mut conn)
            .await
            .unwrap();
        lock.release().await;
    }

    #[test]
    fn group_key_is_sorted_and_stable() {
        let a = vec!["b".to_string(), "a".to_string()];
        let b = vec!["a".to_string(), "b".to_string()];
        assert_eq!(group_key(&a), "a,b");
        assert_eq!(group_key(&a), group_key(&b));
    }
}
