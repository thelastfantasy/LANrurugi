//! Local model usage and load state.
//!
//! Two different things are reported here, and conflating them would be misleading. `usage` is
//! today's per-feature call counters, which `lanrurugi_llm::usage::record` already writes to Redis
//! day hashes. `workers` are the helper processes most local models run in, read off the process
//! tree the snapshot already has. The one exception is translation's small text detector, which is
//! loaded into `lanrurugi-server` on first use and stays.

use std::collections::HashMap;
use std::sync::Mutex;
use std::time::{Duration, Instant};

use lanrurugi_llm::FeatureId;

use crate::resources::model::{ModelUsage, ModelWorker, ProcessEntry};
use crate::AppState;

/// Redis is queried at most this often; the counters move at the speed of model calls, not of the
/// sampler's 1 Hz tick.
const USAGE_CACHE_TTL: Duration = Duration::from_secs(5);

static USAGE_CACHE: Mutex<Option<(Instant, Vec<ModelUsage>)>> = Mutex::new(None);

pub const NOTE: &str = "Local models run in helper processes (lanrurugi-embed-worker, \
lanrurugi-gpu-worker) that start on demand and exit when idle; their memory is theirs, not part of \
server.rss_bytes. The exception is translation's text detector, loaded into the server on first use.";

/// Today's (UTC) per-feature usage, summed over whatever fields a call actually recorded. Failure
/// counters are folded into one `failures` number — the panel exists to show load, and
/// `GET /api/llm/usage` is where the per-kind breakdown lives.
pub async fn usage(state: &AppState) -> Vec<ModelUsage> {
    {
        let cache = USAGE_CACHE.lock().unwrap_or_else(|e| e.into_inner());
        if let Some((at, rows)) = cache.as_ref()
            && at.elapsed() < USAGE_CACHE_TTL
        {
            return rows.clone();
        }
    }

    let date = jiff::Timestamp::now().strftime("%Y-%m-%d").to_string();
    let mut pipe = deadpool_redis::redis::pipe();
    for feature in FeatureId::ALL {
        pipe.hgetall(lanrurugi_storage::keys::llm_usage_daily_key(
            feature.as_str(),
            &date,
        ));
    }
    let fetched: Result<Vec<HashMap<String, u64>>, String> = async {
        let mut conn = state.redis.config.get().await.map_err(|e| e.to_string())?;
        pipe.query_async(&mut conn).await.map_err(|e| e.to_string())
    }
    .await;

    let rows = match fetched {
        Ok(hashes) => FeatureId::ALL
            .iter()
            .zip(hashes)
            .filter_map(|(feature, fields)| row(feature, &fields))
            .collect::<Vec<_>>(),
        // A Redis hiccup must not hide the rest of the snapshot; an empty list reads as "no calls
        // recorded", which is also what a quiet day looks like.
        Err(_) => Vec::new(),
    };

    let mut cache = USAGE_CACHE.lock().unwrap_or_else(|e| e.into_inner());
    *cache = Some((Instant::now(), rows.clone()));
    rows
}

fn row(feature: &FeatureId, fields: &HashMap<String, u64>) -> Option<ModelUsage> {
    let requests = fields.get("requests").copied().unwrap_or(0);
    let local_cache_hits = fields.get("local_cache_hits").copied().unwrap_or(0);
    if requests == 0 && local_cache_hits == 0 {
        return None;
    }
    let failures = fields
        .iter()
        .filter(|(key, _)| key.starts_with("fail_"))
        .map(|(_, value)| *value)
        .sum();
    Some(ModelUsage {
        feature: feature.as_str().to_string(),
        requests,
        failures,
        elapsed_ms_total: fields.get("elapsed_ms").copied().unwrap_or(0),
        tokens_in: fields.get("prompt_tokens").copied().unwrap_or(0),
        tokens_out: fields.get("completion_tokens").copied().unwrap_or(0),
    })
}

/// The model helpers, by the 15-character `comm` the kernel keeps for their binaries.
const WORKERS: [(&str, &str, &[&str]); 2] = [
    ("embed", "lanrurugi-embed", &["embedding"]),
    ("gpu", "lanrurugi-gpu-w", &["ocr", "inpainting"]),
];

/// Each helper kind with whichever of its processes are in `tree` right now.
pub fn workers(tree: &[ProcessEntry]) -> Vec<ModelWorker> {
    WORKERS
        .iter()
        .map(|(worker, comm, models)| {
            let running: Vec<&ProcessEntry> = tree
                .iter()
                .filter(|entry| entry.comm.starts_with(comm))
                .collect();
            let rss_bytes = running
                .iter()
                .map(|entry| entry.rss_bytes)
                .sum::<Option<u64>>()
                .filter(|_| !running.is_empty());
            ModelWorker {
                worker: (*worker).to_string(),
                models: models.iter().map(|model| (*model).to_string()).collect(),
                pids: running.iter().map(|entry| entry.pid).collect(),
                rss_bytes,
            }
        })
        .collect()
}

#[cfg(test)]
mod tests {
    use super::*;

    fn fields(pairs: &[(&str, u64)]) -> HashMap<String, u64> {
        pairs
            .iter()
            .map(|(key, value)| ((*key).to_string(), *value))
            .collect()
    }

    #[test]
    fn a_feature_without_calls_is_omitted_rather_than_reported_as_zero() {
        assert!(row(&FeatureId::SUBFOLDER_TANKOUBON_NAMING, &fields(&[])).is_none());
        assert!(row(
            &FeatureId::SUBFOLDER_TANKOUBON_NAMING,
            &fields(&[("requests", 0), ("local_cache_hits", 0)])
        )
        .is_none());
    }

    #[test]
    fn a_feature_with_calls_reports_every_failure_kind_as_one_number() {
        let usage = row(
            &FeatureId::SUBFOLDER_TANKOUBON_NAMING,
            &fields(&[
                ("requests", 7),
                ("elapsed_ms", 1234),
                ("prompt_tokens", 100),
                ("completion_tokens", 20),
                ("fail_transient", 2),
                ("fail_timeout", 1),
            ]),
        )
        .expect("has calls");
        assert_eq!(usage.requests, 7);
        assert_eq!(usage.failures, 3);
        assert_eq!(usage.tokens_in, 100);
        assert_eq!(usage.tokens_out, 20);
        assert_eq!(usage.elapsed_ms_total, 1234);
    }

    #[test]
    fn a_cache_hit_only_row_still_appears() {
        let usage = row(
            &FeatureId::SUBFOLDER_TANKOUBON_NAMING,
            &fields(&[("local_cache_hits", 4)]),
        )
        .expect("cache hits are activity");
        assert_eq!(usage.requests, 0);
    }

    #[test]
    fn model_workers_are_found_by_their_process_name() {
        let entry = |pid, comm: &str, rss| ProcessEntry {
            pid,
            ppid: 1,
            depth: 1,
            comm: comm.to_string(),
            rss_bytes: Some(rss),
            cpu_percent: None,
            started_at: None,
        };
        let tree = [
            entry(1, "lanrurugi-serve", 100),
            entry(2, "lanrurugi-gpu-w", 30),
            entry(3, "lanrurugi-gpu-w", 20),
            entry(4, "deno", 10),
        ];
        let found = workers(&tree);
        assert_eq!(found[0].worker, "embed");
        assert!(found[0].pids.is_empty());
        assert_eq!(found[0].rss_bytes, None);
        assert_eq!(found[1].pids, vec![2, 3]);
        assert_eq!(found[1].rss_bytes, Some(50));
    }
}
