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
use axum::routing::post;
use axum::{Json, Router};
use serde::Deserialize;
use serde_json::json;
use tokio_util::sync::CancellationToken;

use lanrurugi_core::ids::{ArchiveId, TankId};
use lanrurugi_llm::LlmErrorClass;

use crate::common::error;
use crate::AppState;
use analyze::{Candidate, MissingVolumeReport};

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
}

#[derive(Debug, Deserialize)]
pub struct StartRequest {
    pub ids: Vec<String>,
    #[serde(default)]
    pub hint: String,
    #[serde(default)]
    pub lang: Option<String>,
}

/// Starts an analysis of `ids` (archives, or Tankoubons standing for their members), stopping one
/// that is still running. `400` for an empty or oversized selection or hint, `503` when no AI
/// provider is configured.
async fn start(State(state): State<AppState>, Json(body): Json<StartRequest>) -> Response {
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
    let lang = body.lang.unwrap_or_else(|| "zh".to_string());
    tokio::spawn(async move {
        run(
            &task_state,
            &task_job,
            candidates,
            skipped,
            body.hint,
            lang,
            &cancel,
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
    hint: String,
    lang: String,
    cancel: &CancellationToken,
) {
    let jobs = &state.jobs;
    jobs.mark_active(job_id).await;
    let pool = &state.redis.config;

    jobs.begin_phase(job_id, "pages").await;
    let urls = page_text::extract_urls(&hint);
    let pages = if urls.is_empty() {
        Vec::new()
    } else {
        tokio::select! {
            pages = page_text::fetch_pages(&urls) => pages,
            _ = cancel.cancelled() => {
                jobs.fail(job_id, "stopped").await;
                return;
            }
        }
    };
    jobs.set_progress(job_id, 0.1).await;

    jobs.begin_phase(job_id, "classify").await;
    let placed = analyze::classify(pool, cancel, &candidates, |done, total| {
        let jobs = jobs.clone();
        let job_id = job_id.to_string();
        let progress = 0.1 + 0.6 * done as f32 / total.max(1) as f32;
        tokio::spawn(async move { jobs.set_progress(&job_id, progress).await });
    })
    .await;
    let placed = match placed {
        Ok(placed) => placed,
        Err(e) => return fail(state, job_id, &e).await,
    };
    let (mut series, standalone) = analyze::build_groups(&candidates, &placed);

    jobs.begin_phase(job_id, "review").await;
    if !series.is_empty()
        && let Err(e) = analyze::review(pool, cancel, &mut series, &hint, &pages, &lang).await
    {
        return fail(state, job_id, &e).await;
    }
    series.sort_by(|a, b| a.name.cmp(&b.name));
    jobs.end_phase(job_id).await;
    if cancel.is_cancelled() {
        jobs.fail(job_id, "stopped").await;
        return;
    }

    let report = MissingVolumeReport {
        total: candidates.len(),
        series,
        standalone,
        pages,
        skipped,
    };
    match serde_json::to_value(&report) {
        Ok(value) => jobs.finish(job_id, value).await,
        Err(e) => jobs.fail(job_id, e.to_string()).await,
    }
}

async fn fail(state: &AppState, job_id: &str, e: &lanrurugi_llm::LlmError) {
    let message = if e.class() == LlmErrorClass::Cancelled {
        "stopped".to_string()
    } else {
        format!("{}: {}", e.class().as_str(), e.message())
    };
    state.jobs.fail(job_id, message).await;
}
