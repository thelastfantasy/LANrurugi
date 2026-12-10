//! Writes the reader-recommendation engine's embedding vectors to
//! `lanrurugi_storage::recommend_cache` at catalogue/title-change time, so `recommend.rs`'s
//! request path only has to embed the anchor and run a cosine per library row over vectors it
//! already holds in memory (issue #70 — the inline ONNX-embed-everything path measured 3.13s/1k,
//! 18.06s/5k, 56.61s/20k archives cold, and didn't finish inside a 2-minute timeout at 100k).
//!
//! Two write paths:
//! - [`precompute_one`]: incremental, fired (not awaited) from the archive-ingest and title-change
//!   call sites — one embed and one Redis write, O(1).
//! - [`spawn_full_precompute_job`]: the first-time backfill for a pre-existing library, and the
//!   re-embed after a title-normalization rule change (the per-vector reuse check compares *raw*
//!   titles, which a rule change never alters, so `main.rs` purges the vectors and runs this).
//!
//! CPU is deliberately budgeted (`precompute_worker_budget`) rather than let the batch job consume
//! every core: this runs on the same process that's also serving live HTTP requests.
//! [`LoadThrottle`] additionally backs off in real time if the *actual* measured system load (not
//! just this job's own thread count) climbs, since the budget alone can't see load from other
//! processes on the host.

use std::time::Duration;

use crate::AppState;

/// The title-normalization rule revision the persisted vectors were embedded with — see
/// [`lanrurugi_recommend::title::RULE_REVISION`]. `main.rs` compares this against the value stored
/// in the cache's meta hash at startup and, on a mismatch, purges the vectors and forces a full
/// rebuild: the per-vector reuse checks compare *raw* titles, which a normalization-rule change
/// never alters, so without this a rule change would be silently inert against an existing
/// library.
pub const NORMALIZE_RULE_REVISION: u32 = lanrurugi_recommend::title::RULE_REVISION;

/// Thread budget for the CPU-bound parts of precompute work (cosine ranking over the whole
/// library, and the `Embedder::load` intra-op thread count set once at startup) — roughly 30% of
/// available cores, matching the user's own explicit hardware-proportional/dynamic-adjustment
/// requirement rather than a fixed worker count that would either starve a 4-core box or leave a
/// 32-core one mostly idle.
pub fn precompute_worker_budget() -> usize {
    (std::thread::available_parallelism()
        .map(|n| n.get())
        .unwrap_or(4)
        * 3
        / 10)
        .max(1)
}

/// Tracks system-wide CPU usage between batches of precompute work and returns how long to sleep
/// before the next batch — real-time backpressure on top of the fixed worker-count budget above,
/// since that budget alone has no visibility into load from *other* processes on the host (a
/// concurrent `mise run dev-rebuild`, another container, etc.). Not reused across job runs: a
/// fresh instance is cheap (`sysinfo::System::new_all()` is the expensive part, done once) and
/// avoids carrying stale readings from a previous, possibly very different, run.
pub struct LoadThrottle {
    /// `None` when this host's process table cannot be read at all (sysinfo 0.40's constructors
    /// are fallible); the throttle then simply never backs off.
    sys: Option<sysinfo::System>,
}

impl LoadThrottle {
    pub fn new() -> Self {
        Self {
            // sysinfo 0.40's constructors are fallible; an unreadable /proc is not a reason to
            // refuse to run the job, it just means this throttle has no load signal.
            sys: sysinfo::System::new_all().ok(),
        }
    }

    /// Measures current global CPU usage and returns the delay to sleep before the next batch.
    /// Must not be called more often than `sysinfo::MINIMUM_CPU_UPDATE_INTERVAL` apart — the
    /// batch loop this is used from (`spawn_full_precompute_job`, ~200 archives/batch) naturally
    /// spaces calls further apart than that once the library is more than a couple hundred
    /// archives, so no explicit rate-limiting is added here.
    pub fn sample_and_backoff(&mut self, batch_elapsed: Duration) -> Duration {
        let Some(sys) = self.sys.as_mut() else {
            return Duration::ZERO;
        };
        sys.refresh_cpu_usage();
        let cpu_pct = sys.global_cpu_usage();
        let delay = if cpu_pct > 80.0 {
            batch_elapsed * 3
        } else if cpu_pct > 50.0 {
            batch_elapsed
        } else {
            Duration::ZERO
        };
        tracing::debug!(
            cpu_pct,
            delay_ms = delay.as_millis(),
            "precompute load throttle sample"
        );
        delay
    }
}

impl Default for LoadThrottle {
    fn default() -> Self {
        Self::new()
    }
}

/// Embeds one archive's title and persists the vector — the whole incremental path now that no
/// per-archive similarity list is kept.
pub async fn precompute_one(state: &AppState, archive_id: &str, title: &str) {
    let normalized = lanrurugi_recommend::recommend::normalize_title(title);
    let vector = match state
        .recommender
        .embed_worker_client()
        .embed(&normalized)
        .await
    {
        Ok(v) => v,
        Err(e) => {
            tracing::debug!(archive_id, error = %e, "precompute_one: embedding failed");
            return;
        }
    };

    if let Err(e) = state
        .recommend_cache
        .put_vector(archive_id, title, &vector)
        .await
    {
        tracing::debug!(archive_id, error = %e, "precompute_one: failed to persist vector");
        return;
    }
    state
        .recommender
        .remember_vector(archive_id, title, &vector);
}

/// Embeds every archive whose persisted vector is missing or was embedded from a different title,
/// as a background [`lanrurugi_core::jobs`] job. Used for the first-time backfill and after a
/// title-normalization change. Resumable in the cheap sense: an archive already embedded with its
/// current title is skipped, so a restart mid-run just continues.
pub async fn spawn_full_precompute_job(state: &AppState, reason: &str) -> String {
    let jobs = state.jobs.clone();
    let job_id = jobs.create("recommend_precompute").await;
    let job_id_for_task = job_id.clone();
    let state = state.clone();
    let reason = reason.to_string();

    tokio::spawn(async move {
        jobs.mark_active(&job_id_for_task).await;
        tracing::info!(reason, "recommend_precompute: full rebuild starting");

        let embedder = state.recommender.embed_worker_client();
        let archives = match state.repos.archives.list_all().await {
            Ok(a) => a,
            Err(e) => {
                jobs.fail(&job_id_for_task, e.to_string()).await;
                return;
            }
        };

        let total = archives.len();
        if total == 0 {
            jobs.finish(
                &job_id_for_task,
                serde_json::json!({ "archives": 0, "embedded": 0 }),
            )
            .await;
            return;
        }

        // Batched so `LoadThrottle` can sample real system load and back off between batches.
        const BATCH_SIZE: usize = 200;
        let mut throttle = LoadThrottle::new();
        let mut embedded_count = 0usize;
        for chunk in archives.chunks(BATCH_SIZE) {
            let batch_start = std::time::Instant::now();
            let to_embed: Vec<(String, String)> = {
                let mut pending = Vec::new();
                for archive in chunk {
                    let id = archive.id.to_string();
                    let cached = state.recommend_cache.get_vector(&id).await.ok().flatten();
                    if cached.as_ref().map(|(t, _)| t.as_str()) != Some(archive.title.as_str()) {
                        pending.push((id, archive.title.clone()));
                    }
                }
                pending
            };

            // Sequential, not `rayon`-parallelized — `embed()` is one IPC round trip to
            // `lanrurugi-embed-worker` per title, and that worker runs one inference at a time, so
            // fanning these out would only add blocked-on-IPC threads.
            for (id, title) in &to_embed {
                let norm = lanrurugi_recommend::recommend::normalize_title(title);
                let Ok(vector) = embedder.embed(&norm).await else {
                    continue;
                };
                if let Err(e) = state.recommend_cache.put_vector(id, title, &vector).await {
                    tracing::warn!(archive_id = %id, error = %e, "recommend_precompute: failed to persist vector");
                    continue;
                }
                state.recommender.remember_vector(id, title, &vector);
                embedded_count += 1;
            }

            jobs.set_progress(
                &job_id_for_task,
                (embedded_count.max(1) as f32 / total as f32).min(1.0),
            )
            .await;

            let delay = throttle.sample_and_backoff(batch_start.elapsed());
            if delay > Duration::ZERO {
                tokio::time::sleep(delay).await;
            }
        }

        jobs.finish(
            &job_id_for_task,
            serde_json::json!({ "archives": total, "embedded": embedded_count }),
        )
        .await;
        tracing::info!(
            total,
            embedded = embedded_count,
            "recommend_precompute: full rebuild finished"
        );
    });

    job_id
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn worker_budget_is_always_at_least_one() {
        assert!(precompute_worker_budget() >= 1);
    }

    #[test]
    fn normalize_rule_revision_is_the_recommend_crate_constant() {
        assert_eq!(
            NORMALIZE_RULE_REVISION,
            lanrurugi_recommend::title::RULE_REVISION
        );
    }
}
