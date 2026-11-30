//! Size estimates for the server's long-lived in-memory structures, and the per-kind summary of
//! jobs' memory increases. Read with the memory breakdown, on request only.

use crate::resources::model::{JobKindMemory, StructureUsage};
use crate::AppState;

pub async fn collect(state: &AppState) -> Vec<StructureUsage> {
    let usage = |key: &str, (entries, bytes): (usize, usize), bounded: bool| StructureUsage {
        key: key.to_string(),
        entries: Some(entries as u64),
        bytes: Some(bytes as u64),
        bounded,
    };
    let mut structures = vec![
        usage("recommend_vectors", state.recommender.vector_usage(), false),
        usage(
            "plugin_http_cache",
            state.plugins.http_cache_usage().await,
            true,
        ),
        usage("job_results", state.jobs.result_usage().await, true),
        usage("book_info_cache", lanrurugi_book::info_cache_usage(), true),
        usage(
            "patch_hashes",
            lanrurugi_scanner::patch::target_hash_usage(),
            true,
        ),
        usage(
            "resource_history",
            crate::resources::watch::ResourceWatch::global().history_usage(),
            true,
        ),
    ];
    if let Some(bytes) = state.translation_runtime.loaded_usage() {
        structures.push(StructureUsage {
            key: "translation_runtime".to_string(),
            entries: None,
            bytes: Some(bytes),
            bounded: true,
        });
    }
    if let Some(bytes) = crate::geoip::loaded_bytes() {
        structures.push(StructureUsage {
            key: "geoip".to_string(),
            entries: None,
            bytes: Some(bytes),
            bounded: true,
        });
    }
    structures
}

pub fn job_kinds(state: &AppState) -> Vec<JobKindMemory> {
    state
        .jobs
        .memory_history()
        .into_iter()
        .filter_map(|(kind, records)| summarise(kind, &records))
        .collect()
}

fn summarise(
    kind: String,
    records: &[lanrurugi_core::jobs::JobMemoryRecord],
) -> Option<JobKindMemory> {
    let last = records.iter().map(|r| r.finished_at).max()?;
    let mut increases: Vec<u64> = records.iter().map(|r| r.increase_bytes).collect();
    increases.sort_unstable();
    Some(JobKindMemory {
        kind,
        runs: records.len() as u64,
        overlapped_runs: records.iter().filter(|r| r.overlapped).count() as u64,
        median_increase_bytes: increases[increases.len() / 2],
        max_increase_bytes: *increases.last()?,
        last_finished_at: last,
    })
}

#[cfg(test)]
mod tests {
    use super::*;
    use lanrurugi_core::jobs::JobMemoryRecord;

    #[test]
    fn a_kind_is_summarised_by_median_and_max() {
        let record = |finished_at, increase_bytes, overlapped| JobMemoryRecord {
            finished_at,
            increase_bytes,
            overlapped,
        };
        let summary = summarise(
            "scan".to_string(),
            &[
                record(1, 30, false),
                record(3, 10, true),
                record(2, 20, false),
            ],
        )
        .unwrap();
        assert_eq!(summary.runs, 3);
        assert_eq!(summary.overlapped_runs, 1);
        assert_eq!(summary.median_increase_bytes, 20);
        assert_eq!(summary.max_increase_bytes, 30);
        assert_eq!(summary.last_finished_at, 3);
        assert!(summarise("none".to_string(), &[]).is_none());
    }
}
