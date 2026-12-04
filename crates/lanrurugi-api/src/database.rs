//! `database` endpoint group. Shapes verified against `~/LANraragi/tools/openapi.yaml` and
//! `Utils/Database.pm::clean_database`.

use std::collections::HashMap;

use axum::extract::{DefaultBodyLimit, Multipart, Path, Query, State};
use axum::http::{header, StatusCode};
use axum::response::{IntoResponse, Response};
use axum::routing::{delete, get, post};
use axum::Router;
use deadpool_redis::redis::AsyncCommands;
use lanrurugi_backup::build::BackupDocument;
use serde::Deserialize;
use serde_json::json;

use crate::activity::record_manual;
use crate::auth_context::AuthContext;
use crate::common::{error, not_found};
use crate::snapshots::BackupProgress;
use crate::AppState;
use lanrurugi_storage::activity::{action_types, ActivityTarget, Outcome};
use lanrurugi_storage::keys::CONFIG_KEY;

/// `Multipart`'s `DefaultBodyLimit` default (2 MB, see `upload.rs`'s own comment on the same
/// issue) is too small for a real large library's backup export — confirmed live against a real
/// 6228-archive LANraragi export at 5.4 MB, comfortably under this cap but already 2.7x the
/// default. A pure-text JSON export would need an implausibly large library to approach 100 MB.
const MAX_IMPORT_LEGACY_BYTES: usize = 100 * 1024 * 1024;

pub fn router() -> Router<AppState> {
    // `/database/drop` — whole-library, irreversible ("数据销毁类") — no API token, admin-role or
    // not, may reach this; only a real session cookie can. Enforced by `require_api_key` itself
    // (issue #91's `route_policy.csv` `deny` rule for `token_admin`/`token_guest` against this
    // exact route) — see `procedure.rs`'s own module docs for why this used to be a separate
    // `route_layer`-gated sub-router and no longer is.
    Router::new()
        .route("/database/drop", post(drop_database))
        .route("/database/stats", get(stats))
        .route("/database/backup", get(get_backup).post(queue_backup))
        .route("/database/backup/{jobid}", get(download_backup))
        .route("/database/restore", post(queue_restore))
        .route("/database/isnew", delete(clear_new_all))
        .route("/database/clean", post(clean_database))
        .route("/database/tidy-tags", post(tidy_tags))
        .route("/database/rebuild-index", post(rebuild_index))
        .route(
            "/database/import-legacy",
            post(queue_import_legacy).layer(DefaultBodyLimit::max(MAX_IMPORT_LEGACY_BYTES)),
        )
        .route("/database/import-legacy/count", get(import_legacy_count))
        .route("/database/import-snapshots", get(list_import_snapshots))
        .route(
            "/database/import-snapshots/{id}",
            get(download_import_snapshot).delete(delete_import_snapshot),
        )
}

#[derive(Debug, Deserialize, Default)]
pub struct StatsParams {
    minweight: Option<i64>,
    #[serde(default)]
    hide_excluded_namespaces: bool,
}

/// Computed on demand by scanning every archive's tags (`LRR_STATS` popularity counters aren't
/// maintained incrementally in Phase 1 — see `lanrurugi-search::indexer` module docs) — correct,
/// just not index-accelerated; acceptable at the target library scale for an operator-facing
/// stats page rather than a hot request path.
async fn stats(
    State(state): State<AppState>,
    auth: Option<axum::extract::Extension<AuthContext>>,
    Query(params): Query<StatsParams>,
) -> Response {
    let mut archives = match state.repos.archives.list_all().await {
        Ok(a) => a,
        Err(e) => {
            return error(
                StatusCode::INTERNAL_SERVER_ERROR,
                "serve_tag_stats",
                e.to_string(),
            )
        }
    };
    // 007-guest-restricted-access: this endpoint has no `route_policy.csv` deny rule for
    // `guest_visitor` (a guest genuinely benefits from a tag cloud to browse with), but without
    // this scope filter it aggregated tags off *every* archive regardless of visibility — leaking
    // both the existence of out-of-scope archives (via their tags/weights) and producing a tag
    // cloud whose entries then 404/empty the moment a guest actually searches by one, since
    // `search_archives`'s own `restrict_to_archive_ids` correctly excludes them there. Confirmed
    // live, 2026-08-27: a guest saw out-of-scope tags (e.g. from test-only archives never marked
    // visible) rendered in the tag cloud, each returning zero search results when clicked.
    if matches!(
        auth.as_deref().map(|a| &a.method),
        Some(crate::auth_context::AuthMethod::GuestVisitor)
    ) {
        match crate::search::guest_visible_archive_ids(&state).await {
            Ok(allowed) => archives.retain(|a| allowed.contains(&a.id)),
            Err(e) => {
                return error(
                    StatusCode::INTERNAL_SERVER_ERROR,
                    "serve_tag_stats",
                    e.to_string(),
                )
            }
        }
    }

    let excluded_namespaces: Vec<String> = if params.hide_excluded_namespaces {
        let mut conn = match state.redis.config.get().await {
            Ok(c) => c,
            Err(e) => {
                return error(
                    StatusCode::INTERNAL_SERVER_ERROR,
                    "serve_tag_stats",
                    e.to_string(),
                )
            }
        };
        let raw: String = conn
            .hget(CONFIG_KEY, "excludednamespaces")
            .await
            .unwrap_or_else(|_| "source, date_added".to_string());
        raw.split(',').map(|s| s.trim().to_string()).collect()
    } else {
        Vec::new()
    };

    let mut counts: HashMap<String, i64> = HashMap::new();
    for archive in &archives {
        for tag in archive.tags.as_string().split(',') {
            let tag = tag.trim();
            if !tag.is_empty() {
                *counts.entry(tag.to_string()).or_insert(0) += 1;
            }
        }
    }

    let min_weight = params.minweight.unwrap_or(1);
    let result: Vec<_> = counts
        .into_iter()
        .filter(|(_, weight)| *weight >= min_weight)
        .filter_map(|(tag, weight)| {
            let (namespace, text) = match tag.split_once(':') {
                Some((ns, t)) => (Some(ns.to_string()), t.to_string()),
                None => (None, tag.clone()),
            };
            if let Some(ns) = &namespace
                && excluded_namespaces.iter().any(|e| e == ns)
            {
                return None;
            }
            Some(json!({ "namespace": namespace, "text": text, "weight": weight }))
        })
        .collect();

    axum::Json(result).into_response()
}

// The `Err` type is axum's `Response` — the shape this module's own error helper produces
// and its callers return directly — so boxing it would ripple through every `?` here for
// no gain on a path that has already failed.
#[allow(clippy::result_large_err)]
async fn build_backup_document(state: &AppState) -> Result<BackupDocument, Response> {
    build_backup_document_result(state)
        .await
        .map_err(|e| error(StatusCode::INTERNAL_SERVER_ERROR, "serve_backup", e))
}

/// The same document, as a plain error — for the export path (`snapshots::take_export`), which
/// reports failures into an operation's result rather than answering an HTTP request. Both share
/// this one builder so an export and a manual `GET /database/backup` can never drift on what they
/// contain.
pub(crate) async fn build_backup_document_result(
    state: &AppState,
) -> Result<BackupDocument, String> {
    let mut doc = lanrurugi_backup::build::build(
        &state.repos.archives,
        &state.repos.categories,
        &state.repos.groupings,
        &state.repos.stamps,
        &state.bookmarks,
    )
    .await
    .map_err(|e| e.to_string())?;

    add_translation_state(state, &mut doc).await;
    add_share_identity(state, &mut doc).await;
    Ok(doc)
}

/// Adds Phase 2 translation state to a backup document (FR-022, research.md §17).
///
/// Shared by both the synchronous and queued backup paths so the two can't drift on what a backup
/// actually contains — the near-duplicate-logic case the constitution's shared-helper rule names.
/// Carries the sharing identity in the backup (017 T048): a restored instance keeps the endpoint
/// its shares' knock records name. Read only if sharing ever created one.
async fn add_share_identity(state: &AppState, doc: &mut BackupDocument) {
    use deadpool_redis::redis::AsyncCommands;
    if let Ok(mut conn) = state.redis.config.get().await {
        doc.share_node_secret = conn
            .get(lanrurugi_storage::keys::SHARE_NODE_SECRET_KEY)
            .await
            .ok()
            .flatten();
    }
}

/// Restores the sharing identity and restarts the endpoint under it.
async fn restore_share_identity(state: &AppState, doc: &BackupDocument) {
    use deadpool_redis::redis::AsyncCommands;
    let Some(secret) = doc.share_node_secret.as_deref() else {
        return;
    };
    let valid = secret.len() == 64 && secret.bytes().all(|b| b.is_ascii_hexdigit());
    if !valid {
        return;
    }
    if let Ok(mut conn) = state.redis.config.get().await {
        let _: Result<(), _> = conn
            .set(lanrurugi_storage::keys::SHARE_NODE_SECRET_KEY, secret)
            .await;
        if let Err(e) = crate::share_net::start(&state.share_host()).await {
            tracing::warn!(error = %e, "sharing endpoint could not restart after restore");
        }
    }
}

async fn add_translation_state(state: &AppState, doc: &mut BackupDocument) {
    lanrurugi_backup::build::collect_translation_state(
        doc,
        &lanrurugi_translate::glossary::GlossaryRepository::new(state.redis.config.clone()),
        &lanrurugi_fontcache::FontPatternRepository::new(state.redis.config.clone()),
        &lanrurugi_translate::regions::RegionRepository::new(state.redis.config.clone()),
    )
    .await;
}

async fn get_backup(State(state): State<AppState>) -> Response {
    match build_backup_document(&state).await {
        Ok(doc) => axum::Json(doc).into_response(),
        Err(resp) => resp,
    }
}

async fn queue_backup(State(state): State<AppState>) -> Response {
    let job_id = state.jobs.create("backup").await;
    let jobs = state.jobs.clone();
    let repos = state.repos.clone();
    let bookmarks = state.bookmarks.clone();
    let job_id_for_task = job_id.clone();
    let state_for_task = state.clone();

    tokio::spawn(async move {
        jobs.mark_active(&job_id_for_task).await;
        match lanrurugi_backup::build::build(
            &repos.archives,
            &repos.categories,
            &repos.groupings,
            &repos.stamps,
            &bookmarks,
        )
        .await
        {
            Ok(mut doc) => {
                add_translation_state(&state_for_task, &mut doc).await;
                add_share_identity(&state_for_task, &mut doc).await;
                let value = serde_json::to_value(doc).unwrap_or(serde_json::Value::Null);
                jobs.finish(&job_id_for_task, value).await;
            }
            Err(e) => {
                tracing::error!(error = %e, "building a database backup failed");
                jobs.fail(&job_id_for_task, e.to_string()).await
            }
        }
    });

    axum::Json(json!({ "operation": "queue_backup", "success": 1, "job": job_id })).into_response()
}

async fn download_backup(State(state): State<AppState>, Path(jobid): Path<String>) -> Response {
    match state.jobs.get(&jobid).await {
        Some(status) if status.result.is_some() => (
            [(header::CONTENT_TYPE, "application/json")],
            axum::Json(status.result),
        )
            .into_response(),
        Some(_) => error(
            StatusCode::BAD_REQUEST,
            "download_backup",
            "Job not complete yet.",
        ),
        None => not_found("download_backup", format!("Job {jobid} not found.")),
    }
}

async fn queue_restore(
    State(state): State<AppState>,
    auth: Option<axum::extract::Extension<AuthContext>>,
    mut multipart: Multipart,
) -> Response {
    let mut file_bytes: Option<bytes::Bytes> = None;
    loop {
        let field = match multipart.next_field().await {
            Ok(Some(f)) => f,
            Ok(None) => break,
            Err(e) => return error(StatusCode::BAD_REQUEST, "queue_restore", e.to_string()),
        };
        if field.name() == Some("file") {
            file_bytes = field.bytes().await.ok();
        }
    }
    let Some(bytes) = file_bytes else {
        return error(
            StatusCode::BAD_REQUEST,
            "queue_restore",
            "No file provided.",
        );
    };
    let doc: BackupDocument = match serde_json::from_slice(&bytes) {
        Ok(d) => d,
        Err(e) => {
            return error(
                StatusCode::BAD_REQUEST,
                "queue_restore",
                format!("Invalid backup JSON: {e}"),
            )
        }
    };

    // specs/028: a full snapshot before the library is rewritten. Reported in the job result but
    // never blocking.
    let snapshot = crate::snapshots::take_for_operation(&state, "pre-restore").await;
    let (job_id, progress_job) = start_restore_job(
        &state,
        doc,
        auth.as_ref().map(|e| e.0.clone()),
        snapshot,
        RestoreActivity {
            action_type: action_types::DATABASE_RESTORE,
            target: ActivityTarget {
                id: None,
                label: None,
                kind: Some("database".to_string()),
            },
        },
    )
    .await;
    axum::Json(json!({
        "operation": "queue_restore",
        "success": 1,
        // `job` keeps the Jobs-console entry the endpoint always returned; `job_id` is the
        // progress job the SSE stream is keyed by.
        "job": job_id,
        "job_id": progress_job.id,
        "started_at": progress_job.status().started_at,
        "events": format!("/api/backups/jobs/{}/events", progress_job.id),
    }))
    .into_response()
}

/// How a restore is framed in the activity log. The job writes the entry only once the outcome is
/// known, so history never claims Success for a restore that then failed.
pub(crate) struct RestoreActivity {
    pub action_type: &'static str,
    pub target: ActivityTarget,
}

/// Starts the background restore shared by the multipart upload endpoint and
/// `POST /backups/{name}/restore`. The caller has already taken the pre-restore snapshot (they want
/// its name in their own response) and supplies the activity framing; this runs the job and
/// records its outcome.
pub(crate) async fn start_restore_job(
    state: &AppState,
    doc: BackupDocument,
    auth_for_task: Option<AuthContext>,
    snapshot: crate::snapshots::SnapshotOutcome,
    activity: RestoreActivity,
) -> (String, std::sync::Arc<crate::snapshots::BackupJob>) {
    let job_id = state.jobs.create("restore").await;
    let progress_job = crate::snapshots::start_progress_job("restore");
    let jobs = state.jobs.clone();
    let repos = state.repos.clone();
    let job_id_for_task = job_id.clone();
    let state_for_task = state.clone();
    let progress_job_for_task = progress_job.clone();

    tokio::spawn(async move {
        jobs.mark_active(&job_id_for_task).await;
        // Record-counted: `percent = done / total` through the same sink the backups use.
        // Archive writes are 0–90 %; the categories/stamps/bookmarks and translation state that
        // follow are the remaining 10 %, which the terminal event then closes out at 100.
        let sink = progress_job_for_task.clone();
        let progress = move |done: u64, total: u64| {
            let percent = crate::snapshots::record_percent(done, total) * 0.9;
            sink.update(done, total, percent);
        };
        let result = lanrurugi_backup::restore::restore_with_progress(
            &doc,
            &repos.archives,
            &repos.categories,
            &repos.groupings,
            &repos.stamps,
            &state_for_task.bookmarks,
            &progress,
        )
        .await;
        match result {
            Ok(summary) => {
                if let Err(e) =
                    lanrurugi_backup::restore::relink_stamp_ids(&doc, &repos.archives).await
                {
                    tracing::warn!(error = %e, "failed to relink stamp ids after a restore");
                }
                restore_share_identity(&state_for_task, &doc).await;
                // The restore rewrote titles, tags and summaries straight into the records; without
                // this the search kept answering from what they were before.
                if let Err(e) = lanrurugi_search::indexer::rebuild_folded_indexes(
                    &repos.archives,
                    &repos.groupings,
                    &state_for_task.redis.search,
                    &state_for_task.equivalence,
                )
                .await
                {
                    tracing::warn!(error = %e, "failed to rebuild the search indexes after a restore");
                }

                // Phase 2 translation state (FR-022). A backup taken before this feature existed
                // simply carries none, restoring zero of each rather than failing.
                let translation = lanrurugi_backup::restore::restore_translation_state(
                    &doc,
                    &lanrurugi_translate::glossary::GlossaryRepository::new(
                        state_for_task.redis.config.clone(),
                    ),
                    &lanrurugi_fontcache::FontPatternRepository::new(
                        state_for_task.redis.config.clone(),
                    ),
                    &lanrurugi_translate::regions::RegionRepository::new(
                        state_for_task.redis.config.clone(),
                    ),
                )
                .await;

                let result = json!({
                    "restored": summary.archives_updated,
                    "skipped": summary.archives_skipped_missing,
                    "archives_updated": summary.archives_updated,
                    "archives_skipped_missing": summary.archives_skipped_missing,
                    "categories_restored": summary.categories_restored,
                    "tankoubons_restored": summary.tankoubons_restored,
                    "stamps_restored": summary.stamps_restored,
                    "bookmarks_restored": summary.bookmarks_restored,
                    "glossaries_restored": translation.glossaries_restored,
                    "font_patterns_restored": translation.font_patterns_restored,
                    "text_region_sets_restored": translation.text_region_sets_restored,
                    "snapshot": snapshot,
                });
                progress_job_for_task.finish_with_result(result.clone());
                jobs.finish(&job_id_for_task, result).await;
                record_manual(
                    &state_for_task,
                    auth_for_task.as_ref(),
                    activity.action_type,
                    activity.target,
                    Outcome::Success,
                    None,
                    None,
                )
                .await;
            }
            Err(e) => {
                tracing::error!(error = %e, "database restore failed");
                // The restore was actually attempted (request already accepted, task running) and
                // failed partway through — distinct from the earlier body/JSON validation
                // rejections above, which never got this far.
                record_manual(
                    &state_for_task,
                    auth_for_task.as_ref(),
                    activity.action_type,
                    activity.target,
                    Outcome::Failure {
                        reason: e.to_string(),
                    },
                    None,
                    None,
                )
                .await;
                progress_job_for_task.fail(e.to_string());
                jobs.fail(&job_id_for_task, e.to_string()).await;
            }
        }
    });

    (job_id, progress_job)
}

async fn clear_new_all(
    State(state): State<AppState>,
    auth: Option<axum::extract::Extension<AuthContext>>,
) -> Response {
    let archives = match state.repos.archives.list_all().await {
        Ok(a) => a,
        Err(e) => {
            return error(
                StatusCode::INTERNAL_SERVER_ERROR,
                "clear_new_all",
                e.to_string(),
            )
        }
    };
    let mut cleared = 0u32;
    for archive in archives {
        if archive.isnew {
            if let Err(e) = state.repos.archives.set_isnew(&archive.id, false).await {
                tracing::warn!(error = %e, id = %archive.id, "failed to clear the new flag");
            }
            if let Err(e) =
                lanrurugi_search::indexer::set_isnew_index(&state.redis.search, &archive.id, false)
                    .await
            {
                tracing::warn!(error = %e, id = %archive.id, "failed to clear the new flag index");
            }
            cleared += 1;
        }
    }

    record_manual(
        &state,
        auth.as_ref().map(|e| &e.0),
        action_types::DATABASE_CLEAR_NEW_FLAGS,
        ActivityTarget {
            id: None,
            label: None,
            kind: Some("database".to_string()),
        },
        Outcome::Success,
        None,
        Some(json!({ "cleared": cleared })),
    )
    .await;

    axum::Json(json!({ "operation": "clear_new_all", "success": 1 })).into_response()
}

/// Deliberately dangerous — see the endpoint's own legacy description ("might lock you out of the
/// server as a client"). Drops every logical DB this instance knows about, matching legacy's
/// `drop_database`'s `FLUSHALL` semantics (which is server-wide, not scoped to one DB).
async fn drop_database(
    State(state): State<AppState>,
    auth: Option<axum::extract::Extension<AuthContext>>,
) -> Response {
    // Collected rather than discarded (the previous `let _: Result<(), _> = ...` silently dropped
    // every pool's outcome) — this is a whole-library wipe, so a `FLUSHDB` that actually failed on
    // any of the five logical DBs must not vanish without a trace.
    let mut failures: Vec<String> = Vec::new();
    for pool in [
        &state.redis.archive,
        &state.redis.minion,
        &state.redis.config,
        &state.redis.search,
        &state.redis.metrics,
    ] {
        match pool.get().await {
            Ok(mut conn) => {
                if let Err(e) = deadpool_redis::redis::cmd("FLUSHDB")
                    .query_async::<()>(&mut conn)
                    .await
                {
                    tracing::error!(error = %e, "FLUSHDB failed while dropping the database");
                    failures.push(e.to_string());
                }
            }
            Err(e) => {
                tracing::error!(error = %e, "could not reach Redis while dropping the database");
                failures.push(e.to_string());
            }
        }
    }

    // Written *after* the FLUSHDB loop above — including the `config` DB this very entry would
    // otherwise land in — deliberately: `record_manual` re-reads the retention setting and
    // re-derives a fresh id/timestamp *after* the wipe, so this one record survives its own
    // triggering operation instead of being flushed along with everything else a half-second
    // earlier would have caused.
    let outcome = if failures.is_empty() {
        Outcome::Success
    } else {
        Outcome::Failure {
            reason: failures.join("; "),
        }
    };
    record_manual(
        &state,
        auth.as_ref().map(|e| &e.0),
        action_types::DATABASE_DROP,
        ActivityTarget {
            id: None,
            label: None,
            kind: Some("database".to_string()),
        },
        outcome,
        None,
        None,
    )
    .await;

    axum::Json(json!({ "operation": "drop_database", "success": 1 })).into_response()
}

/// `POST /database/tidy-tags` — the settings page's "自动整理标签" button. An explicit, repeatable
/// action rather than a startup migration: the duplicate tags it collapses can be reintroduced by
/// another import or restore, and re-running it on a clean library is a read-only scan that writes
/// nothing back. That matters more than the few seconds it costs on a large library.
async fn tidy_tags(State(state): State<AppState>) -> Response {
    // Dropping an empty-value tag removes its `INDEX_<namespace>:` key; every other rewrite folds
    // to the same key, so this is a no-op for them. Warnings rather than a failure: the archive is
    // already written, and re-running the tidy does not repair a stale index.
    let reindex = |id: String, old_tags: String, new_tags: String| {
        let state = state.clone();
        async move {
            if let Err(e) = lanrurugi_search::indexer::update_tag_indexes(
                &state.redis.search,
                &state.equivalence,
                &id,
                &old_tags,
                &new_tags,
            )
            .await
            {
                tracing::warn!(%id, error = %e, "tidy tags: search index update failed");
            }
        }
    };
    let report = match lanrurugi_storage::tidy_tags::tidy_tags(&state.repos.archives, reindex).await
    {
        Ok(report) => report,
        Err(e) => {
            return error(
                StatusCode::INTERNAL_SERVER_ERROR,
                "tidy_tags",
                e.to_string(),
            )
        }
    };

    axum::Json(json!({
        "scanned": report.scanned,
        "repaired": report.repaired,
    }))
    .into_response()
}

/// Two-phase cleanup matching the legacy contract's documented *effect* ("unlinked at first,
/// deleted on a subsequent run"): an archive whose file is missing gets its `file` field cleared
/// (unlinked) on the first pass; an archive that's *already* unlinked (empty `file`) is deleted
/// outright. This differs from legacy's exact trigger (a `LRR_FILEMAP` cross-reference mismatch,
/// verified in `Utils/Database.pm::clean_database`) but preserves the same observable two-run
/// behavior for the common case (file deleted from disk out from under LANrurugi).
/// `POST /database/clean?force=1` — the one destructive batch operation whose scale is known up
/// front, so `specs/028` gates it. `force` accepts `1`/`true` (query-string bools only parse
/// `true`/`false`, and the documented spelling is `force=1`).
#[derive(Debug, Deserialize, Default)]
pub struct CleanParams {
    #[serde(default)]
    force: Option<String>,
}

fn wants_force(value: Option<&str>) -> bool {
    matches!(
        value.map(|v| v.trim().to_ascii_lowercase()).as_deref(),
        Some("1" | "true" | "yes" | "on")
    )
}

/// The guard's own arithmetic, extracted so its boundaries can be tested without a real library
/// (`research.md` D6). Both conditions must hold: a *big number* alone in a large library is fine,
/// and a large *fraction* of a tiny library is fine too.
pub(crate) fn needs_guard(
    planned: usize,
    total: usize,
    guard_percent: i64,
    guard_min: i64,
) -> bool {
    if total == 0 || planned == 0 {
        return false;
    }
    let percent = (planned as i64) * 100 / total as i64;
    planned as i64 > guard_min && percent >= guard_percent
}

/// `1` only when the write succeeded: `unlinked` reports unlinks that happened, not attempts, so a
/// failed write must not be added to the count the response shows.
fn unlinked_by<T, E>(cleared: &Result<T, E>) -> u32 {
    u32::from(cleared.is_ok())
}

async fn clean_database(
    State(state): State<AppState>,
    auth: Option<axum::extract::Extension<AuthContext>>,
    Query(params): Query<CleanParams>,
) -> Response {
    let archives = match state.repos.archives.list_all().await {
        Ok(a) => a,
        Err(e) => {
            return error(
                StatusCode::INTERNAL_SERVER_ERROR,
                "clean_database",
                e.to_string(),
            )
        }
    };

    // specs/028: the batch-deletion guard. Only the second pass (records whose `file` was already
    // cleared) actually deletes; clearing `file` is reversible and must never be blocked, or a
    // normal clean can never make progress. `planned > guard_min` *and* `planned >= percent%` of
    // the library is what "a large fraction in one go" means — both must hold.
    let total = archives.len();
    let planned = archives.iter().filter(|a| a.file.is_empty()).count();
    let guard_percent = crate::settings::read_deletion_guard_percent(&state).await;
    let guard_min = crate::settings::read_deletion_guard_min(&state).await;
    let percent = if total == 0 {
        0
    } else {
        (planned as i64) * 100 / total as i64
    };
    if !wants_force(params.force.as_deref())
        && needs_guard(planned, total, guard_percent, guard_min)
    {
        tracing::warn!(
            planned,
            total,
            percent,
            guard_percent,
            guard_min,
            "clean database refused: planned deletion is above the guard"
        );
        return (
            StatusCode::CONFLICT,
            axum::Json(json!({
                "operation": "clean_database",
                "success": 0,
                "error": format!(
                    "This clean would delete {planned} records ({percent}% of {total}), above the \
                     {guard_percent}%/{guard_min} guard. Re-run with force=1 to confirm."
                ),
                "planned": planned,
                "total": total,
                "percent": percent,
                "guard_percent": guard_percent,
                "guard_min": guard_min,
            })),
        )
            .into_response();
    }

    // specs/028: a full snapshot before anything irreversible happens. A failure is reported in
    // the response but never stops the clean (`research.md` D9).
    let snapshot = crate::snapshots::take_for_operation(&state, "pre-clean").await;

    let mut deleted = 0u32;
    let mut unlinked = 0u32;
    let mut journaled = 0u32;
    let mut journal_failed = 0u32;
    let overlap_percent = crate::library_diagnostics::overlap_percent(&archives);
    let (library_source, library_source_known) =
        crate::library_diagnostics::library_source(&state.library.archive_dir);
    for archive in archives {
        if archive.file.is_empty() {
            // Reuses the single-delete path rather than repeating a subset of it (issue #102).
            // Deleting the record plus the recommend cache — all this branch used to do — left the
            // search index, cover/page thumbnails, the sidecar patch file and any stale download-
            // queue rows behind, so an archive removed here stayed visible in search and kept its
            // whole thumbnail cache on disk. Thumbnails are keyed by archive id, not by `file`, so
            // an empty `file` does nothing to make them go away. Routing both deletion paths
            // through one function is also what stops them drifting apart again the next time a
            // cleanup step is added.
            match crate::archives::purge_one_archive(
                &state,
                &archive.id,
                auth.as_ref().map(|e| &e.0),
                crate::archives::PurgeOptions::CLEAN,
            )
            .await
            {
                crate::archives::DeleteOneOutcome::Error(e) => {
                    tracing::warn!(id = %archive.id, error = %e, "clean_database failed to delete an archive");
                }
                crate::archives::DeleteOneOutcome::Deleted {
                    journal_failed: failed,
                    ..
                } => {
                    deleted += 1;
                    if failed {
                        journal_failed += 1;
                    } else {
                        journaled += 1;
                    }
                }
                _ => deleted += 1,
            }
            continue;
        }
        if !std::path::Path::new(&archive.file).exists() {
            let cleared = state
                .repos
                .archives
                .update(&archive.id, |a| a.file.clear())
                .await;
            if let Err(e) = &cleared {
                tracing::warn!(error = %e, id = %archive.id, "clean_database failed to clear a missing archive's file field");
            }
            unlinked += unlinked_by(&cleared);
        }
    }

    let diagnostics = json!({
        "records_total": total,
        "records_total_after": total - deleted as usize,
        "overlap_percent": overlap_percent,
        "library_source": library_source,
        "library_source_known": library_source_known,
    });

    record_manual(
        &state,
        auth.as_ref().map(|e| &e.0),
        action_types::DATABASE_CLEAN,
        ActivityTarget {
            id: None,
            label: None,
            kind: Some("database".to_string()),
        },
        Outcome::Success,
        None,
        Some(json!({
            "deleted": deleted,
            "unlinked": unlinked,
            "journaled": journaled,
            "journal_failed": journal_failed,
            "snapshot": snapshot,
            "diagnostics": diagnostics,
        })),
    )
    .await;

    axum::Json(json!({
        "operation": "clean_database",
        "success": 1,
        "deleted": deleted,
        "unlinked": unlinked,
        "journaled": journaled,
        "journal_failed": journal_failed,
        "snapshot": snapshot,
        "diagnostics": diagnostics,
    }))
    .into_response()
}

/// `POST /database/rebuild-index` (User Story 6, additive endpoint per `contracts/rest-api.md` —
/// no legacy equivalent). Runs as a background job, pollable the same way as other jobs
/// (`/minion/{jobid}`-shaped, per contract): first re-keys every already-tracked archive whose
/// on-disk content now hashes differently (T074/T075), then does a full directory scan to
/// discover and catalogue any previously-invisible sibling files the historical false-merge
/// defect had hidden (T074, completing data-model.md's "Rebuild/Reindex operation").
/// Shared "recompute archive IDs + rescan the library + heal pagecounts + backfill reverse
/// indexes" sequence — originally inline in `rebuild_index` below, extracted so
/// `queue_import_legacy` can run the exact same rebuild after a legacy import lands new/changed
/// archive metadata, without either call site's copy silently drifting from the other over time.
/// Records its own `record_manual` failure entries (using `action_type`/`target` from the
/// caller, since `rebuild_index` and `queue_import_legacy` want different activity-log framing)
/// and returns `Err` with the failure reason on the first failing step — the caller is
/// responsible for calling `jobs.fail` with it; this function itself never touches `jobs.finish`/
/// `jobs.fail` so a caller that wants to fold this result into a larger combined payload (e.g.
/// alongside an import summary) can still do so.
async fn run_rebuild_sequence(
    state: &AppState,
    job_id: &str,
    action_type: &'static str,
    auth: Option<&AuthContext>,
) -> Result<serde_json::Value, String> {
    let repos = &state.repos;
    let jobs = &state.jobs;

    let rebuild_failure_target = ActivityTarget {
        id: None,
        label: None,
        kind: Some("database".to_string()),
    };

    let rekey_summary = match lanrurugi_storage::rebuild::rekey_all(
        &repos.archives,
        &repos.categories,
        &repos.groupings,
        &repos.stamps,
        jobs,
        job_id,
    )
    .await
    {
        Ok(s) => s,
        Err(e) => {
            record_manual(
                state,
                auth,
                action_type,
                rebuild_failure_target,
                Outcome::Failure {
                    reason: e.to_string(),
                },
                None,
                None,
            )
            .await;
            return Err(e.to_string());
        }
    };

    // The scan half of the rebuild runs on the scanner's pools, not the request pools this
    // handler is itself holding (issue #206).
    let scan_summary = lanrurugi_scanner::full_scan::full_scan(
        &state.library.archive_dir,
        &state.redis.scanner,
        state.equivalence.clone(),
        &state.library.thumb_dir,
        jobs,
        job_id,
        Some(state.new_archive_tx.clone()),
        Some(&state.restore_gate),
    )
    .await;
    if scan_summary.aborted {
        return Err(lanrurugi_core::restore_gate::RESTORE_ABORTED_MESSAGE.to_string());
    }

    // Rewrite canonical title/tag indexes for every existing archive/tank. Without this,
    // `full_scan` alone only catalogs genuinely new files and existing archives would never get
    // `INDEX_<fold(tag)>` / `LRR_TITLES_FOLDED` entries.
    if let Err(e) = lanrurugi_search::indexer::rebuild_folded_indexes(
        &repos.archives,
        &repos.groupings,
        &state.redis.search,
        &state.equivalence,
    )
    .await
    {
        tracing::error!(error = %e, "rebuilding folded indexes failed");
        record_manual(
            state,
            auth,
            action_type,
            ActivityTarget {
                id: None,
                label: None,
                kind: Some("database".to_string()),
            },
            Outcome::Failure {
                reason: e.to_string(),
            },
            None,
            None,
        )
        .await;
        return Err(e.to_string());
    }

    // Record the canonical-index fingerprint only after the reindex actually succeeded.
    if let Err(e) = lanrurugi_search::indexer::set_fold_fingerprint(
        &state.redis.search,
        &state.equivalence.fingerprint(),
    )
    .await
    {
        tracing::warn!(error = %e, "failed to record fold fingerprint after rebuild");
    }

    let heal_summary = lanrurugi_scanner::full_scan::heal_pagecounts(&repos.archives).await;

    // 020 T021: sidecars are a derived snapshot, so a disagreement cannot fail the rebuild — it is
    // reported, because "how much of this library could be rebuilt from disk alone" is exactly what
    // an operator runs a rebuild to find out.
    let sidecar_audit = lanrurugi_scanner::sidecar_audit::audit_sidecars(
        &repos.archives,
        &state.library.archive_dir,
    )
    .await
    .unwrap_or_default();
    if !sidecar_audit.is_clean() {
        tracing::warn!(
            missing = sidecar_audit.missing,
            unreadable = sidecar_audit.unreadable,
            mismatched = sidecar_audit.mismatched,
            "some hash-named archives cannot be recovered from their sidecar"
        );
    }
    // The other half of the same cleanup: snapshots whose archive is gone. Deletes used to remove
    // the bytes but leave `<ab>/<id>.json` behind, and nothing ever read them back.
    match lanrurugi_scanner::sidecar_audit::sweep_orphans(
        &repos.archives,
        &state.library.archive_dir,
    )
    .await
    {
        Ok(0) => {}
        Ok(removed) => tracing::info!(removed, "removed orphaned sidecars"),
        Err(e) => tracing::warn!(error = %e, "failed to sweep orphaned sidecars"),
    }

    // Issue #67: unconditional, not gated behind `rekey_summary.rekeyed` being non-empty — a
    // Category/Grouping saved before the `archive_id -> [category_id]`/`[tankoubon_id]`
    // reverse index existed has never had its membership written into it at all, regardless of
    // whether this particular rebuild happened to change any archive ID.
    if let Err(e) =
        lanrurugi_storage::rebuild::backfill_reverse_indexes(&repos.categories, &repos.groupings)
            .await
    {
        record_manual(
            state,
            auth,
            action_type,
            ActivityTarget {
                id: None,
                label: None,
                kind: Some("database".to_string()),
            },
            Outcome::Failure {
                reason: e.to_string(),
            },
            None,
            None,
        )
        .await;
        return Err(e.to_string());
    }

    Ok(json!({
        "diagnostics": scan_summary.diagnostics_json(),
        "rekeyed": rekey_summary.rekeyed.len(),
        "unchanged": rekey_summary.unchanged,
        "missing_file": rekey_summary.missing_file,
        "scanned": scan_summary.scanned,
        "newly_catalogued": scan_summary.catalogued,
        "errors": scan_summary.errors,
        // How many by-name archives the scan moved under `_byname/` (020 US2). Surfaced here
        // because the first scan after the upgrade is where a whole library moves at once.
        "relocated": scan_summary.relocated,
        "relocation_skipped": scan_summary.relocation_skipped,
        "relocation_repaired": scan_summary.relocation_repaired,
        // The three cases behind `relocation_skipped`, split so a client can say "needs a human"
        // (occupied) versus "will clear itself" (settling) versus "outside the library" (outside).
        "relocation_settling": scan_summary.relocation_settling,
        "relocation_outside": scan_summary.relocation_outside,
        "relocation_failed": scan_summary.relocation_failed,
        // 020 T021: which hash-layout records could not be rebuilt from disk alone.
        "sidecars": {
            "checked": sidecar_audit.checked,
            "missing": sidecar_audit.missing,
            "unreadable": sidecar_audit.unreadable,
            "mismatched": sidecar_audit.mismatched,
            "repaired": sidecar_audit.repaired,
            "details": sidecar_audit.details.iter().map(|issue| json!({
                "id": issue.id,
                "file": issue.file,
                "reason": issue.reason,
                "found": issue.found,
            })).collect::<Vec<_>>(),
        },
        "pagecount_heal": {
            "checked": heal_summary.checked,
            "healed": heal_summary.healed,
            "failed": heal_summary.failed,
            "skipped_known_failed": heal_summary.skipped_known_failed,
            "details": heal_summary.details,
        },
    }))
}

async fn rebuild_index(
    State(state): State<AppState>,
    auth: Option<axum::extract::Extension<AuthContext>>,
) -> Response {
    record_manual(
        &state,
        auth.as_ref().map(|e| &e.0),
        action_types::DATABASE_REBUILD_INDEX,
        ActivityTarget {
            id: None,
            label: None,
            kind: Some("database".to_string()),
        },
        Outcome::Success,
        None,
        None,
    )
    .await;

    let job_id = state.jobs.create("rebuild_index").await;
    let jobs = state.jobs.clone();
    let job_id_for_task = job_id.clone();
    let state_for_task = state.clone();
    let auth_for_task = auth.as_ref().map(|e| e.0.clone());

    tokio::spawn(async move {
        jobs.mark_active(&job_id_for_task).await;
        // specs/028: a full snapshot before re-keying/rescanning the library. A failure is
        // reported in the job result, never fatal.
        let snapshot = crate::snapshots::take_for_operation(&state_for_task, "pre-reindex").await;
        match run_rebuild_sequence(
            &state_for_task,
            &job_id_for_task,
            action_types::DATABASE_REBUILD_INDEX,
            auth_for_task.as_ref(),
        )
        .await
        {
            Ok(mut result) => {
                if let Some(map) = result.as_object_mut() {
                    map.insert(
                        "snapshot".to_string(),
                        serde_json::to_value(&snapshot).unwrap_or(serde_json::Value::Null),
                    );
                }
                jobs.finish(&job_id_for_task, result).await
            }
            Err(e) => {
                tracing::error!(error = %e, "index rebuild failed");
                jobs.fail(&job_id_for_task, e).await
            }
        }
    });

    axum::Json(json!({
        "operation": "rebuild_index",
        "success": 1,
        "job": job_id,
    }))
    .into_response()
}

#[derive(Debug, Deserialize)]
#[serde(rename_all = "snake_case")]
enum ImportConflictModeParam {
    Overwrite,
    Merge,
    Skip,
}

impl From<ImportConflictModeParam> for lanrurugi_backup::import_legacy::ImportConflictMode {
    fn from(m: ImportConflictModeParam) -> Self {
        match m {
            ImportConflictModeParam::Overwrite => Self::Overwrite,
            ImportConflictModeParam::Merge => Self::Merge,
            ImportConflictModeParam::Skip => Self::Skip,
        }
    }
}

#[derive(Debug, Deserialize)]
struct ImportLegacyQuery {
    on_existing: ImportConflictModeParam,
    /// See `lanrurugi_backup::import_legacy::import_from_legacy`'s own `minimize_tags` param docs.
    /// Defaults to `false` (full tag import) when the query string omits it — matches every other
    /// boolean query param in this API (e.g. `ArchiveListParams`'s own `new_only`).
    #[serde(default)]
    minimize_tags: bool,
}

/// Imports a LANraragi (or LANrurugi) backup JSON file the caller uploads directly — no live
/// connection to any remote Redis instance (see `lanrurugi_backup::import_legacy`'s own module
/// docs for why: the official LANraragi Docker image never exposes its bundled Redis outside the
/// container by default). Same multipart-file-upload shape as `queue_restore` above, but this is
/// deliberately its own independent handler/parsing/persistence path, not a variant of
/// `queue_restore` — see `import_legacy`'s own docs on why the two must not share code despite
/// superficially similar JSON shapes.
async fn queue_import_legacy(
    State(state): State<AppState>,
    auth: Option<axum::extract::Extension<AuthContext>>,
    Query(query): Query<ImportLegacyQuery>,
    mut multipart: Multipart,
) -> Response {
    let mut file_bytes: Option<bytes::Bytes> = None;
    loop {
        let field = match multipart.next_field().await {
            Ok(Some(f)) => f,
            Ok(None) => break,
            Err(e) => {
                return error(
                    StatusCode::BAD_REQUEST,
                    "queue_import_legacy",
                    e.to_string(),
                )
            }
        };
        if field.name() == Some("file") {
            file_bytes = field.bytes().await.ok();
        }
    }
    let Some(bytes) = file_bytes else {
        return error(
            StatusCode::BAD_REQUEST,
            "queue_import_legacy",
            "No file provided.",
        );
    };
    let doc: lanrurugi_backup::import_legacy::LegacyBackupDocument =
        match serde_json::from_slice(&bytes) {
            Ok(d) => d,
            Err(e) => {
                return error(
                    StatusCode::BAD_REQUEST,
                    "queue_import_legacy",
                    format!("Not a valid LANraragi backup JSON: {e}"),
                )
            }
        };

    let target = ActivityTarget {
        id: None,
        label: None,
        kind: Some("database".to_string()),
    };

    record_manual(
        &state,
        auth.as_ref().map(|e| &e.0),
        action_types::DATABASE_IMPORT_LEGACY,
        target.clone(),
        Outcome::Success,
        None,
        None,
    )
    .await;

    let on_existing: lanrurugi_backup::import_legacy::ImportConflictMode = query.on_existing.into();
    let minimize_tags = query.minimize_tags;
    let job_id = state.jobs.create("import_legacy").await;
    let progress_job = crate::snapshots::start_progress_job("import");
    let progress_job_for_task = progress_job.clone();
    let jobs = state.jobs.clone();
    let repos = state.repos.clone();
    let job_id_for_task = job_id.clone();
    let state_for_task = state.clone();
    let auth_for_task = auth.as_ref().map(|e| e.0.clone());

    let import_snapshots = state.import_snapshots.clone();

    tokio::spawn(async move {
        jobs.mark_active(&job_id_for_task).await;
        // The archive writes are the bulk of the import; keep the last 10 % for the rollback
        // snapshot and the index rebuild that follow.
        let sink = progress_job_for_task.clone();
        let progress = move |done: u64, total: u64| {
            let percent = crate::snapshots::record_percent(done, total) * 0.9;
            sink.update(done, total, percent);
        };
        let import_result = lanrurugi_backup::import_legacy::import_from_legacy_with_progress(
            doc,
            on_existing,
            minimize_tags,
            &repos.archives,
            &repos.categories,
            &repos.groupings,
            &repos.stamps,
            &progress,
        )
        .await;

        // `import_from_legacy` is not transactional (see its own docs) — on `Err`, it still
        // returns whatever `summary`/`snapshot` had accumulated before the failing write, rather
        // than discarding that progress. Persist that partial snapshot the same as a full success
        // (still a valid rollback point for whatever *did* get written) and surface the error
        // alongside how much of the import actually completed, instead of just "it failed".
        let (summary, snapshot, import_error) = match import_result {
            Ok((summary, snapshot)) => (summary, snapshot, None),
            Err((e, summary, snapshot)) => (summary, snapshot, Some(e)),
        };
        if let Some(e) = &import_error {
            tracing::error!(error = %e, "legacy import failed partway through");
            record_manual(
                &state_for_task,
                auth_for_task.as_ref(),
                action_types::DATABASE_IMPORT_LEGACY,
                target.clone(),
                Outcome::Failure {
                    reason: e.to_string(),
                },
                None,
                None,
            )
            .await;
        }

        // A snapshot with nothing in it (nothing this import actually overwrote — e.g. every
        // record was skipped or matched nothing) is not worth a rollback point; saving it would
        // just be a no-op entry cluttering the list with nothing to undo.
        let snapshot_is_empty = snapshot.archives.is_empty()
            && snapshot.categories.is_empty()
            && snapshot.tankoubons.is_empty()
            && snapshot.stamps.is_empty();
        if !snapshot_is_empty {
            let now = std::time::SystemTime::now()
                .duration_since(std::time::UNIX_EPOCH)
                .expect("system clock is after the Unix epoch")
                .as_secs() as i64;
            if let Err(e) = import_snapshots.save(now, snapshot).await {
                tracing::warn!(error = %e, "failed to save import rollback snapshot — import itself still succeeded");
            }
        }
        let import_count = match import_snapshots.increment_import_count().await {
            Ok(count) => count,
            Err(e) => {
                tracing::warn!(error = %e, "failed to increment import count");
                0
            }
        };

        let summary_json = json!({
            "archives_updated": summary.archives_updated,
            "archives_skipped_already_exists": summary.archives_skipped_already_exists,
            "archives_skipped_no_match": summary.archives_skipped_no_match,
            "archives_ambiguous_match": summary.archives_ambiguous_match,
            "archives_multiple_legacy_records_same_target": summary.archives_multiple_legacy_records_same_target,
            "titles_mojibake_repaired": summary.titles_mojibake_repaired,
            "categories_restored": summary.categories_restored,
            "categories_skipped_already_exists": summary.categories_skipped_already_exists,
            "tankoubons_restored": summary.tankoubons_restored,
            "tankoubons_skipped_already_exists": summary.tankoubons_skipped_already_exists,
            "stamps_restored": summary.stamps_restored,
            "stamps_skipped_already_exists": summary.stamps_skipped_already_exists,
            "new_category_ids": summary.new_category_ids,
            "new_tankoubon_ids": summary.new_tankoubon_ids,
            "new_stamp_ids": summary.new_stamp_ids,
            "import_count": import_count,
        });

        // Skip the (workspace-wide, not cheap) rebuild entirely when nothing was actually
        // written — every archive/category/tankoubon/stamp was either skipped, unmatched, or
        // ambiguous. Mirrors `snapshot_is_empty` above (both are really asking the same "did this
        // call change anything" question), but also covers a fresh category/tankoubon creation,
        // which writes real data without necessarily populating `snapshot` (nothing pre-existed to
        // snapshot).
        let nothing_written = summary.archives_updated == 0
            && summary.categories_restored == 0
            && summary.tankoubons_restored == 0
            && summary.stamps_restored == 0;
        if nothing_written && import_error.is_none() {
            progress_job_for_task.finish_with_result(summary_json.clone());
            jobs.finish(&job_id_for_task, summary_json).await;
        } else {
            match run_rebuild_sequence(
                &state_for_task,
                &job_id_for_task,
                action_types::DATABASE_IMPORT_LEGACY,
                auth_for_task.as_ref(),
            )
            .await
            {
                Ok(rebuild_result) => {
                    let mut result = summary_json;
                    result["rebuild"] = json!(rebuild_result);
                    match import_error {
                        // The import itself failed partway through — still report how much of it
                        // completed (not transactional, see `import_from_legacy`'s own docs)
                        // rather than only "it failed" with no indication of the partial write.
                        Some(e) => {
                            result["partial"] = json!(true);
                            let message = format!("{e} (partial progress: {result})");
                            progress_job_for_task.fail(message.clone());
                            jobs.fail(&job_id_for_task, message).await;
                        }
                        None => {
                            progress_job_for_task.finish_with_result(result.clone());
                            jobs.finish(&job_id_for_task, result).await;
                        }
                    }
                }
                Err(e) => {
                    tracing::error!(error = %e, "post-import index rebuild failed");
                    progress_job_for_task.fail(e.clone());
                    jobs.fail(&job_id_for_task, e).await;
                }
            }
        }
    });

    axum::Json(json!({
        "operation": "queue_import_legacy",
        "success": 1,
        "job": job_id,
        "job_id": progress_job.id,
        "started_at": progress_job.status().started_at,
        "events": format!("/api/backups/jobs/{}/events", progress_job.id),
    }))
    .into_response()
}

/// How many times this instance has ever run a LANraragi import — read by the frontend before
/// showing the import UI, so it can warn ("you've done this before — consider a full backup
/// first") on a 2nd-or-later import without waiting for the import itself to complete. Read-only,
/// separate from `queue_import_legacy`'s own increment (which happens after a real import
/// finishes), matching `ImportSnapshotRepository::import_count`'s own read/increment split.
async fn import_legacy_count(State(state): State<AppState>) -> Response {
    match state.import_snapshots.import_count().await {
        Ok(count) => axum::Json(json!({ "import_count": count })).into_response(),
        Err(e) => error(
            StatusCode::INTERNAL_SERVER_ERROR,
            "import_legacy_count",
            e.to_string(),
        ),
    }
}

fn import_snapshot_metadata_json(
    m: &lanrurugi_backup::import_snapshot::ImportSnapshotMetadata,
) -> serde_json::Value {
    json!({
        "id": m.id,
        "created_at": m.created_at,
        "archive_count": m.archive_count,
        "category_count": m.category_count,
        "tankoubon_count": m.tankoubon_count,
        "stamp_count": m.stamp_count,
    })
}

/// Newest-first metadata list (no `document` payload — see
/// `ImportSnapshotRepository::list_metadata`'s own docs) for the Backup page's Time-Machine-style
/// rollback-point picker.
async fn list_import_snapshots(State(state): State<AppState>) -> Response {
    match state.import_snapshots.list_metadata().await {
        Ok(snapshots) => {
            let body: Vec<_> = snapshots
                .iter()
                .map(import_snapshot_metadata_json)
                .collect();
            axum::Json(body).into_response()
        }
        Err(e) => error(
            StatusCode::INTERNAL_SERVER_ERROR,
            "list_import_snapshots",
            e.to_string(),
        ),
    }
}

/// Returns the full `BackupDocument` payload as a downloadable JSON file — same shape
/// `POST /database/restore` accepts, so the frontend's own "restore" flow can take this file
/// straight back in with zero format translation on either side.
async fn download_import_snapshot(
    State(state): State<AppState>,
    Path(id): Path<String>,
) -> Response {
    match state.import_snapshots.get(&id).await {
        Ok(Some(snapshot)) => (
            [(header::CONTENT_TYPE, "application/json")],
            axum::Json(snapshot.document),
        )
            .into_response(),
        Ok(None) => not_found(
            "download_import_snapshot",
            format!("Snapshot {id} not found."),
        ),
        Err(e) => error(
            StatusCode::INTERNAL_SERVER_ERROR,
            "download_import_snapshot",
            e.to_string(),
        ),
    }
}

async fn delete_import_snapshot(
    State(state): State<AppState>,
    auth: Option<axum::extract::Extension<AuthContext>>,
    Path(id): Path<String>,
) -> Response {
    match state.import_snapshots.get(&id).await {
        Ok(None) => {
            return not_found(
                "delete_import_snapshot",
                format!("Snapshot {id} not found."),
            )
        }
        Err(e) => {
            return error(
                StatusCode::INTERNAL_SERVER_ERROR,
                "delete_import_snapshot",
                e.to_string(),
            )
        }
        Ok(Some(_)) => {}
    };
    match state.import_snapshots.delete(&id).await {
        Ok(()) => {
            record_manual(
                &state,
                auth.as_ref().map(|e| &e.0),
                action_types::DATABASE_IMPORT_LEGACY,
                ActivityTarget {
                    id: Some(id.clone()),
                    label: None,
                    kind: Some("import_snapshot".to_string()),
                },
                Outcome::Success,
                None,
                None,
            )
            .await;
            axum::Json(json!({ "operation": "delete_import_snapshot", "success": 1 }))
                .into_response()
        }
        Err(e) => error(
            StatusCode::INTERNAL_SERVER_ERROR,
            "delete_import_snapshot",
            e.to_string(),
        ),
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    /// specs/028 T024 — the documented boundary: `> min` records **and** `>= percent` of the
    /// library. A clean just under either bound must execute unguarded.
    #[test]
    fn the_guard_needs_both_the_absolute_and_the_relative_floor() {
        // 51 records of 100 = 51%: over both 25% and 50 records -> guarded.
        assert!(needs_guard(51, 100, 25, 50));
        // Exactly the floor: `> 50` is false at 50, so this is allowed.
        assert!(!needs_guard(50, 100, 25, 50));
        // 51 records of 10,000 = 0%: a big number but a tiny fraction -> allowed.
        assert!(!needs_guard(51, 10_000, 25, 50));
        // 60 records of 1,000 = 6%, under the percentage -> allowed.
        assert!(!needs_guard(60, 1_000, 25, 50));
        // Exactly 25% of 400 = 100 records: the percentage is inclusive, so guarded.
        assert!(needs_guard(100, 400, 25, 50));
        // A tiny library cannot trip the absolute floor at all.
        assert!(!needs_guard(3, 4, 1, 50));
        // An empty library never needs confirmation.
        assert!(!needs_guard(0, 0, 25, 50));
        // `force` is applied by the caller; the arithmetic itself has no notion of it.
        assert!(!wants_force(None));
        assert!(wants_force(Some("1")));
    }

    /// A clean that could not clear an archive's `file` field must not report it as unlinked —
    /// the response's `unlinked` used to count the attempt, claiming a file was unlinked while the
    /// record still pointed at it.
    #[test]
    fn a_failed_unlink_is_not_counted() {
        let cleared: Result<Option<String>, String> = Ok(Some("ok".to_string()));
        assert_eq!(unlinked_by(&cleared), 1);
        let refused: Result<Option<String>, String> = Err("redis unreachable".to_string());
        assert_eq!(unlinked_by(&refused), 0);
    }
}
