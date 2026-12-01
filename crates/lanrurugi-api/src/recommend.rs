//! Reader recommendation endpoint — `GET /api/reader/recommendations/{id}?limit=N`.
//!
//! Backed by `lanrurugi-recommend` (ONNX embedding of titles via
//! `paraphrase-multilingual-MiniLM-L12-v2`; series recognition is embedding similarity, see that
//! crate's own docs). This module owns the process-lifetime state: a client handle to the
//! `lanrurugi-embed-worker` subprocess that actually holds the loaded model (see
//! `crate::embed_worker_client`'s own doc comment for why the model moved out of this process) and
//! a per-id vector cache keyed by title — re-embedding only happens when an archive's title
//! changed since it was cached, so the common case (recommend against an already-embedded library)
//! is pure cosine math.
//!
//! Until the worker's own model is ready the endpoint returns `503` with a machine-readable `code`
//! (`model_not_ready`); the frontend shows the panel disabled / a spinner. This keeps the reader
//! fully functional on an offline or first-boot server while the 118MB model downloads —
//! `ready()`'s own meaning shifted slightly with the worker split (see that method's own doc
//! comment) but the observable behavior at this boundary is unchanged.

use std::collections::HashMap;
use std::sync::Arc;
use std::sync::Mutex;

use axum::extract::{Path, Query, State};
use axum::http::StatusCode;
use axum::response::{IntoResponse, Response};
use axum::routing::get;
use axum::Router;
use serde::Deserialize;
use serde_json::json;
use thiserror::Error;

use lanrurugi_recommend::reading::{rank, RankedCandidate, ReadingState};
use lanrurugi_recommend::recommend::{ArchiveMeta, Recommendation};

use crate::common::{error, not_found};
use crate::embed_worker_client::EmbedWorkerClient;
use crate::AppState;

#[derive(Debug, Error)]
pub enum RecommendServiceError {
    #[error("embedding model is not ready yet (still downloading/loading)")]
    ModelNotReady,
    #[error("archive {0} not found")]
    ArchiveNotFound(String),
    #[error("embedding failed: {0}")]
    Embedding(#[from] crate::embed_worker_client::EmbedWorkerError),
}

/// `archive id → (title it was embedded from, vector)`.
type VectorCache = HashMap<String, (String, Arc<Vec<f32>>)>;

/// Process-lifetime recommender state. Cheap to clone (`Arc`-backed) and shared through
/// `AppState`.
pub struct RecommendService {
    embedder: EmbedWorkerClient,
    /// Re-embed only when the title changed, so a steady library is recommended against with
    /// zero inference.
    vectors: Mutex<VectorCache>,
}

impl RecommendService {
    /// `models_dir` is threaded straight through to the worker at spawn time — see
    /// `EmbedWorkerClient::new`'s own doc comment.
    pub fn new(models_dir: std::path::PathBuf) -> Self {
        Self {
            embedder: EmbedWorkerClient::new(models_dir),
            vectors: Mutex::new(HashMap::new()),
        }
    }

    /// Cached vectors and their approximate bytes, for the resources page.
    pub fn vector_usage(&self) -> (usize, usize) {
        let cache = self.vectors.lock().unwrap();
        let bytes = cache
            .iter()
            .map(|(id, (title, vector))| id.len() + title.len() + vector.len() * 4)
            .sum();
        (cache.len(), bytes)
    }

    /// Whether the embed worker currently has a live, connected session — informational only
    /// (`health.rs`'s own reporting), same role the pre-refactor `Embedder::is_some()` check
    /// played. Unlike that check, `false` here does *not* mean recommendations are unavailable —
    /// the worker is spawned on demand by the very first `embed()` call, same as every other
    /// on-demand subprocess in this codebase (`gpu_worker_client`'s own workers) — it only means
    /// no request has needed the worker yet, or it was reclaimed after being idle. There is no
    /// longer an "acquiring/loading" state a request must wait out before recommendations work at
    /// all (unlike the old in-process startup task, which raced every early request against a
    /// background model download+load): the very first real request simply pays that same one-time
    /// cost itself, inside its own call to `recommendations()` below, and every request after that
    /// hits an already-warm worker.
    pub async fn ready(&self) -> bool {
        self.embedder.is_connected().await
    }

    /// Spawned once at server startup (`lib.rs`'s own build-app wiring, mirroring
    /// `gpu_worker_client::GpuWorkerClient::run_idle_reaper`'s own call site) — reclaims the embed
    /// worker's memory after a real idle period. Returns the same `Arc` clone of the underlying
    /// client `run_idle_reaper` needs to run against, since `RecommendService` itself owns the
    /// only `EmbedWorkerClient` instance in the process.
    pub fn embed_worker_client(&self) -> EmbedWorkerClient {
        self.embedder.clone()
    }

    /// Ranks the whole library by embedding similarity to `archive_id`'s title. Prefers the
    /// persisted cache (`lanrurugi_storage::recommend_cache`, written by
    /// `recommend_precompute.rs` at catalogue/title-change time) — a hit skips both the O(n)
    /// `archives.list_all()` Redis read and any ONNX inference entirely, so latency stops growing
    /// with library size (issue #70: the un-cached path below took 3.13s/1k, 18.06s/5k,
    /// 56.61s/20k archives cold, and didn't finish within a 2-minute timeout at 100k). On a miss —
    /// a fresh install before the first-time backfill completes, or an archive
    /// `precompute_one` hasn't gotten to yet — this falls through unchanged to the original
    /// current-request embedding path (embedding work runs inside `spawn_blocking` so an HTTP
    /// handler thread isn't pinned while ONNX infers), and fires a background `precompute_one`
    /// so the *next* request for this archive hits the cache instead.
    pub async fn recommendations(
        &self,
        state: &AppState,
        archive_id: &str,
        limit: usize,
        exclude_ids: &[String],
    ) -> Result<Vec<Recommendation>, RecommendServiceError> {
        let current = state
            .repos
            .archives
            .get(&lanrurugi_core::ids::ArchiveId(archive_id.to_string()))
            .await
            .map_err(|e| RecommendServiceError::Embedding(embed_err_from_repo(e)))?
            .ok_or_else(|| RecommendServiceError::ArchiveNotFound(archive_id.to_string()))?;
        let current_title = current.title.clone();

        if let Some(cached) = self
            .recommendations_from_cache(state, archive_id, &current, limit, exclude_ids)
            .await
        {
            return Ok(cached);
        }

        let all = state
            .repos
            .archives
            .list_all()
            .await
            .map_err(|e| RecommendServiceError::Embedding(embed_err_from_repo(e)))?;
        let candidates: Vec<ArchiveMeta> = all
            .iter()
            .map(|a| ArchiveMeta {
                id: a.id.to_string(),
                title: a.title.clone(),
                tags: a.tags.as_string(),
                pagecount: a.pagecount,
            })
            .collect();

        // Embed everything not yet cached (or whose title changed) — each `embed()` call is now an
        // IPC round trip to `lanrurugi-embed-worker` rather than in-process ONNX inference, so
        // there's no longer a `spawn_blocking` to bounce onto (the call is already async and
        // doesn't block this handler's own thread). The cache lock is NOT held across the `await`
        // (a `std::sync::MutexGuard` isn't `Send`, which would break the handler future) —
        // collect the missing ids under the lock, release it, await each embed call in turn, then
        // re-lock to insert. A failed individual embed (`.ok()`) is skipped rather than failing
        // the whole request — same degrade-gracefully behavior the pre-refactor `filter_map` had.
        let missing: Vec<(String, String)> = {
            let mut cache = self.vectors.lock().unwrap();
            // Deleted archives leave the cache here, the one place that sees the whole library.
            let live: std::collections::HashSet<&str> =
                candidates.iter().map(|c| c.id.as_str()).collect();
            cache.retain(|id, _| live.contains(id.as_str()));
            candidates
                .iter()
                .filter(|c| cache.get(&c.id).map(|(t, _)| t.as_str()) != Some(c.title.as_str()))
                .map(|c| (c.id.clone(), c.title.clone()))
                .collect()
        };
        if !missing.is_empty() {
            let mut embedded: Vec<(String, String, Arc<Vec<f32>>)> =
                Vec::with_capacity(missing.len());
            for (id, title) in &missing {
                if let Ok(v) = self.embedder.embed(title).await {
                    embedded.push((id.clone(), title.clone(), Arc::new(v)));
                }
            }
            let mut cache = self.vectors.lock().unwrap();
            for (id, title, vec) in embedded {
                cache.insert(id, (title, vec));
            }
        }
        let vectors_snapshot = {
            let cache = self.vectors.lock().unwrap();
            cache
                .iter()
                .map(|(id, (title, vec))| {
                    (
                        ArchiveMeta {
                            id: id.clone(),
                            title: title.clone(),
                            tags: String::new(),
                            pagecount: 0,
                        },
                        vec.clone(),
                    )
                })
                .collect::<Vec<_>>()
        };

        // Pure dot products, ranked on the blocking thread so the handler thread stays free.
        // Beyond the anchor itself, exclude every other member of the same Tankoubon (if the
        // caller resolved a Tankoubon down to its last volume as the anchor) — the reader has
        // already read all of them, so recommending a sibling volume back would just point at
        // something already finished instead of something new.
        let exclude_set: std::collections::HashSet<String> = exclude_ids
            .iter()
            .cloned()
            .chain([archive_id.to_string()])
            .collect();
        let current_vec = self
            .embedder
            .embed(&lanrurugi_recommend::recommend::normalize_title(
                &current_title,
            ))
            .await?;
        // Two-tier: the embedding order below is the pre-filter. Reading state is layered on
        // afterwards (`lanrurugi_recommend::reading`) so a finished work never reaches the prompt
        // and a same-series unread volume gets its boost even if embedding ranked it a few places
        // down. No truncation here — the boost can move an item into the top-N.
        let scored: Vec<(String, String, f32)> = tokio::task::spawn_blocking(move || {
            let mut scored: Vec<(String, String, f32)> = Vec::with_capacity(vectors_snapshot.len());
            for (meta, vec) in &vectors_snapshot {
                if exclude_set.contains(&meta.id) {
                    continue;
                }
                scored.push((
                    meta.id.clone(),
                    meta.title.clone(),
                    lanrurugi_recommend::embedding::cosine_similarity(&current_vec, vec),
                ));
            }
            scored
        })
        .await
        .map_err(|e| RecommendServiceError::Embedding(embed_err_from_join(e)))?;

        let current_tags = current.tags.as_string();
        let current_pagecount = current.pagecount;
        let anchor = ArchiveMeta {
            id: archive_id.to_string(),
            title: current_title.clone(),
            tags: current_tags,
            pagecount: current_pagecount,
        };
        let all_by_id: std::collections::HashMap<String, (String, u32, u32, u64)> = all
            .iter()
            .map(|a| {
                (
                    a.id.to_string(),
                    (
                        a.tags.as_string(),
                        a.pagecount,
                        a.lastreadpage,
                        a.lastreadtime,
                    ),
                )
            })
            .collect();
        let candidates: Vec<RankedCandidate> = scored
            .into_iter()
            .filter_map(|(id, title, similarity)| {
                let (tags, pagecount, last_read_page, last_read_time) = all_by_id.get(&id)?;
                Some(RankedCandidate {
                    meta: ArchiveMeta {
                        id,
                        title,
                        tags: tags.clone(),
                        pagecount: *pagecount,
                    },
                    state: ReadingState::new(*last_read_page, *pagecount, *last_read_time),
                    similarity,
                })
            })
            .collect();

        let prefilter_limit = limit.max(crate::recommend_llm::PREFILTER_COUNT);
        let outcome = rank(&anchor, &candidates, prefilter_limit);
        let result: Vec<Recommendation> = if outcome.fallback_used {
            tracing::debug!(
                archive_id,
                "every recommendation candidate is finished — returning the similarity top-3"
            );
            outcome.items
        } else {
            let ordered: Vec<RankedCandidate> = outcome
                .order
                .iter()
                .map(|&i| candidates[i].clone())
                .collect();
            match crate::recommend_llm::llm_rerank(
                state,
                archive_id,
                &anchor,
                reading_state(&current),
                &ordered,
                limit,
            )
            .await
            {
                Some(llm_ranked) => llm_ranked,
                None => outcome.items.into_iter().take(limit).collect(),
            }
        };

        // Fire-and-forget: this request paid the O(n) embed-everything cost because the cache
        // missed for `archive_id`. Precompute it now so the *next* request for this archive (or
        // one whose one-way backfill lands on it) hits the fast path instead. Not awaited — the
        // response above must not wait on this.
        {
            let state = state.clone();
            let archive_id = archive_id.to_string();
            let current_title = current_title.clone();
            tokio::spawn(async move {
                crate::recommend_precompute::precompute_one(&state, &archive_id, &current_title)
                    .await;
            });
        }

        Ok(result)
    }

    /// Cache-hit fast path: reads `archive_id`'s persisted Top-N list, hydrates each id into an
    /// [`ArchiveMeta`] via `archives.get()` (a `HashMap` keyed by id avoids the O(n) linear
    /// `.find()` the fallback path uses — irrelevant there since it already holds the full list in
    /// memory, but this path deliberately never loads the full list at all), re-scores against a
    /// freshly-embedded current title (cheap for ≤~few hundred cached ids — avoids serving a
    /// score that's gone stale relative to whatever the cache last computed it against), then
    /// runs the same LLM-rerank-with-fallback tail as the miss path. Returns `None` on any miss
    /// (no cached Top-N, cache read error, or every cached id having since been deleted) so the
    /// caller falls through to full recomputation — never an error, since a miss here is an
    /// expected, common state (fresh install, archive not yet precomputed).
    async fn recommendations_from_cache(
        &self,
        state: &AppState,
        archive_id: &str,
        current: &lanrurugi_core::entities::Archive,
        limit: usize,
        exclude_ids: &[String],
    ) -> Option<Vec<Recommendation>> {
        let cached_ids = state.recommend_cache.get_topn(archive_id).await.ok()??;
        if cached_ids.is_empty() {
            return None;
        }

        let exclude_set: std::collections::HashSet<String> = exclude_ids
            .iter()
            .cloned()
            .chain([archive_id.to_string()])
            .collect();

        let current_title = current.title.clone();
        let current_vec = self
            .embedder
            .embed(&lanrurugi_recommend::recommend::normalize_title(
                &current_title,
            ))
            .await
            .ok()?;

        // Hydrate each cached id into an ArchiveMeta + its persisted vector in one pass, skipping
        // any id that's since been deleted (a dangling reference `recommend_cache::delete_for`
        // deliberately leaves behind rather than scrubbing every other archive's Top-N on every
        // delete — see that method's own docs) or excluded (Tankoubon sibling).
        let prefilter_limit = limit.max(crate::recommend_llm::PREFILTER_COUNT);
        let mut candidates: Vec<RankedCandidate> = Vec::with_capacity(prefilter_limit);
        for id in cached_ids.iter().take(prefilter_limit * 2) {
            if exclude_set.contains(id) {
                continue;
            }
            let Some((_, vec)) = state.recommend_cache.get_vector(id).await.ok().flatten() else {
                continue;
            };
            let Some(meta) = state
                .repos
                .archives
                .get(&lanrurugi_core::ids::ArchiveId(id.clone()))
                .await
                .ok()
                .flatten()
            else {
                continue;
            };
            let state = reading_state(&meta);
            candidates.push(RankedCandidate {
                meta: ArchiveMeta {
                    id: id.clone(),
                    title: meta.title,
                    tags: meta.tags.as_string(),
                    pagecount: meta.pagecount,
                },
                state,
                similarity: lanrurugi_recommend::embedding::cosine_similarity(&current_vec, &vec),
            });
            if candidates.len() >= prefilter_limit {
                break;
            }
        }
        if candidates.is_empty() {
            return None;
        }
        let anchor = ArchiveMeta {
            id: archive_id.to_string(),
            title: current.title.clone(),
            tags: current.tags.as_string(),
            pagecount: current.pagecount,
        };
        let outcome = rank(&anchor, &candidates, prefilter_limit);
        if outcome.fallback_used {
            tracing::debug!(
                archive_id,
                "every cached candidate is finished — returning the similarity top-3"
            );
            return Some(outcome.items);
        }
        let ordered: Vec<RankedCandidate> = outcome
            .order
            .iter()
            .map(|&i| candidates[i].clone())
            .collect();
        let anchor_state = reading_state(current);
        match crate::recommend_llm::llm_rerank_cached(
            state,
            archive_id,
            anchor_state,
            &ordered,
            limit,
        )
        .await
        {
            Some(llm_ranked) => Some(llm_ranked),
            // The model call behind this runs 6–64 s, and the panel is already on screen by then:
            // answer with the reading-aware order now, and let the rerank land in the cache for
            // the next open (usually the background prefetch the reader fires on mount).
            None => {
                let state = state.clone();
                let archive_id = archive_id.to_string();
                tokio::spawn(async move {
                    crate::recommend_llm::llm_rerank(
                        &state,
                        &archive_id,
                        &anchor,
                        anchor_state,
                        &ordered,
                        limit,
                    )
                    .await;
                });
                Some(outcome.items.into_iter().take(limit).collect())
            }
        }
    }
}

fn reading_state(a: &lanrurugi_core::entities::Archive) -> ReadingState {
    ReadingState::new(a.lastreadpage, a.pagecount, a.lastreadtime)
}

fn embed_err_from_repo(e: impl std::fmt::Display) -> crate::embed_worker_client::EmbedWorkerError {
    crate::embed_worker_client::EmbedWorkerError::Worker(e.to_string())
}

fn embed_err_from_join(e: tokio::task::JoinError) -> crate::embed_worker_client::EmbedWorkerError {
    crate::embed_worker_client::EmbedWorkerError::Worker(format!("blocking task failed: {e}"))
}

pub fn router() -> Router<AppState> {
    Router::new().route("/reader/recommendations/{id}", get(get_recommendations))
}

#[derive(Debug, Deserialize, Default)]
pub struct RecommendationQuery {
    limit: Option<usize>,
}

async fn get_recommendations(
    State(state): State<AppState>,
    Path(id): Path<String>,
    Query(q): Query<RecommendationQuery>,
) -> Response {
    let limit = q.limit.unwrap_or(10).clamp(1, 20);

    // A Tankoubon has no title/tags of its own to embed — recommendations are computed against
    // its *last* member archive instead (the boundary overlay only ever opens after finishing
    // that last volume's last page, so "what's similar to the volume just finished" is exactly
    // the anchor a reader closing out a Tankoubon actually wants). The response still reports
    // back the original Tankoubon `id` (not the resolved archive id) so the frontend's cache key
    // and displayed "recommendations for X" stay keyed on what the reader was actually viewing.
    // Also exclude every other member of the same Tankoubon from the candidate pool — the
    // reader has already read all of them, so recommending a sibling volume back would just
    // point at something already finished instead of something new.
    let (anchor_id, mut exclude_ids) = if id.starts_with("TANK_") {
        match state
            .repos
            .groupings
            .get(&lanrurugi_core::ids::TankId(id.clone()))
            .await
        {
            Ok(Some(tank)) => match tank.archives.last() {
                Some(last) => (
                    last.to_string(),
                    tank.archives.iter().map(|a| a.to_string()).collect(),
                ),
                None => {
                    return error(
                        StatusCode::BAD_REQUEST,
                        "get_recommendations",
                        "Tankoubon has no member archives.",
                    )
                }
            },
            Ok(None) => return not_found("get_recommendations", format!("{id} does not exist.")),
            Err(e) => {
                return error(
                    StatusCode::INTERNAL_SERVER_ERROR,
                    "get_recommendations",
                    e.to_string(),
                )
            }
        }
    } else {
        (id.clone(), Vec::new())
    };
    // An archive whose ingest has not finished must not be suggested (spec 025); its id can
    // already sit in other archives' cached Top-N while an upload's second plugin pass runs.
    exclude_ids.extend(crate::visibility::pending_ids(&state).await);

    match state
        .recommender
        .recommendations(&state, &anchor_id, limit, &exclude_ids)
        .await
    {
        Ok(list) => {
            // Enrich each recommendation with the card-status fields the frontend's badge
            // overlays need (🆕 new / 👑 read / 📚 tankoubon) — `is_read` matches the
            // display-side rule elsewhere (`progress >= pagecount`), `isnew` is the raw stored
            // flag (the badge mode filter lives on the search path; here the Library-card
            // equivalent is just informational).
            let mut enriched = Vec::with_capacity(list.len());
            for r in &list {
                let meta = state
                    .repos
                    .archives
                    .get(&lanrurugi_core::ids::ArchiveId(r.id.clone()))
                    .await
                    .ok()
                    .flatten();
                enriched.push(json!({
                    "archive_id": r.id,
                    "title": r.title,
                    "score": r.score,
                    "isnew": meta.as_ref().map(|a| a.isnew).unwrap_or(false),
                    "is_read": meta.as_ref()
                        .map(|a| a.lastreadpage > 0 && a.lastreadpage >= a.pagecount)
                        .unwrap_or(false),
                    "is_tank": r.id.starts_with("TANK_"),
                    "extension": meta.as_ref().map(|a| a.extension()).unwrap_or_default(),
                }));
            }
            axum::Json(json!({ "archive_id": id, "recommendations": enriched })).into_response()
        }
        Err(RecommendServiceError::ModelNotReady) => {
            (axum::http::StatusCode::SERVICE_UNAVAILABLE, axum::Json(json!({
                "error": "model_not_ready",
                "message": "The recommendation model is still downloading or loading — try again shortly.",
            })))
            .into_response()
        }
        Err(RecommendServiceError::ArchiveNotFound(id)) => crate::common::not_found(
            "get_recommendations",
            format!("Archive {id} doesn't exist in the database!"),
        ),
        Err(e) => error(
            axum::http::StatusCode::INTERNAL_SERVER_ERROR,
            "get_recommendations",
            e.to_string(),
        ),
    }
}
