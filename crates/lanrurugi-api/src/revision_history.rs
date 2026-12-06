//! `GET /activity/{id}/revisions` — every revision of the work a "replaced older revision" record
//! is about, as the library stood right after that record: which revisions were in it, when each
//! came in, and when and how the ones already gone left. Read on demand when the detail is opened.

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
    Router::new()
        .route("/activity/{id}/revisions", get(revisions))
        .route("/archives/{id}/revisions", get(archive_revisions))
}

/// `GET /archives/{id}/revisions` — the same rows for an archive's own version chain, as the library
/// stands now (the reader overview's version history). Empty when it has no chain.
async fn archive_revisions(State(state): State<AppState>, Path(id): Path<String>) -> Response {
    let mut chain = state
        .repos
        .archives
        .version_history(&lanrurugi_core::ids::ArchiveId(id))
        .await
        .ok()
        .flatten()
        .unwrap_or_default();
    chain.sort_by(|a, b| b.1.cmp(&a.1));
    let rows = rows_for(&state, &chain).await;
    Json(json!({ "operation": "archive_revisions", "success": 1, "revisions": rows }))
        .into_response()
}

/// One row per revision in the chain, newest first: `{source, posted_at, in_library, archives}`,
/// where each archive is `{arcid, title, status, added_at, removed_at?, removal?, replaced_by?}` and
/// `status` is `in_library` / `recycled` / `deleted` **as of the record's time**: an archive added
/// later is left out, one removed later shows as still in the library, and the revisions this record
/// replaced show as removed. The chain is the one stored on the record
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

    let replaced: Vec<String> = entry
        .after
        .as_ref()
        .and_then(|after| after.get("replaced"))
        .and_then(Value::as_array)
        .map(|list| {
            list.iter()
                .filter_map(|r| r["archive_id"].as_str().map(str::to_string))
                .collect()
        })
        .unwrap_or_default();
    let mut rows = rows_for(&state, &chain).await;
    as_of(
        &mut rows,
        entry.timestamp,
        entry.target.id.as_deref(),
        &replaced,
    );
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
                        "added_at": date_added(&archive.tags.as_string()),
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
                &record.record.tags.as_string(),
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
                "added_at": date_added(&record.record.tags.as_string()),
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

/// Rewrites live `rows` to the library as it stood at `at`, right after the record: archives added
/// later are dropped (the record's own new archive always stays), archives removed later read as
/// still in the library, and the ones in `replaced` read as removed even if their deletion landed a
/// few seconds after the record was written.
fn as_of(rows: &mut [Value], at: i64, target: Option<&str>, replaced: &[String]) {
    for row in rows.iter_mut() {
        let Some(archives) = row["archives"].as_array_mut() else {
            continue;
        };
        archives.retain(|a| {
            let id = a["arcid"].as_str().unwrap_or_default();
            Some(id) == target || a["added_at"].as_i64().is_none_or(|added| added <= at)
        });
        for archive in archives.iter_mut() {
            let id = archive["arcid"].as_str().unwrap_or_default().to_string();
            let removed_later = archive["removed_at"]
                .as_i64()
                .is_some_and(|removed| removed > at);
            if archive["status"] != "in_library" && removed_later && !replaced.contains(&id) {
                archive["status"] = json!("in_library");
                if let Some(map) = archive.as_object_mut() {
                    map.remove("removed_at");
                    map.remove("removal");
                    map.remove("replaced_by");
                }
            }
        }
        let in_library = archives.iter().any(|a| a["status"] == "in_library");
        row["in_library"] = json!(in_library);
    }
}

/// `date_added:<unix seconds>` from an archive's tags.
fn date_added(tags: &str) -> Option<i64> {
    tags.split(',')
        .find_map(|tag| tag.trim().strip_prefix("date_added:"))
        .and_then(|value| value.trim().parse().ok())
}

#[cfg(test)]
mod tests {
    use super::{as_of, date_added};
    use serde_json::json;

    #[test]
    fn rows_are_rewound_to_the_record_time() {
        let mut rows = vec![
            json!({"source": "c", "in_library": true, "archives": [
                {"arcid": "new", "status": "in_library", "added_at": 100},
            ]}),
            json!({"source": "b", "in_library": true, "archives": [
                {"arcid": "later", "status": "in_library", "added_at": 300},
            ]}),
            json!({"source": "a", "in_library": false, "archives": [
                {"arcid": "replaced", "status": "deleted", "added_at": 50, "removed_at": 108, "removal": "superseded"},
            ]}),
            json!({"source": "z", "in_library": false, "archives": [
                {"arcid": "gone-later", "status": "recycled", "added_at": 10, "removed_at": 500, "removal": "recycled"},
            ]}),
        ];
        as_of(&mut rows, 103, Some("new"), &["replaced".to_string()]);
        assert_eq!(rows[0]["in_library"], true);
        assert_eq!(
            rows[1]["archives"].as_array().unwrap().len(),
            0,
            "added after the record"
        );
        assert_eq!(rows[1]["in_library"], false);
        assert_eq!(
            rows[2]["archives"][0]["status"], "deleted",
            "replaced by this record"
        );
        assert_eq!(
            rows[3]["archives"][0]["status"], "in_library",
            "removed only later"
        );
        assert!(rows[3]["archives"][0].get("removed_at").is_none());
        assert_eq!(rows[3]["in_library"], true);
    }

    #[test]
    fn date_added_is_read_from_the_tags() {
        assert_eq!(
            date_added("artist:x, date_added:1796018337,source:a/b"),
            Some(1796018337)
        );
        assert_eq!(date_added("artist:x"), None);
    }
}
