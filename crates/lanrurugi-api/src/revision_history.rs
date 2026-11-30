//! `GET /activity/{id}/revisions` — every revision of the work a "replaced older revision" record
//! is about, with where each one stands now: in the library, in the recycle bin, or deleted (and
//! when, and by what). Read on demand when the record's detail is opened.

use std::collections::HashMap;

use axum::extract::{Path, State};
use axum::http::StatusCode;
use axum::response::{IntoResponse, Response};
use axum::routing::get;
use axum::{Json, Router};
use lanrurugi_storage::repository::revision_source_key;
use serde_json::{json, Value};

use crate::common::error;
use crate::AppState;

pub fn router() -> Router<AppState> {
    Router::new().route("/activity/{id}/revisions", get(revisions))
}

/// One row per revision in the chain, newest first: `{source, posted_at, in_library, archives}`,
/// where each archive is `{arcid, title, status, added_at, removed_at?, removal?, replaced_by?}` and
/// `status` is `in_library` / `recycled` / `deleted`. The chain is the one stored on the record
/// (`after.revision_chain`), else the new revision's own if it is still in the library; a record
/// with neither answers an empty list.
async fn revisions(State(state): State<AppState>, Path(id): Path<String>) -> Response {
    let entry = match state.activity.get(&id).await {
        Ok(Some(entry)) => entry,
        Ok(None) => {
            return error(
                StatusCode::NOT_FOUND,
                "activity_revisions",
                format!("{id} does not exist."),
            )
        }
        Err(e) => {
            return error(
                StatusCode::INTERNAL_SERVER_ERROR,
                "activity_revisions",
                e.to_string(),
            )
        }
    };
    let stored: Option<Vec<(String, String)>> = entry
        .after
        .as_ref()
        .and_then(|after| after.get("revision_chain"))
        .and_then(|chain| serde_json::from_value(chain.clone()).ok());
    let mut chain = match stored {
        Some(chain) if !chain.is_empty() => chain,
        _ => match entry.target.id.as_deref() {
            Some(target) => state
                .repos
                .archives
                .version_history(&lanrurugi_core::ids::ArchiveId(target.to_string()))
                .await
                .ok()
                .flatten()
                .unwrap_or_default(),
            None => Vec::new(),
        },
    };
    chain.sort_by(|a, b| b.1.cmp(&a.1));

    let rows = rows_for(&state, &chain).await;
    Json(json!({ "operation": "activity_revisions", "success": 1, "revisions": rows }))
        .into_response()
}

async fn rows_for(state: &AppState, chain: &[(String, String)]) -> Vec<Value> {
    let mut by_source: HashMap<String, Vec<Value>> = HashMap::new();
    let sources: Vec<String> = chain.iter().map(|(source, _)| source.clone()).collect();
    if sources.is_empty() {
        return Vec::new();
    }

    // In the library: archives whose own source tag is one of the chain's.
    let source_equivalences = crate::settings::read_source_equivalences(state).await;
    if let Ok(ids_by_source) = lanrurugi_search::engine::lookup_sources(
        &state.redis.search,
        &state.equivalence,
        &sources,
        &source_equivalences,
    )
    .await
    {
        for (source, ids) in sources.iter().zip(ids_by_source) {
            for id in ids {
                let Ok(Some(archive)) = state
                    .repos
                    .archives
                    .get(&lanrurugi_core::ids::ArchiveId(id.clone()))
                    .await
                else {
                    continue;
                };
                if archive.file.is_empty() {
                    continue;
                }
                by_source
                    .entry(revision_source_key(source))
                    .or_default()
                    .push(json!({
                        "arcid": id,
                        "title": archive.title,
                        "status": "in_library",
                        "added_at": date_added(&archive.tags),
                    }));
            }
        }
    }

    // In the recycle bin.
    if let Ok(bin) = lanrurugi_storage::recycle::RecycleRepository::new(state.redis.archive.clone())
        .list()
        .await
    {
        for item in bin {
            let Some(source) = crate::subscriptions::api::archive_source(
                item.snapshot.primary_source.as_deref(),
                &item.snapshot.tags,
            ) else {
                continue;
            };
            by_source
                .entry(revision_source_key(&source))
                .or_default()
                .push(json!({
                    "arcid": item.id.as_str(),
                    "title": item.title,
                    "status": "recycled",
                    "added_at": date_added(&item.snapshot.tags),
                    "removed_at": item.deleted_at,
                    "removal": "recycled",
                }));
        }
    }

    // Deleted outright (deletion journal).
    if let Ok(journal) = crate::deletions::journal_list(state).await {
        for record in journal {
            let Some(source) = crate::subscriptions::api::archive_source(
                record.record.primary_source.as_deref(),
                &record.record.tags,
            ) else {
                continue;
            };
            let key = revision_source_key(&source);
            let slot = by_source.entry(key).or_default();
            // Restored or rescanned since: the live record above already speaks for it.
            if slot.iter().any(|a| a["arcid"] == record.record.id.as_str()) {
                continue;
            }
            slot.push(json!({
                "arcid": record.record.id.as_str(),
                "title": record.record.title,
                "status": "deleted",
                "added_at": date_added(&record.record.tags),
                "removed_at": record.deleted_at_ms / 1000,
                "removal": record.source,
                "replaced_by": record.replaced_by,
            }));
        }
    }

    chain
        .iter()
        .map(|(source, posted_at)| {
            let archives = by_source
                .remove(&revision_source_key(source))
                .unwrap_or_default();
            let in_library = archives.iter().any(|a| a["status"] == "in_library");
            json!({
                "source": source,
                "posted_at": posted_at,
                "in_library": in_library,
                "archives": archives,
            })
        })
        .collect()
}

/// `date_added:<unix seconds>` from an archive's tags.
fn date_added(tags: &str) -> Option<i64> {
    tags.split(',')
        .find_map(|tag| tag.trim().strip_prefix("date_added:"))
        .and_then(|value| value.trim().parse().ok())
}

#[cfg(test)]
mod tests {
    use super::date_added;

    #[test]
    fn date_added_is_read_from_the_tags() {
        assert_eq!(
            date_added("artist:x, date_added:1796018337,source:a/b"),
            Some(1796018337)
        );
        assert_eq!(date_added("artist:x"), None);
    }
}
