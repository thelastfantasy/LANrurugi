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
use std::sync::atomic::{AtomicBool, Ordering};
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

/// How wide a similarity pool the rerank step gets, from the `recommendprecision` setting
/// (`settings.rs`). The cosine ranking always covers the whole library; this is how many of its
/// top rows are hydrated (one `archives.get()` each) and handed to `reading::rank`.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum RecommendPrecision {
    Low,
    Medium,
    High,
}

impl RecommendPrecision {
    pub fn from_setting(s: &str) -> Self {
        match s {
            "high" => Self::High,
            "low" => Self::Low,
            _ => Self::Medium,
        }
    }

    pub fn as_setting(self) -> &'static str {
        match self {
            Self::Low => "low",
            Self::Medium => "medium",
            Self::High => "high",
        }
    }

    /// Never below [`crate::recommend_llm::PREFILTER_COUNT`]: `reading::rank` drops finished works
    /// and the LLM prompt only keeps `MAX_PROMPT_CANDIDATES`, so a pool shorter than the documented
    /// shortlist would silently starve it.
    pub fn candidate_pool(self) -> usize {
        let pool = match self {
            Self::Low => 150,
            Self::Medium => 300,
            Self::High => 600,
        };
        pool.max(crate::recommend_llm::PREFILTER_COUNT)
    }
}

pub(crate) async fn read_precision(state: &AppState) -> RecommendPrecision {
    use deadpool_redis::redis::AsyncCommands;
    let raw: Option<String> = match state.redis.config.get().await {
        Ok(mut conn) => conn
            .hget(lanrurugi_storage::keys::CONFIG_KEY, "recommendprecision")
            .await
            .ok()
            .flatten(),
        Err(_) => None,
    };
    RecommendPrecision::from_setting(raw.as_deref().unwrap_or("medium"))
}

/// `archive id → (title it was embedded from, vector)`.
type VectorCache = HashMap<String, (String, Arc<Vec<f32>>)>;

/// Process-lifetime recommender state. Cheap to clone (`Arc`-backed) and shared through
/// `AppState`.
pub struct RecommendService {
    embedder: EmbedWorkerClient,
    /// Every archive's persisted vector, keyed by id, with the title it was embedded from.
    vectors: Mutex<VectorCache>,
    /// Set once `vectors` has been filled from Redis; see `ensure_vectors_loaded`.
    loaded: AtomicBool,
    /// Serializes that one-time fill, so N requests arriving together read Redis once.
    load_lock: tokio::sync::Mutex<()>,
}

impl RecommendService {
    /// `models_dir` is threaded straight through to the worker at spawn time — see
    /// `EmbedWorkerClient::new`'s own doc comment.
    pub fn new(models_dir: std::path::PathBuf) -> Self {
        Self {
            embedder: EmbedWorkerClient::new(models_dir),
            vectors: Mutex::new(HashMap::new()),
            loaded: AtomicBool::new(false),
            load_lock: tokio::sync::Mutex::new(()),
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

    /// Reads every persisted vector into memory, once per process.
    ///
    /// Ranking needs the whole library's vectors anyway (a cosine per archive, not a lookup), and
    /// this is 18 MB at 12k archives — cheaper to hold than to fetch 12k keys per request. A
    /// failed load leaves `loaded` unset so the next request retries, and a partially loaded map
    /// still answers (only the archives whose vector is present can be recommended).
    async fn ensure_vectors_loaded(&self, state: &AppState) {
        if self.loaded.load(Ordering::Acquire) {
            return;
        }
        let _guard = self.load_lock.lock().await;
        if self.loaded.load(Ordering::Acquire) {
            return;
        }
        match state.recommend_cache.get_vectors_all().await {
            Ok(all) => {
                let count = all.len();
                {
                    let mut cache = self.vectors.lock().unwrap();
                    for (id, title, vector) in all {
                        cache.insert(id, (title, Arc::new(vector)));
                    }
                }
                self.loaded.store(true, Ordering::Release);
                tracing::info!(vectors = count, "recommendation vectors loaded");
            }
            Err(e) => tracing::warn!(error = %e, "failed to load recommendation vectors"),
        }
    }

    /// Puts a freshly written vector into the in-memory map, so the next recommendation sees it
    /// without waiting for a restart or a re-read of Redis.
    pub(crate) fn remember_vector(&self, archive_id: &str, title: &str, vector: &[f32]) {
        let mut cache = self.vectors.lock().unwrap();
        cache.insert(
            archive_id.to_string(),
            (title.to_string(), Arc::new(vector.to_vec())),
        );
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

    /// Ranks the whole library by embedding similarity to `archive_id`'s title.
    ///
    /// The vectors are the only persisted cache (`lanrurugi_storage::recommend_cache`, written by
    /// `recommend_precompute.rs` at catalogue/title-change time); the ranking itself is one
    /// embedding of the anchor plus a cosine per library row in `spawn_blocking`. A per-archive
    /// Top-N list used to sit in front of this, but the request re-scored it against a freshly
    /// embedded title anyway — so it bought nothing while being Redis's largest table.
    ///
    /// Before the first-time backfill has finished (a fresh install, or right after a
    /// title-normalization change purged the vectors) only the archives already embedded are
    /// candidates — the panel fills in as the background job progresses.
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
        self.ensure_vectors_loaded(state).await;

        let current_title = current.title.clone();
        let current_vec = Arc::new(
            self.embedder
                .embed(&lanrurugi_recommend::recommend::normalize_title(
                    &current_title,
                ))
                .await?,
        );

        // This request just paid to embed the anchor; keep its row current instead of leaving a
        // stale title in the vector table (the ingest/title-change hooks normally do this, but
        // they can lag or have failed).
        let stale = {
            let cache = self.vectors.lock().unwrap();
            cache
                .get(archive_id)
                .map(|(title, _)| title.as_str() != current_title.as_str())
                .unwrap_or(true)
        };
        if stale {
            if let Err(e) = state
                .recommend_cache
                .put_vector(archive_id, &current_title, current_vec.as_slice())
                .await
            {
                tracing::debug!(archive_id, error = %e, "failed to persist the anchor's vector");
            }
            self.remember_vector(archive_id, &current_title, current_vec.as_slice());
        }

        // Beyond the anchor itself, exclude every other member of the same Tankoubon (if the
        // caller resolved a Tankoubon down to its last volume as the anchor) — the reader has
        // already read all of them, so recommending a sibling volume back would just point at
        // something already finished instead of something new.
        let exclude_set: std::collections::HashSet<String> = exclude_ids
            .iter()
            .cloned()
            .chain([archive_id.to_string()])
            .collect();
        let snapshot: Vec<(String, Arc<Vec<f32>>)> = {
            let cache = self.vectors.lock().unwrap();
            cache
                .iter()
                .filter(|(id, _)| !exclude_set.contains(*id))
                .map(|(id, (_, vector))| (id.clone(), vector.clone()))
                .collect()
        };
        if snapshot.is_empty() {
            return Ok(Vec::new());
        }

        let prefilter_limit = limit.max(crate::recommend_llm::PREFILTER_COUNT);
        // Hydrating each candidate's metadata is the expensive half of this request, so only a
        // pool sized by the user's precision setting is fetched; `reading::rank` then drops
        // finished works and the LLM prompt keeps at most `MAX_PROMPT_CANDIDATES`.
        let pool = read_precision(state)
            .await
            .candidate_pool()
            .max(prefilter_limit);
        let current_vec_for_scoring = current_vec.clone();
        let scored: Vec<(String, f32)> = tokio::task::spawn_blocking(move || {
            let mut scored: Vec<(String, f32)> = snapshot
                .iter()
                .map(|(id, vector)| {
                    (
                        id.clone(),
                        lanrurugi_recommend::embedding::cosine_similarity(
                            &current_vec_for_scoring,
                            vector,
                        ),
                    )
                })
                .collect();
            scored.sort_by(|a, b| b.1.partial_cmp(&a.1).unwrap_or(std::cmp::Ordering::Equal));
            scored.truncate(pool);
            scored
        })
        .await
        .map_err(|e| RecommendServiceError::Embedding(embed_err_from_join(e)))?;

        let mut candidates: Vec<RankedCandidate> = Vec::with_capacity(scored.len());
        for (id, similarity) in scored {
            let Some(archive) = state
                .repos
                .archives
                .get(&lanrurugi_core::ids::ArchiveId(id.clone()))
                .await
                .map_err(|e| RecommendServiceError::Embedding(embed_err_from_repo(e)))?
            else {
                // Deleted since it was embedded.
                continue;
            };
            candidates.push(RankedCandidate {
                meta: ArchiveMeta {
                    id,
                    title: archive.title.clone(),
                    tags: archive.tags.as_string(),
                    pagecount: archive.pagecount,
                },
                state: reading_state(&archive),
                similarity,
            });
        }
        if candidates.is_empty() {
            return Ok(Vec::new());
        }

        let anchor = ArchiveMeta {
            id: archive_id.to_string(),
            title: current_title,
            tags: current.tags.as_string(),
            pagecount: current.pagecount,
        };
        let outcome = rank(&anchor, &candidates, prefilter_limit);
        if outcome.fallback_used {
            tracing::debug!(
                archive_id,
                "every recommendation candidate is finished — returning the similarity top-3"
            );
            return Ok(outcome.items);
        }
        let ordered: Vec<RankedCandidate> = outcome
            .order
            .iter()
            .map(|&i| candidates[i].clone())
            .collect();
        let anchor_state = reading_state(&current);
        match crate::recommend_llm::llm_rerank_cached(
            state,
            archive_id,
            anchor_state,
            &ordered,
            limit,
        )
        .await
        {
            Some(llm_ranked) => Ok(llm_ranked),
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
                Ok(outcome.items.into_iter().take(limit).collect())
            }
        }
    }
}

fn reading_state(a: &lanrurugi_core::entities::Archive) -> ReadingState {
    ReadingState::new(a.furthest(), a.pagecount, a.lastreadtime)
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
                        .map(|a| a.furthest() > 0 && a.furthest() >= a.pagecount)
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
