//! `POST /archives/version-chains` — the batch drawer's "check version chains": for each archive,
//! whether its source site knows other revisions of the work, and if so its whole chain, stored onto
//! the archive when the library had none or an incomplete one (archives imported, or downloaded
//! before chains were recorded). A background job, since a selection can be thousands of archives
//! and each site is asked at its own pace; `GET /jobs/{id}` carries progress and, once done, one
//! result per archive (archives with no other revision only counted).

use std::collections::{BTreeMap, HashMap};
use std::time::Duration;

use axum::extract::State;
use axum::response::{IntoResponse, Response};
use axum::routing::post;
use axum::{Json, Router};
use serde::Deserialize;
use serde_json::{json, Value};
use tokio_util::sync::CancellationToken;

use lanrurugi_core::ids::ArchiveId;

use crate::revision_check::{checking_plugins, host_of, own_source, remember};
use crate::AppState;

/// Sources per plugin call; the plugin paces the site's own requests within a call.
const CHUNK: usize = 25;
/// Between calls to the same site, so consecutive chunks do not arrive as one burst.
const CHUNK_PAUSE: Duration = Duration::from_secs(5);

static RUNNING: tokio::sync::Mutex<Option<(String, CancellationToken)>> =
    tokio::sync::Mutex::const_new(None);

pub fn router() -> Router<AppState> {
    Router::new()
        .route("/archives/version-chains", post(start))
        .route("/archives/version-chains/stop", post(stop))
}

#[derive(Debug, Deserialize)]
pub struct StartRequest {
    pub ids: Vec<String>,
}

async fn start(State(state): State<AppState>, Json(body): Json<StartRequest>) -> Response {
    let cancel = CancellationToken::new();
    let job_id = {
        let mut running = RUNNING.lock().await;
        if let Some((id, _)) = running.as_ref() {
            return Json(json!({
                "operation": "version_chains",
                "success": 1,
                "job": id,
                "already_running": true,
            }))
            .into_response();
        }
        let id = state.jobs.create("version_chains").await;
        *running = Some((id.clone(), cancel.clone()));
        id
    };
    let task_state = state.clone();
    let task_job = job_id.clone();
    let mut ids = body.ids;
    ids.dedup();
    tokio::spawn(async move {
        run(&task_state, &task_job, ids, &cancel).await;
        *RUNNING.lock().await = None;
    });
    Json(json!({ "operation": "version_chains", "success": 1, "job": job_id })).into_response()
}

async fn stop() -> Response {
    let running = RUNNING.lock().await.clone();
    if let Some((_, cancel)) = &running {
        cancel.cancel();
    }
    Json(json!({
        "operation": "version_chains_stop",
        "success": 1,
        "stopped": running.is_some(),
    }))
    .into_response()
}

/// One archive to ask about: its source, and the plugin that checks it.
struct Asked {
    id: String,
    title: String,
    source: String,
}

async fn run(state: &AppState, job_id: &str, ids: Vec<String>, cancel: &CancellationToken) {
    state.jobs.mark_active(job_id).await;
    let total = ids.len().max(1);
    let capable = checking_plugins(state).await;
    let mut plugin_for_host: HashMap<String, Option<String>> = HashMap::new();
    let mut results: BTreeMap<usize, Value> = BTreeMap::new();
    let mut by_plugin: BTreeMap<String, Vec<(usize, Asked)>> = BTreeMap::new();

    for (index, id) in ids.iter().enumerate() {
        let archive_id = ArchiveId(id.clone());
        let Ok(Some(archive)) = state.repos.archives.get(&archive_id).await else {
            results.insert(index, json!({ "id": id, "status": "missing" }));
            continue;
        };
        let source_tags: Vec<String> = archive
            .tags
            .iter()
            .filter_map(|t| t.tag.strip_prefix("source:").map(|s| s.trim().to_string()))
            .collect();
        for tag in &source_tags {
            let host = host_of(tag).to_string();
            if let std::collections::hash_map::Entry::Vacant(slot) = plugin_for_host.entry(host) {
                let found = crate::plugins::find_plugin_by_domain(state, &capable, slot.key())
                    .await
                    .map(|(namespace, _)| namespace);
                slot.insert(found);
            }
        }
        let chain = state
            .repos
            .archives
            .version_history(&archive_id)
            .await
            .ok()
            .flatten();
        let covered = |source: &str| {
            plugin_for_host
                .get(host_of(source))
                .is_some_and(|ns| ns.is_some())
        };
        let namespace = own_source(chain.as_deref(), &source_tags, covered).and_then(|source| {
            let namespace = plugin_for_host.get(host_of(&source)).cloned().flatten()?;
            Some((source, namespace))
        });
        match namespace {
            Some((source, namespace)) => by_plugin.entry(namespace).or_default().push((
                index,
                Asked {
                    id: id.clone(),
                    title: archive.title.clone(),
                    source,
                },
            )),
            None => {
                results.insert(
                    index,
                    json!({ "id": id, "title": archive.title, "status": "unsupported" }),
                );
            }
        }
    }
    state
        .jobs
        .set_progress(job_id, results.len() as f32 / total as f32)
        .await;

    'plugins: for (namespace, asked) in by_plugin {
        for (n, chunk) in asked.chunks(CHUNK).enumerate() {
            if cancel.is_cancelled() {
                break 'plugins;
            }
            if n > 0 {
                tokio::select! {
                    _ = tokio::time::sleep(CHUNK_PAUSE) => {}
                    _ = cancel.cancelled() => break 'plugins,
                }
            }
            let sources: Vec<String> = chunk.iter().map(|(_, a)| a.source.clone()).collect();
            let answers = match state
                .plugins
                .check_revisions(&namespace, &sources, true)
                .await
            {
                Ok(Some(result)) => result.results,
                Ok(None) => Vec::new(),
                Err(e) => {
                    for (index, a) in chunk {
                        results.insert(
                            *index,
                            json!({ "id": a.id, "title": a.title, "status": "error", "error": e.to_string() }),
                        );
                    }
                    continue;
                }
            };
            // The update check reuses what was learned, without the chains it never needs; the
            // reader's history-aware check can reuse the full answers.
            remember(&namespace, &answers, true);
            let slim: Vec<_> = answers
                .iter()
                .cloned()
                .map(|mut a| {
                    a.version_history = None;
                    a
                })
                .collect();
            remember(&namespace, &slim, false);
            let by_source: HashMap<&str, _> =
                answers.iter().map(|a| (a.source.as_str(), a)).collect();
            for (index, a) in chunk {
                let outcome = match by_source.get(a.source.as_str()) {
                    None => json!({ "status": "error", "error": "no answer" }),
                    Some(answer) if answer.error.is_some() => {
                        json!({ "status": "error", "error": answer.error })
                    }
                    Some(answer) => store_chain(state, a, answer).await,
                };
                let mut entry = json!({ "id": a.id, "title": a.title });
                if let (Value::Object(entry), Value::Object(outcome)) = (&mut entry, outcome) {
                    entry.extend(outcome);
                }
                results.insert(*index, entry);
            }
            state
                .jobs
                .set_progress(job_id, results.len() as f32 / total as f32)
                .await;
        }
    }

    // Whether each archive already updates automatically, for the drawer's checkboxes.
    let auto = crate::auto_update::archive_ids(state).await;
    let list: Vec<Value> = results
        .into_values()
        .map(|mut entry| {
            let on = entry["id"].as_str().is_some_and(|id| auto.contains(id));
            entry["auto_update"] = json!(on);
            entry
        })
        .collect();
    let count = |status: &str| list.iter().filter(|e| e["status"] == status).count();
    let counts = json!({
        "cancelled": cancel.is_cancelled(),
        "filled": count("filled"),
        "present": count("present"),
        "none": count("none"),
        "unsupported": count("unsupported"),
        "error": count("error"),
    });
    // Only counted: they are usually most of a selection, and a job result is capped at 1 MiB.
    let list: Vec<Value> = list.into_iter().filter(|e| e["status"] != "none").collect();
    let mut summary = counts;
    summary["results"] = json!(list);
    state.jobs.finish(job_id, summary).await;
}

/// Stores the chain the plugin reported when the library's own lacks any of it, and says which.
async fn store_chain(
    state: &AppState,
    asked: &Asked,
    answer: &lanrurugi_plugin::protocol::RevisionCheck,
) -> Value {
    let reported: Vec<(String, String)> = answer
        .version_history
        .iter()
        .flatten()
        .map(|e| (e.source.clone(), e.posted_at.clone()))
        .collect();
    if reported.len() < 2 {
        return match answer.has_other_revisions {
            // The plugin says there are others but sent no chain (it does not walk them).
            Some(true) => json!({ "status": "present", "revisions": null }),
            _ => json!({ "status": "none" }),
        };
    }
    match merge_reported_history(state, &asked.id, &reported).await {
        Ok(ChainMerge::Present { revisions }) => {
            json!({ "status": "present", "revisions": revisions })
        }
        Ok(ChainMerge::Filled { revisions, added }) => {
            json!({ "status": "filled", "revisions": revisions, "added": added })
        }
        Err(e) => json!({ "status": "error", "error": e }),
    }
}

/// What merging a site-reported chain did to the library's stored one.
pub(crate) enum ChainMerge {
    /// The library already recorded every reported revision.
    Present { revisions: usize },
    /// At least one reported revision was added (and the stored chain rewritten).
    Filled { revisions: usize, added: usize },
}

/// Stores any reported revisions the archive's stored chain lacks. The stored chain keeps its
/// own order and entries; reported ones are appended. Shared by the batch "check version chains"
/// job and the reader's on-demand update check (where `with_history` asks the plugin for it).
pub(crate) async fn merge_reported_history(
    state: &AppState,
    archive_id: &str,
    reported: &[(String, String)],
) -> Result<ChainMerge, String> {
    let id = ArchiveId(archive_id.to_string());
    let mut merged = state
        .repos
        .archives
        .version_history(&id)
        .await
        .map_err(|e| e.to_string())?
        .unwrap_or_default();
    let before = merged.len();
    for entry in reported {
        if !merged.iter().any(|(s, _)| *s == entry.0) {
            merged.push(entry.clone());
        }
    }
    if merged.len() == before {
        return Ok(ChainMerge::Present { revisions: before });
    }
    state
        .repos
        .archives
        .set_version_history(&id, &merged)
        .await
        .map_err(|e| e.to_string())?;
    Ok(ChainMerge::Filled {
        revisions: merged.len(),
        added: merged.len() - before,
    })
}
