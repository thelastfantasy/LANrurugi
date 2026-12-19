//! Rehearses a release's start-up work on a copy of a real deployment's Redis (docs/dev/release.md):
//! the conversions `serve` runs before taking requests, in the same order, then the library check,
//! then all of it a second time to show it is a no-op once done. Prints what each step did and how
//! long it took. Writes to the Redis it is given — a copy, never a live instance.
//!
//!   mise run upgrade-replay -- <redis url> <scratch library dir>
//!
//! The pre-upgrade backup copies Redis's RDB from Redis's own `dir`, so that directory must be
//! visible at the same path here (see the task).

use std::path::PathBuf;
use std::sync::Arc;
use std::time::Instant;

use deadpool_redis::redis::AsyncCommands;
use lanrurugi_server::pre_upgrade::PreUpgradeBackup;
use lanrurugi_server::{upgrade_033, upgrade_036, upgrade_toc_array, upgrade_toc_codes};
use lanrurugi_storage::redis::RedisDbs;

#[path = "../tests/common/mod.rs"]
mod common;

#[tokio::main]
async fn main() -> anyhow::Result<()> {
    tracing_subscriber::fmt()
        .with_max_level(tracing::Level::INFO)
        .init();
    let mut args = std::env::args().skip(1);
    let url = args
        .next()
        .expect("usage: upgrade_replay <redis url> <scratch library dir>");
    let library: PathBuf = args
        .next()
        .expect("usage: upgrade_replay <redis url> <scratch library dir>")
        .into();
    std::fs::create_dir_all(&library)?;
    let redis = RedisDbs::connect(&url)?;

    for round in 1..=2 {
        println!("== round {round}");
        let backup = PreUpgradeBackup::new(&redis, &library);
        let recommend =
            lanrurugi_storage::recommend_cache::RecommendCacheRepository::new(redis.config.clone());
        step(
            "drop recommendation Top-N lists",
            recommend.drop_topn_lists(),
        )
        .await?;
        step("033", upgrade_033::run(&redis, &library, &backup)).await?;
        step("ToC array", upgrade_toc_array::run(&redis, &backup)).await?;
        step("chapter codes", upgrade_toc_codes::run(&redis, &backup)).await?;
        step("036", upgrade_036::run(&redis, &backup)).await?;
        let lifecycle = lanrurugi_library::Library::new(
            &redis,
            Arc::new(lanrurugi_search::Equivalence::default()),
        );
        step("library check", lifecycle.reconcile()).await?;
        // `serve` runs these two in this order on one task: the backfill reads the scanner records
        // the cleanup deletes, so the cleanup runs only once the backfill has completed.
        let started = Instant::now();
        let backfilled = lanrurugi_api::origin::backfill_once(common::state_for(&redis)).await;
        println!(
            "origin backfill: {:.1}s completed={backfilled}",
            started.elapsed().as_secs_f64()
        );
        anyhow::ensure!(backfilled, "origin backfill did not complete");
        let started = Instant::now();
        let backfilled = lanrurugi_api::successors::backfill_once(common::state_for(&redis)).await;
        println!(
            "archive successors backfill: {:.1}s completed={backfilled}",
            started.elapsed().as_secs_f64()
        );
        anyhow::ensure!(backfilled, "archive successors backfill did not complete");
        let activity = lanrurugi_storage::activity::ActivityRepository::new(redis.config.clone());
        step(
            "drop scanner activity noise",
            activity.drop_scanner_ingest_noise(),
        )
        .await?;
    }

    println!("== after");
    let mut config = redis.config.get().await?;
    for marker in [
        upgrade_033::MARKER_KEY,
        upgrade_toc_array::MARKER_KEY,
        upgrade_toc_codes::MARKER_KEY,
        lanrurugi_storage::keys::ORIGIN_BACKFILL_MARKER_KEY,
    ] {
        let set: bool = config.exists(marker).await?;
        println!("{marker}: {set}");
    }
    let archives = lanrurugi_storage::repository::ArchiveRepository::new(redis.archive.clone());
    let legacy = archives
        .stored_tocs()
        .await?
        .values()
        .filter(|raw| lanrurugi_storage::repository::legacy_toc(raw))
        .count();
    println!("archives still holding the object ToC: {legacy}");
    let mut search = redis.search.get().await?;
    let old_set: bool = search
        .exists(lanrurugi_search::keys::LEGACY_TANKGROUPED_KEY)
        .await?;
    println!("LRR_TANKGROUPED still present: {old_set}");
    for entry in std::fs::read_dir(lanrurugi_storage::paths::snapshot_dir(&library))? {
        let entry = entry?;
        println!(
            "backup file: {} ({} bytes)",
            entry.file_name().to_string_lossy(),
            entry.metadata()?.len()
        );
    }
    Ok(())
}

async fn step<T: std::fmt::Debug, E: std::fmt::Display>(
    name: &str,
    work: impl std::future::Future<Output = Result<T, E>>,
) -> anyhow::Result<()> {
    let started = Instant::now();
    let result = work.await.map_err(|e| anyhow::anyhow!("{name}: {e}"))?;
    let shown = format!("{result:?}");
    let shown = if shown.len() > 400 {
        format!("{}…", &shown[..shown.floor_char_boundary(400)])
    } else {
        shown
    };
    println!("{name}: {:.1}s {shown}", started.elapsed().as_secs_f64());
    Ok(())
}
