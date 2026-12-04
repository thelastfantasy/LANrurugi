//! Cross-system comparison harness (T086, research.md #11): drives a running legacy LANraragi
//! instance and the new `lanrurugi-server` binary against the same synthetic library copy on the
//! same hardware, measuring wall-clock time for two operations (FR-020), the same way on both:
//! `POST /api/shinobu/rescan` against an empty index, polled via `GET /api/archives` until every
//! archive is catalogued (**`full_library_scan_ingestion`**), then the same call a second time
//! against the populated library (**`duplicate_repair_reindex`**, the closest analog either side
//! has since 033 removed `rebuild-index`; expect its speedup near 1.0).

use std::time::{Duration, Instant};

use base64::engine::general_purpose::STANDARD as BASE64;
use base64::Engine;
use reqwest::Client;

use super::interactive_load::{self, InteractiveLoadResult};
use super::report::{
    BenchmarkReport, Hardware, LibraryScale, OperationKind, OperationResult, SystemResult,
};

#[derive(Debug, Clone)]
pub struct SystemEndpoint {
    pub base_url: String,
    pub api_key: Option<String>,
}

impl SystemEndpoint {
    fn authorize(&self, builder: reqwest::RequestBuilder) -> reqwest::RequestBuilder {
        match &self.api_key {
            Some(key) => builder.header("Authorization", format!("Bearer {}", BASE64.encode(key))),
            None => builder,
        }
    }

    fn url(&self, path: &str) -> String {
        format!("{}{path}", self.base_url.trim_end_matches('/'))
    }
}

#[derive(Debug, Clone)]
pub struct CompareConfig {
    pub legacy: SystemEndpoint,
    pub new: SystemEndpoint,
    pub archive_count: u64,
    pub total_size_bytes: u64,
    pub hardware_description: String,
    pub poll_interval: Duration,
    /// Per-operation ceiling; a run that exceeds this is treated as a failure rather than
    /// blocking forever on a stuck legacy/new instance.
    pub operation_timeout: Duration,
    /// A substring present in (most of) the synthetic library's titles, for the interactive-load
    /// sub-benchmark's "high match rate" search case (T088).
    pub title_needle: String,
    pub interactive_load_iterations: usize,
}

/// `POST /api/shinobu/rescan`, then polls `GET /api/archives` until every archive is catalogued.
/// Both systems serve both endpoints, so one measurement covers both sides.
async fn measure_rescan(
    client: &Client,
    endpoint: &SystemEndpoint,
    config: &CompareConfig,
) -> anyhow::Result<Duration> {
    let start = Instant::now();
    endpoint
        .authorize(client.post(endpoint.url("/api/shinobu/rescan")))
        .send()
        .await?
        .error_for_status()?;

    let deadline = Instant::now() + config.operation_timeout;
    loop {
        let archives: Vec<serde_json::Value> = endpoint
            .authorize(client.get(endpoint.url("/api/archives")))
            .send()
            .await?
            .error_for_status()?
            .json()
            .await?;
        if archives.len() as u64 >= config.archive_count {
            return Ok(start.elapsed());
        }
        if Instant::now() >= deadline {
            anyhow::bail!(
                "timed out after {:?} waiting for the rescan ({} of {} archives catalogued)",
                config.operation_timeout,
                archives.len(),
                config.archive_count
            );
        }
        tokio::time::sleep(config.poll_interval).await;
    }
}

pub async fn run_full_comparison(config: &CompareConfig) -> anyhow::Result<BenchmarkReport> {
    let client = lanrurugi_core::http_client::default_client();

    tracing::info!("Measuring legacy full_library_scan_ingestion (shinobu/rescan, pass 1)...");
    let legacy_full_scan = measure_rescan(&client, &config.legacy, config).await?;

    tracing::info!("Measuring new-system full_library_scan_ingestion (shinobu/rescan, pass 1)...");
    let new_full_scan = measure_rescan(&client, &config.new, config).await?;

    tracing::info!("Measuring legacy duplicate_repair_reindex analog (shinobu/rescan, pass 2)...");
    let legacy_reindex = measure_rescan(&client, &config.legacy, config).await?;

    tracing::info!(
        "Measuring new-system duplicate_repair_reindex analog (shinobu/rescan, pass 2)..."
    );
    let new_reindex = measure_rescan(&client, &config.new, config).await?;

    let interactive_load: Option<InteractiveLoadResult> = match interactive_load::run(
        &client,
        config.new.base_url.trim_end_matches('/'),
        &config.title_needle,
        config.interactive_load_iterations,
    )
    .await
    {
        Ok(result) => Some(result),
        Err(e) => {
            tracing::warn!(error = %e, "interactive-load sub-benchmark failed; report will omit it");
            None
        }
    };

    let operations = vec![
        OperationResult::new(
            OperationKind::FullLibraryScanIngestion,
            SystemResult::new(legacy_full_scan, config.archive_count),
            SystemResult::new(new_full_scan, config.archive_count),
        ),
        OperationResult::new(
            OperationKind::DuplicateRepairReindex,
            SystemResult::new(legacy_reindex, config.archive_count),
            SystemResult::new(new_reindex, config.archive_count),
        ),
    ];

    let generated_at = time::OffsetDateTime::now_utc()
        .format(&time::format_description::well_known::Rfc3339)
        .unwrap_or_default();

    Ok(BenchmarkReport {
        report_id: uuid::Uuid::new_v4().to_string(),
        generated_at,
        library_scale: LibraryScale {
            archive_count: config.archive_count,
            total_size_bytes: config.total_size_bytes,
        },
        hardware: Hardware {
            cpu_cores: std::thread::available_parallelism()
                .map(|n| n.get() as u32)
                .unwrap_or(1),
            description: config.hardware_description.clone(),
        },
        operations,
        interactive_load,
    })
}
