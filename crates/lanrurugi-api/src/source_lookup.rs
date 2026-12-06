//! `POST /archives/lookup` — the batch counterpart of `GET /search?filter=source:<url>`.
//!
//! A thin client checking "is this gallery already in the library?" had to ask once per gallery,
//! and every one of those calls is a full search: a `KEYS` scan of the archive keyspace, a title
//! `ZSCAN`, and (with grouping on) a second `KEYS` for Tankoubons. Bulk-checking a clipboard list
//! that way is hundreds of those walks. This endpoint answers the same question for a whole list
//! from the tag index alone.
//!
//! Read-only in spite of the verb (like `POST /plugin-wizard/lookup`), and deliberately outside the
//! legacy-mirroring `/search*` group: `source:` here means "the archive carrying this source tag",
//! with no Tankoubon folding, no sorting, no pagination and no query syntax.

use std::collections::{HashMap, HashSet};

use axum::extract::State;
use axum::http::StatusCode;
use axum::response::Response;
use axum::routing::post;
use axum::{Json, Router};
use deadpool_redis::redis::AsyncCommands;
use serde::Deserialize;
use serde_json::{json, Map, Value};

use lanrurugi_storage::keys::PENDING_VISIBILITY_SET;

use crate::common::{error, ok};
use crate::AppState;

/// Upper bound on one request. Clients are expected to chunk well below this (the e-hentai
/// userscript uses 200); the cap keeps one request's Redis pipelines bounded no matter what is
/// sent, and one request body far below axum's own 2 MB limit.
const MAX_SOURCES: usize = 500;

pub fn router() -> Router<AppState> {
    Router::new().route("/archives/lookup", post(lookup_sources))
}

#[derive(Debug, Deserialize)]
pub struct LookupRequest {
    /// Sources in any spelling a plugin may have stored: a bare `host/path`, a full URL with either
    /// scheme, with or without a trailing slash, optionally already prefixed with `source:`.
    pub sources: Vec<String>,
}

/// Answer "which archives carry this source tag?" for a batch of sources.
///
/// One entry per distinct input, keyed by exactly the string that was sent (trimmed), so a client
/// never has to guess which normalization was applied. `arcids` is a list, not a single id: two
/// archives can carry the same `source:` tag after a duplicate import or a repair. A source no
/// archived record answers comes back with an empty list rather than being omitted.
///
/// `title` is the first surviving archive's own title, or `null` — enough for a client to label a
/// hit without a second request.
///
/// Answers at the archive level: an archive filed into a Tankoubon is still reported (grouping
/// never hides it here), and a Tankoubon's own aggregate id is never reported as an archive.
///
/// A record is only reported when it is readable: archives catalogued but not yet published
/// (`PENDING_VISIBILITY_SET`) and records whose file is still on its way in (an empty `file`) are
/// omitted, matching what `/search` shows and what the reader can actually open.
///
/// At most 500 sources per request; larger lists are rejected rather than truncated. Fails with
/// `400` for an empty list.
async fn lookup_sources(
    State(state): State<AppState>,
    Json(request): Json<LookupRequest>,
) -> Response {
    if request.sources.is_empty() {
        return error(
            StatusCode::BAD_REQUEST,
            "lookup_sources",
            "No sources given.",
        );
    }
    if request.sources.len() > MAX_SOURCES {
        return error(
            StatusCode::BAD_REQUEST,
            "lookup_sources",
            format!("At most {MAX_SOURCES} sources per request; split larger lists."),
        );
    }

    // Deduplicate while keeping the caller's own spelling — the response is keyed by it.
    let mut unique: Vec<String> = Vec::with_capacity(request.sources.len());
    let mut seen: HashSet<&str> = HashSet::with_capacity(request.sources.len());
    for source in &request.sources {
        let trimmed = source.trim();
        if !trimmed.is_empty() && seen.insert(trimmed) {
            unique.push(trimmed.to_string());
        }
    }
    if unique.is_empty() {
        return error(
            StatusCode::BAD_REQUEST,
            "lookup_sources",
            "No sources given.",
        );
    }

    let source_equivalences = crate::settings::read_source_equivalences(&state).await;
    let ids_by_source = match lanrurugi_search::engine::lookup_sources(
        &state.redis.search,
        &state.equivalence,
        &unique,
        &source_equivalences,
    )
    .await
    {
        Ok(ids) => ids,
        Err(e) => {
            return error(
                StatusCode::INTERNAL_SERVER_ERROR,
                "lookup_sources",
                e.to_string(),
            )
        }
    };

    let mut archive_conn = match state.redis.archive.get().await {
        Ok(conn) => conn,
        Err(e) => {
            return error(
                StatusCode::INTERNAL_SERVER_ERROR,
                "lookup_sources",
                e.to_string(),
            )
        }
    };
    let unpublished: HashSet<String> = archive_conn
        .smembers(PENDING_VISIBILITY_SET)
        .await
        .unwrap_or_default();

    // One round trip for every candidate record, rather than one per id: `file` answers "are the
    // bytes here yet", `title` labels the hit.
    let mut wanted: Vec<String> = Vec::new();
    {
        let mut queued: HashSet<&String> = HashSet::new();
        for ids in &ids_by_source {
            for id in ids {
                if !unpublished.contains(id) && queued.insert(id) {
                    wanted.push(id.clone());
                }
            }
        }
    }
    let mut fetched: HashMap<String, (String, String)> = HashMap::with_capacity(wanted.len());
    if !wanted.is_empty() {
        let mut pipe = deadpool_redis::redis::pipe();
        for id in &wanted {
            let mut cmd = deadpool_redis::redis::cmd("HMGET");
            cmd.arg(id).arg("title").arg("file");
            pipe.add_command(cmd);
        }
        let rows: std::result::Result<Vec<Vec<Option<String>>>, _> =
            pipe.query_async(&mut *archive_conn).await;
        let rows = match rows {
            Ok(rows) => rows,
            Err(e) => {
                return error(
                    StatusCode::INTERNAL_SERVER_ERROR,
                    "lookup_sources",
                    e.to_string(),
                )
            }
        };
        for (id, row) in wanted.iter().zip(rows) {
            let title = row.first().cloned().flatten().unwrap_or_default();
            let file = row.get(1).cloned().flatten().unwrap_or_default();
            // An id the index still lists but the archive hash no longer holds is a stale index
            // entry (a deleted archive whose `INDEX_*` membership was missed), not a hit.
            if title.is_empty() && file.is_empty() {
                continue;
            }
            fetched.insert(id.clone(), (title, file));
        }
    }

    let revisions = revision_matches(&state, &unique, &source_equivalences, &unpublished).await;

    let mut matches: Map<String, Value> = Map::with_capacity(unique.len());
    for (index, source) in unique.iter().enumerate() {
        let mut arcids: Vec<&String> = Vec::new();
        let mut title: Option<String> = None;
        for id in &ids_by_source[index] {
            let Some((found_title, file)) = fetched.get(id) else {
                continue;
            };
            if file.is_empty() {
                continue;
            }
            if title.is_none() {
                title = Some(found_title.clone());
            }
            arcids.push(id);
        }
        let held: Vec<Value> = revisions[index]
            .iter()
            .filter(|hit| {
                !arcids
                    .iter()
                    .any(|id| Some(id.as_str()) == hit["arcid"].as_str())
            })
            .cloned()
            .collect();
        matches.insert(
            source.clone(),
            json!({
                "arcids": arcids,
                "title": title,
                "revisions": held,
            }),
        );
    }

    ok("lookup_sources", [("matches", Value::Object(matches))])
}

/// For each source, the readable archives holding *another* revision of the same work, found through
/// the stored revision chains: `{arcid, title, source, posted_at, relation, latest}`, where
/// `relation` is `newer` / `older` / `same` (the held revision against the one asked about, by the
/// chain's `posted_at`) and `latest` says whether the held one is the newest the chain knows.
/// Best effort: any read failure yields no revision hits rather than failing the lookup.
async fn revision_matches(
    state: &AppState,
    sources: &[String],
    source_equivalences: &[Vec<String>],
    unpublished: &HashSet<String>,
) -> Vec<Vec<Value>> {
    use lanrurugi_storage::repository::revision_source_key;
    let mut out: Vec<Vec<Value>> = vec![Vec::new(); sources.len()];
    let spellings: Vec<Vec<String>> = sources
        .iter()
        .map(|source| lanrurugi_search::engine::source_spellings(source, source_equivalences))
        .collect();
    let flat: Vec<String> = spellings.iter().flatten().cloned().collect();
    let Ok(holders_flat) = state.repos.archives.revision_holders(&flat).await else {
        return out;
    };
    let mut holders: Vec<Vec<String>> = Vec::with_capacity(sources.len());
    let mut offset = 0;
    for variants in &spellings {
        let mut ids: Vec<String> = Vec::new();
        for held in &holders_flat[offset..offset + variants.len()] {
            for id in held {
                if !unpublished.contains(id) && !ids.contains(id) {
                    ids.push(id.clone());
                }
            }
        }
        offset += variants.len();
        holders.push(ids);
    }
    let mut wanted: Vec<lanrurugi_core::ids::ArchiveId> = Vec::new();
    for id in holders.iter().flatten() {
        let id = lanrurugi_core::ids::ArchiveId(id.clone());
        if !wanted.contains(&id) {
            wanted.push(id);
        }
    }
    if wanted.is_empty() {
        return out;
    }
    let Ok(chains) = state.repos.archives.version_histories_for(&wanted).await else {
        return out;
    };
    let chains: HashMap<String, Vec<(String, String)>> = chains
        .into_iter()
        .map(|(id, chain)| (id.as_str().to_string(), chain))
        .collect();
    let mut records: HashMap<String, lanrurugi_core::entities::Archive> = HashMap::new();
    for id in &wanted {
        if let Ok(Some(archive)) = state.repos.archives.get(id).await
            && !archive.file.is_empty()
        {
            records.insert(id.as_str().to_string(), archive);
        }
    }

    for (index, ids) in holders.iter().enumerate() {
        let asked: HashSet<String> = spellings[index]
            .iter()
            .map(|s| revision_source_key(s))
            .collect();
        for id in ids {
            let (Some(archive), Some(chain)) = (records.get(id), chains.get(id)) else {
                continue;
            };
            let asked_posted = chain
                .iter()
                .find(|(source, _)| asked.contains(&revision_source_key(source)))
                .map(|(_, posted)| posted.clone());
            let held_source = crate::subscriptions::api::archive_source(
                archive.primary_source.as_deref(),
                &archive.tags.as_string(),
            );
            let held_posted = held_source.as_deref().and_then(|source| {
                let key = revision_source_key(source);
                chain
                    .iter()
                    .find(|(entry, _)| revision_source_key(entry) == key)
                    .map(|(_, posted)| posted.clone())
            });
            let newest = chain.iter().map(|(_, posted)| posted.as_str()).max();
            out[index].push(json!({
                "arcid": id,
                "title": archive.title,
                "source": held_source,
                "posted_at": held_posted,
                "relation": relation(held_posted.as_deref(), asked_posted.as_deref()),
                "latest": held_posted.as_deref().is_some_and(|held| Some(held) == newest),
            }));
        }
    }
    out
}

/// The held revision against the one asked about, by the chain's `posted_at` (ISO 8601, so string
/// order is time order).
fn relation(held: Option<&str>, asked: Option<&str>) -> &'static str {
    match (held, asked) {
        (Some(held), Some(asked)) if held > asked => "newer",
        (Some(held), Some(asked)) if held < asked => "older",
        (Some(_), Some(_)) => "same",
        _ => "unknown",
    }
}

#[cfg(test)]
mod revision_tests {
    use super::relation;

    #[test]
    fn a_held_revision_is_placed_against_the_one_asked_about() {
        let older = Some("2026-11-20T11:58:30.000Z");
        let newer = Some("2026-11-27T10:49:48.000Z");
        assert_eq!(relation(newer, older), "newer");
        assert_eq!(relation(older, newer), "older");
        assert_eq!(relation(newer, newer), "same");
        assert_eq!(relation(None, newer), "unknown");
    }
}
