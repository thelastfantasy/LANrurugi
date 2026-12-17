//! Spec 036's benchmarks (SC-004, SC-005), run by `mise run bench-library` — ignored otherwise.
//! They use Redis DBs 10–12 of the scratch test instance and empty them before and after.
//!
//! SC-004 compares only what 036 changed in a grouped search: which rows the search starts from.
//! Before, that was `KEYS` of archives and Tankoubons, `SMEMBERS LRR_TANKGROUPED`, one
//! `ZRANGEBYSCORE` round trip per Tankoubon and an `SCARD`; now it is the same two `KEYS` and one
//! pipeline. Everything else a search does is unchanged, so the whole search is timed too, for scale.

use std::sync::Arc;
use std::time::{Duration, Instant};

use deadpool_redis::redis::AsyncCommands;
use deadpool_redis::Pool;
use lanrurugi_core::entities::{Archive, Grouping, TagList};
use lanrurugi_core::ids::{ArchiveId, TankId};
use lanrurugi_library::Library;
use lanrurugi_search::grouping::{
    archive_ids, scan_keys, TankView, ARCHIVE_KEY_GLOB, TANK_KEY_GLOB,
};
use lanrurugi_search::Equivalence;
use lanrurugi_storage::repository::{ArchiveRepository, GroupingRepository};

const OLD_SET: &str = "LRR_TANKGROUPED";

async fn pool(db: u8) -> Option<Pool> {
    let base = std::env::var("LANRURUGI_TEST_REDIS_URL").ok()?;
    let url = format!("{}/{db}", base.trim_end_matches('/'));
    lanrurugi_storage::test_support::test_pool_for_url(&url).await
}

async fn flush(pools: &[&Pool]) {
    for p in pools {
        let mut c = p.get().await.unwrap();
        let _: () = deadpool_redis::redis::cmd("FLUSHDB")
            .query_async(&mut *c)
            .await
            .unwrap();
    }
}

fn archive(n: usize) -> Archive {
    Archive {
        id: ArchiveId(format!("{n:040x}")),
        name: format!("Book {n}"),
        title: format!("Synthetic Book {n} Volume {}", n % 7),
        file: String::new(),
        tags: TagList::parse(&format!(
            "artist:artist{},parody:series{},female:tag{},language:japanese",
            n % 500,
            n % 120,
            n % 40
        )),
        summary: if n.is_multiple_of(3) {
            format!("A summary for book {n}")
        } else {
            String::new()
        },
        arcsize: 1,
        pagecount: 20,
        isnew: n.is_multiple_of(5),
        lastreadpage: 0,
        lastreadtime: 0,
        thumbhash: None,
        toc: vec![],
        stamp_ids: vec![],
        heal_failed_at: None,
        replaced_at: None,
        corrupted_pages: vec![],
        has_patch: false,
        has_duplicate_pages: false,
        title_locked: false,
        blake3: None,
        primary_source: None,
        progress_pages: None,
        furthest_page: 0,
        origin: None,
    }
}

fn tank(n: usize, members: Vec<ArchiveId>) -> Grouping {
    Grouping {
        tankid: TankId(format!("TANK_{:010}", 1_000_000 + n)),
        name: format!("Synthetic Tank {n}"),
        summary: String::new(),
        tags: String::new(),
        progress: 0,
        lastreadtime: None,
        archives: members,
        thumbnail_manual: false,
        thumbnail_source_archive: None,
        thumbnail_source_page: None,
        chapter_names: Default::default(),
        created_at: None,
        updated_at: None,
    }
}

/// `archives` records; the first `tanks * per_tank` of them folded into `tanks` Tankoubons.
async fn seed(archive_pool: &Pool, archives: usize, tanks: usize, per_tank: usize) {
    let repo = ArchiveRepository::new(archive_pool.clone());
    let groupings = GroupingRepository::new(archive_pool.clone());
    for n in 0..archives {
        repo.create_or_replace(&archive(n)).await.unwrap();
    }
    for t in 0..tanks {
        let members = (t * per_tank..(t + 1) * per_tank)
            .map(|n| archive(n).id)
            .collect();
        groupings
            .create_or_replace(&tank(t, members))
            .await
            .unwrap();
    }
}

fn median(mut v: Vec<Duration>) -> Duration {
    v.sort_unstable();
    v[v.len() / 2]
}

#[tokio::test]
#[ignore = "benchmark: mise run bench-library"]
async fn grouped_search_rows_old_set_against_computed() {
    let (Some(archive), Some(search), Some(config)) =
        (pool(10).await, pool(11).await, pool(12).await)
    else {
        eprintln!("skipping: LANRURUGI_TEST_REDIS_URL not set");
        return;
    };
    flush(&[&archive, &search, &config]).await;
    const ARCHIVES: usize = 10_000;
    const TANKS: usize = 300;
    const PER_TANK: usize = 5;
    seed(&archive, ARCHIVES, TANKS, PER_TANK).await;
    let library = Library::with_pools(
        archive.clone(),
        search.clone(),
        Arc::new(Equivalence::default()),
    );
    let report = library.reconcile().await.unwrap();
    eprintln!(
        "seeded {ARCHIVES} archives / {TANKS} tanks; indexes built by reconcile in {} ms",
        report.elapsed_ms
    );

    // The old set, as the writers kept it: unfolded archives plus every Tankoubon.
    {
        let mut a = archive.get().await.unwrap();
        let view = TankView::load(&mut a).await.unwrap();
        let rows: Vec<String> = view
            .rows(archive_ids(&mut a).await.unwrap())
            .into_iter()
            .collect();
        let mut s = search.get().await.unwrap();
        for chunk in rows.chunks(1000) {
            let _: () = s.sadd(OLD_SET, chunk).await.unwrap();
        }
    }

    const RUNS: usize = 200;
    let mut old = Vec::with_capacity(RUNS);
    let mut new = Vec::with_capacity(RUNS);
    for _ in 0..RUNS {
        // Before 036.
        let started = Instant::now();
        let mut a = archive.get().await.unwrap();
        let mut s = search.get().await.unwrap();
        let archives: Vec<String> = a.keys(ARCHIVE_KEY_GLOB).await.unwrap();
        let tanks: Vec<String> = a.keys(TANK_KEY_GLOB).await.unwrap();
        let grouped: Vec<String> = s.smembers(OLD_SET).await.unwrap();
        let mut folded = 0usize;
        for t in grouped.iter().filter(|id| id.starts_with("TANK_")) {
            let members: Vec<String> = a.zrangebyscore(t.as_str(), 1, "+inf").await.unwrap();
            folded += members.len();
        }
        let total: i64 = s.scard(OLD_SET).await.unwrap();
        std::hint::black_box((archives.len(), tanks.len(), folded, total));
        old.push(started.elapsed());

        // Since 036.
        let started = Instant::now();
        let mut a = archive.get().await.unwrap();
        let view = TankView::load(&mut a).await.unwrap();
        let archives = archive_ids(&mut a).await.unwrap();
        let total = view.rows(archives.iter().cloned()).len();
        std::hint::black_box((archives.len(), total));
        new.push(started.elapsed());
    }
    let (old, new) = (median(old), median(new));
    eprintln!(
        "grouped rows, median of {RUNS}: before {:.2} ms, now {:.2} ms ({:+.1} %)",
        old.as_secs_f64() * 1e3,
        new.as_secs_f64() * 1e3,
        (new.as_secs_f64() / old.as_secs_f64() - 1.0) * 100.0
    );

    // The whole default search (grouped, title order, no filter), for scale.
    let bookmarks = lanrurugi_storage::bookmarks::BookmarksRepository::new(config.clone());
    let eq = Equivalence::default();
    let params = lanrurugi_search::engine::SearchParams {
        groupby_tanks: true,
        ..Default::default()
    };
    let mut whole = Vec::with_capacity(50);
    let mut rows = 0;
    for _ in 0..50 {
        let started = Instant::now();
        let result = lanrurugi_search::engine::search(&archive, &search, &eq, &bookmarks, &params)
            .await
            .unwrap();
        whole.push(started.elapsed());
        rows = result.total;
    }
    eprintln!(
        "whole default search, median of 50: {:.2} ms ({rows} rows)",
        median(whole).as_secs_f64() * 1e3
    );
    assert_eq!(rows as usize, ARCHIVES - TANKS * PER_TANK + TANKS);
    flush(&[&archive, &search, &config]).await;
}

#[tokio::test]
#[ignore = "benchmark: mise run bench-library"]
async fn reconcile_on_a_hundred_thousand_archives() {
    let (Some(archive), Some(search)) = (pool(10).await, pool(11).await) else {
        eprintln!("skipping: LANRURUGI_TEST_REDIS_URL not set");
        return;
    };
    flush(&[&archive, &search]).await;
    const ARCHIVES: usize = 100_000;
    let started = Instant::now();
    seed(&archive, ARCHIVES, 2_000, 5).await;
    eprintln!(
        "seeded {ARCHIVES} archives in {:.1} s",
        started.elapsed().as_secs_f64()
    );
    let library = Library::with_pools(
        archive.clone(),
        search.clone(),
        Arc::new(Equivalence::default()),
    );

    // What a whole-library read costs at this size, on its own.
    {
        let mut a = archive.get().await.unwrap();
        let started = Instant::now();
        let keys: Result<Vec<String>, _> = a.keys(ARCHIVE_KEY_GLOB).await;
        eprintln!(
            "KEYS: {:?} in {} ms",
            keys.map(|k| k.len()),
            started.elapsed().as_millis()
        );
        let started = Instant::now();
        let all = ArchiveRepository::new(archive.clone()).list_all().await;
        eprintln!(
            "list_all: {:?} in {} ms",
            all.map(|v| v.len()),
            started.elapsed().as_millis()
        );
    }

    // From nothing: every index entry missing (what a fold-rule change looks like).
    let first = library.reconcile().await.unwrap();
    eprintln!(
        "reconcile from empty indexes: {:.1} s, {} records refreshed",
        first.elapsed_ms as f64 / 1e3,
        first.records_refreshed
    );

    // A search's walk over the archive keys: KEYS holds Redis for all of it, SCAN in steps.
    {
        let mut a = archive.get().await.unwrap();
        let mut keys = Vec::new();
        let mut scans = Vec::new();
        for _ in 0..20 {
            let started = Instant::now();
            let _: Vec<String> = a.keys(ARCHIVE_KEY_GLOB).await.unwrap();
            keys.push(started.elapsed());
            let started = Instant::now();
            let found = scan_keys(&mut a, ARCHIVE_KEY_GLOB).await.unwrap();
            scans.push(started.elapsed());
            assert_eq!(found.len(), ARCHIVES);
        }
        eprintln!(
            "archive key walk, median of 20: KEYS {:.1} ms (one blocking command), SCAN {:.1} ms",
            median(keys).as_secs_f64() * 1e3,
            median(scans).as_secs_f64() * 1e3
        );
    }

    // The default grouped search and `has:new`-style `newonly` at this size.
    {
        let config = pool(12).await.unwrap();
        flush(&[&config]).await;
        let bookmarks = lanrurugi_storage::bookmarks::BookmarksRepository::new(config.clone());
        let eq = Equivalence::default();
        for (label, params) in [
            (
                "default grouped search",
                lanrurugi_search::engine::SearchParams {
                    groupby_tanks: true,
                    ..Default::default()
                },
            ),
            (
                "grouped newonly search",
                lanrurugi_search::engine::SearchParams {
                    groupby_tanks: true,
                    newonly: true,
                    ..Default::default()
                },
            ),
        ] {
            // The first run fills the server's and the allocator's caches; it is shown, not counted.
            let mut runs = Vec::with_capacity(51);
            for _ in 0..51 {
                let started = Instant::now();
                lanrurugi_search::engine::search(&archive, &search, &eq, &bookmarks, &params)
                    .await
                    .unwrap();
                runs.push(started.elapsed());
            }
            let first = runs.remove(0);
            let mut slowest: Vec<(usize, Duration)> = runs.iter().copied().enumerate().collect();
            slowest.sort_unstable_by_key(|(_, d)| std::cmp::Reverse(*d));
            let mut sorted = runs.clone();
            sorted.sort_unstable();
            eprintln!(
                "{label}, 50 runs after a first of {:.0} ms: p50 {:.0} ms, p95 {:.0} ms, max {:.0} ms; slowest at runs {:?}",
                first.as_secs_f64() * 1e3,
                sorted[25].as_secs_f64() * 1e3,
                sorted[47].as_secs_f64() * 1e3,
                sorted[49].as_secs_f64() * 1e3,
                slowest.iter().take(3).map(|(i, _)| i + 1).collect::<Vec<_>>()
            );
        }
        flush(&[&config]).await;
    }
    // Steady state: everything already matches.
    let second = library.reconcile().await.unwrap();
    eprintln!(
        "reconcile when clean: {:.1} s (clean: {})",
        second.elapsed_ms as f64 / 1e3,
        second.is_clean()
    );
    assert!(second.is_clean(), "{second:?}");
    flush(&[&archive, &search]).await;
}
