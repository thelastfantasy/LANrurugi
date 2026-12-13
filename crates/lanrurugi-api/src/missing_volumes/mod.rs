//! `POST /archives/missing-volumes` — the batch drawer's "find missing volumes": groups the selected
//! archives into series and reports which volumes each series lacks, with the model doing the
//! recognition and the server the counting (`specs/037-missing-volumes`). A background job like
//! `version_chains`, since a reverse proxy would cut a minute-long request; `GET /jobs/{id}` carries
//! progress and the report. Read-only: nothing is written to any record.

pub mod analyze;
pub mod page_text;

use std::collections::HashSet;

use axum::extract::State;
use axum::http::StatusCode;
use axum::response::{IntoResponse, Response};
use axum::routing::{get, post};
use axum::{Json, Router};
use serde::Deserialize;
use serde_json::json;
use tokio_util::sync::CancellationToken;

use lanrurugi_core::ids::{ArchiveId, TankId};
use lanrurugi_llm::LlmErrorClass;

use crate::activity::record_manual;
use crate::auth_context::AuthContext;
use crate::common::error;
use crate::AppState;
use analyze::{Candidate, MissingVolumeReport};
use lanrurugi_storage::activity::{action_types, ActivityTarget, Outcome};

/// Archives per analysis, after Tankoubons are expanded.
pub const MAX_ARCHIVES: usize = 300;
/// Characters of hint text.
pub const MAX_HINT_CHARS: usize = 4_000;
/// Values per tag namespace sent along with a title.
const TAG_VALUES: usize = 3;

static RUNNING: tokio::sync::Mutex<Option<(String, CancellationToken)>> =
    tokio::sync::Mutex::const_new(None);

pub fn router() -> Router<AppState> {
    Router::new()
        .route("/archives/missing-volumes", post(start))
        .route("/archives/missing-volumes/stop", post(stop))
        .route("/archives/missing-volumes/sites", get(trusted_sites))
}

/// `GET /archives/missing-volumes/sites` — the reference sites the model may open without the hint
/// or a read page linking them (`analyze::TRUSTED_SITES`), as `host` + path prefix, for the drawer
/// to list.
async fn trusted_sites() -> axum::Json<serde_json::Value> {
    let sites: Vec<String> = analyze::TRUSTED_SITES
        .iter()
        .map(|(host, prefix)| format!("{host}{prefix}"))
        .collect();
    axum::Json(json!({ "sites": sites }))
}

#[derive(Debug, Deserialize)]
pub struct StartRequest {
    pub ids: Vec<String>,
    #[serde(default)]
    pub hint: String,
    #[serde(default)]
    pub lang: Option<String>,
    /// Lets the model search the web and read pages through DeepSeek's Search / Fetch APIs; off,
    /// pages named in the hint are read by this server and only their links can be followed.
    #[serde(default)]
    pub search: bool,
}

/// Starts an analysis of `ids` (archives, or Tankoubons standing for their members), stopping one
/// that is still running. `400` for an empty or oversized selection or hint, `503` when no AI
/// provider is configured.
async fn start(
    State(state): State<AppState>,
    auth: Option<axum::extract::Extension<AuthContext>>,
    Json(body): Json<StartRequest>,
) -> Response {
    const OP: &str = "missing_volumes";
    if body.hint.chars().count() > MAX_HINT_CHARS {
        return error(StatusCode::BAD_REQUEST, OP, "hint_too_long");
    }
    let (candidates, skipped) = expand(&state, &body.ids).await;
    if candidates.is_empty() {
        return error(StatusCode::BAD_REQUEST, OP, "empty_selection");
    }
    if candidates.len() > MAX_ARCHIVES {
        return error(StatusCode::BAD_REQUEST, OP, "too_many_archives");
    }
    if lanrurugi_llm::resolve_api_key(&state.redis.config)
        .await
        .is_none()
    {
        return error(StatusCode::SERVICE_UNAVAILABLE, OP, "llm_not_configured");
    }

    let cancel = CancellationToken::new();
    let job_id = {
        let mut running = RUNNING.lock().await;
        if let Some((_, previous)) = running.take() {
            previous.cancel();
        }
        let id = state.jobs.create(OP).await;
        *running = Some((id.clone(), cancel.clone()));
        id
    };
    let task_state = state.clone();
    let task_job = job_id.clone();
    let auth = auth.map(|e| e.0);
    let total = candidates.len();
    let search = body.search;
    let hint = body.hint.clone();
    tokio::spawn(async move {
        // Its own task, so a panic ends the job as failed instead of leaving it active forever.
        let worker_state = task_state.clone();
        let worker_job = task_job.clone();
        let worker = tokio::spawn(async move {
            run(
                &worker_state,
                &worker_job,
                candidates,
                skipped,
                body,
                &cancel,
            )
            .await
        });
        let outcome = worker
            .await
            .unwrap_or_else(|_| Err("internal_error".to_string()));
        conclude(
            &task_state,
            &task_job,
            auth.as_ref(),
            total,
            search,
            &hint,
            outcome,
        )
        .await;
        let mut running = RUNNING.lock().await;
        if running.as_ref().is_some_and(|(id, _)| *id == task_job) {
            *running = None;
        }
    });
    Json(json!({ "operation": OP, "success": 1, "job": job_id })).into_response()
}

/// Stops the running analysis, if any; it ends as failed with `stopped`.
async fn stop() -> Response {
    let running = RUNNING.lock().await.clone();
    if let Some((_, cancel)) = &running {
        cancel.cancel();
    }
    Json(json!({
        "operation": "missing_volumes_stop",
        "success": 1,
        "stopped": running.is_some(),
    }))
    .into_response()
}

/// The selection as the model will see it, sorted by title so a series rarely straddles two
/// classification chunks, plus the ids that no longer exist.
async fn expand(state: &AppState, ids: &[String]) -> (Vec<Candidate>, Vec<String>) {
    let mut seen: HashSet<String> = HashSet::new();
    let mut candidates = Vec::new();
    let mut skipped = Vec::new();
    for id in ids {
        if let Ok(Some(archive)) = state.repos.archives.get(&ArchiveId(id.clone())).await {
            if seen.insert(archive.id.0.clone()) {
                candidates.push(candidate(&archive));
            }
            continue;
        }
        // Not an archive: a Tankoubon stands for its members, in volume order.
        let Ok(Some(tank)) = state.repos.groupings.get(&TankId(id.clone())).await else {
            skipped.push(id.clone());
            continue;
        };
        for member in &tank.archives {
            if !seen.insert(member.0.clone()) {
                continue;
            }
            if let Ok(Some(archive)) = state.repos.archives.get(member).await {
                candidates.push(candidate(&archive));
            }
        }
        if candidates.len() > MAX_ARCHIVES {
            break;
        }
    }
    candidates.sort_by_cached_key(|c| analyze::series_key(&c.title));
    (candidates, skipped)
}

fn candidate(archive: &lanrurugi_core::entities::Archive) -> Candidate {
    let values = |namespaces: &[&str]| -> Vec<String> {
        archive
            .tags
            .iter()
            .filter_map(|t| {
                let (ns, value) = t.tag.split_once(':')?;
                namespaces
                    .contains(&ns.trim())
                    .then(|| value.trim().to_string())
            })
            .filter(|v| !v.is_empty())
            .take(TAG_VALUES * namespaces.len())
            .collect()
    };
    let title = if archive.title.trim().is_empty() {
        archive.name.clone()
    } else {
        archive.title.clone()
    };
    Candidate {
        id: archive.id.0.clone(),
        title,
        creators: values(&["artist", "group"]),
        series_tags: values(&["series", "parody"]),
    }
}

async fn run(
    state: &AppState,
    job_id: &str,
    candidates: Vec<Candidate>,
    skipped: Vec<String>,
    request: StartRequest,
    cancel: &CancellationToken,
) -> Result<MissingVolumeReport, String> {
    let StartRequest {
        hint, lang, search, ..
    } = request;
    let lang = lang.unwrap_or_else(|| "zh".to_string());
    let jobs = &state.jobs;
    jobs.mark_active(job_id).await;
    let pool = &state.redis.config;

    jobs.begin_phase(job_id, "pages").await;
    let urls = page_text::extract_urls(&hint);
    let fetcher = if search {
        page_text::Fetcher::DeepSeek(pool.clone())
    } else {
        page_text::Fetcher::Server
    };
    let pages = if urls.is_empty() {
        Vec::new()
    } else {
        tokio::select! {
            pages = fetcher.fetch_all(&urls) => pages,
            _ = cancel.cancelled() => return Err(STOPPED.to_string()),
        }
    };
    let mut research = analyze::Research::new(&urls, pages, fetcher, search.then(|| pool.clone()));
    jobs.set_progress(job_id, 0.1).await;

    jobs.begin_phase(job_id, "classify").await;
    let placed = analyze::classify(pool, cancel, &candidates, |done, total| {
        let jobs = jobs.clone();
        let job_id = job_id.to_string();
        let progress = 0.1 + 0.3 * done as f32 / total.max(1) as f32;
        tokio::spawn(async move { jobs.set_progress(&job_id, progress).await });
    })
    .await;
    let placed = placed.map_err(|e| failure(&e))?;
    let (mut series, standalone) = analyze::build_groups(&candidates, &placed);

    jobs.begin_phase(job_id, "review").await;
    let mut related = Vec::new();
    if !series.is_empty()
        && let Err(e) = analyze::review(
            &analyze::ReviewRun {
                pool,
                cancel,
                lang: &lang,
                progress: &JobProgress { jobs, job_id },
            },
            &mut series,
            &hint,
            &mut research,
            &mut related,
        )
        .await
    {
        return Err(failure(&e));
    }
    series.sort_by(|a, b| a.name.cmp(&b.name));
    analyze::drop_owned_related(&mut related, &standalone);
    jobs.end_phase(job_id).await;
    if cancel.is_cancelled() {
        return Err(STOPPED.to_string());
    }

    Ok(MissingVolumeReport {
        total: candidates.len(),
        series,
        related,
        standalone,
        pages: research.pages,
        searches: research.searches,
        skipped,
    })
}

/// The review's steps as the job's phases, its progress as the last 60 % of the job's.
struct JobProgress<'a> {
    jobs: &'a lanrurugi_core::jobs::JobRegistry,
    job_id: &'a str,
}

impl analyze::ReviewProgress for JobProgress<'_> {
    async fn step(&self, step: &'static str, fraction: f32) {
        self.jobs.begin_phase(self.job_id, step).await;
        self.jobs
            .set_progress(self.job_id, 0.4 + 0.6 * fraction)
            .await;
    }
}

/// A stopped analysis's job error, which the drawer tells apart from a failure.
const STOPPED: &str = "stopped";

fn failure(e: &lanrurugi_llm::LlmError) -> String {
    if e.class() == LlmErrorClass::Cancelled {
        STOPPED.to_string()
    } else {
        format!("{}: {}", e.class().as_str(), e.message())
    }
}

/// Ends the job and writes the analysis's one activity record — whatever way it ended — carrying
/// every search and page it took rather than a record per step.
async fn conclude(
    state: &AppState,
    job_id: &str,
    auth: Option<&AuthContext>,
    total: usize,
    search: bool,
    hint: &str,
    outcome: Result<MissingVolumeReport, String>,
) {
    let (activity_outcome, details) = match &outcome {
        Ok(report) => (Outcome::Success, activity_details(report)),
        Err(reason) => (
            Outcome::Failure {
                reason: reason.clone(),
            },
            json!({ "total": total }),
        ),
    };
    match outcome.map(|report| serde_json::to_value(&report)) {
        Ok(Ok(value)) => state.jobs.finish(job_id, value).await,
        Ok(Err(e)) => state.jobs.fail(job_id, e.to_string()).await,
        Err(reason) => state.jobs.fail(job_id, reason).await,
    }
    let mut details = details;
    details["job"] = json!(job_id);
    details["search"] = json!(search);
    if !hint.is_empty() {
        details["hint"] = json!(hint.chars().take(300).collect::<String>());
    }
    let label = details["series"]
        .as_array()
        .map(|series| {
            series
                .iter()
                .filter_map(|s| s["name"].as_str())
                .take(3)
                .collect::<Vec<_>>()
                .join(" / ")
        })
        .filter(|label| !label.is_empty());
    record_manual(
        state,
        auth,
        action_types::LIBRARY_MISSING_VOLUMES,
        ActivityTarget {
            id: None,
            label,
            kind: Some("missing_volumes".to_string()),
        },
        activity_outcome,
        None,
        Some(details),
    )
    .await;
}

/// The record's `after`: counts, each series' gaps as ranges, and what was searched and read.
fn activity_details(report: &MissingVolumeReport) -> serde_json::Value {
    let missing_total: u32 = report
        .series
        .iter()
        .flat_map(|s| s.missing.iter())
        .map(|r| r.to - r.from + 1)
        .sum();
    json!({
        "total": report.total,
        "standalone": report.standalone.len(),
        "missing_total": missing_total,
        "series": report.series.iter().map(|s| json!({
            "name": s.name,
            "owned": s.volumes.len(),
            "missing": s.missing.iter().map(|r| json!({
                "from": r.from, "to": r.to, "kind": r.kind, "certain": r.certain,
            })).collect::<Vec<_>>(),
            "latest": s.latest.as_ref().map(|l| json!({ "volume": l.volume, "source": l.source })),
            "confidence": s.confidence,
        })).collect::<Vec<_>>(),
        "searches": report.searches,
        "pages": report.pages.iter().map(|p| json!({ "url": p.url, "status": p.status })).collect::<Vec<_>>(),
    })
}
