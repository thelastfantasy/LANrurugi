//! The 033 start-up upgrade (constitution 2.0.0, Principle I): what an existing library still holds
//! in LANraragi's shapes is converted once, after a full snapshot, before the server takes
//! requests; the runtime reads only this version's shapes afterwards.
//!
//! Detection is read-only. Only when something needs changing is the `pre-upgrade` snapshot
//! written, and nothing is changed if that fails. Every step is idempotent, so an interrupted run
//! is finished by the next start. [`MARKER_KEY`] records completion, after which a start costs one
//! `EXISTS` and no file is read again.

use std::path::Path;
use std::sync::Arc;
use std::time::Instant;

use anyhow::Context;
use deadpool_redis::redis::AsyncCommands;
use lanrurugi_core::ids::ArchiveId;
use lanrurugi_search::Equivalence;
use lanrurugi_storage::bookmarks::BookmarksRepository;
use lanrurugi_storage::rebuild::{rekey_one, RekeyRefs, Rekeyed};
use lanrurugi_storage::recycle::RecycleRepository;
use lanrurugi_storage::redis::RedisDbs;
use lanrurugi_storage::repository::{
    unreadable_tags, ArchiveRepository, CategoryRepository, GroupingRepository, StampRepository,
};
use serde::Serialize;

/// Config DB: set (to the completion time) once the upgrade has run to the end.
pub const MARKER_KEY: &str = "LANRURUGI_UPGRADE_033";
/// Archive DB: the pre-object design's record of plugin-added tags; tags it does not name were
/// typed by a person.
const AUTO_TAGS_KEY: &str = "LANRURUGI_AUTO_TAGS";
/// Config-DB keys that exist only for LANraragi or for rolling back to a pre-031 build.
const CONFIG_KEYS: &[&str] = &[
    "LRR_DUPLICATE_GROUPS",
    "LANRURUGI_BOOKMARKS_BACKUP_031",
    "LANRURUGI_BOOKMARK_NAMES_BACKUP_031",
];

#[derive(Debug, Default, Serialize)]
pub struct UpgradeReport {
    /// The `pre-upgrade` snapshot's file name; absent when nothing needed converting.
    pub snapshot: Option<String>,
    pub tags_converted: usize,
    /// Stored tag values the current rules merged or dropped (a second `date_added`, empties).
    pub tags_rules_applied: usize,
    pub recycle_entries_converted: usize,
    pub bookmarks_converted: usize,
    pub bookmark_names_folded: usize,
    pub bookmarks_unreadable: usize,
    pub ids_checked: usize,
    pub ids_rekeyed: Vec<(String, String)>,
    /// LANraragi-ID records whose new ID another record already has: left as they are.
    pub ids_taken: Vec<(String, String)>,
    pub files_unreadable: Vec<String>,
    pub keys_deleted: Vec<String>,
    pub elapsed_ms: u128,
}

impl UpgradeReport {
    fn changed_anything(&self) -> bool {
        self.snapshot.is_some()
    }
}

/// What the read-only pass found.
struct Pending {
    comma_tags: Vec<ArchiveId>,
    recycle: bool,
    bookmarks: bool,
    config_keys: Vec<&'static str>,
    auto_tags: bool,
    /// (old, new) for records still under LANraragi's ID.
    legacy_ids: Vec<(ArchiveId, ArchiveId)>,
    ids_checked: usize,
    files_unreadable: Vec<String>,
}

impl Pending {
    fn is_empty(&self) -> bool {
        self.comma_tags.is_empty()
            && !self.recycle
            && !self.bookmarks
            && self.config_keys.is_empty()
            && !self.auto_tags
            && self.legacy_ids.is_empty()
    }
}

/// Writes the `pre-upgrade` snapshot and returns its file name.
pub type Snapshot<'a> =
    Box<dyn FnOnce() -> futures::future::BoxFuture<'a, Result<String, String>> + Send + 'a>;

/// Runs the upgrade if it has not run yet. `None` when it had already completed earlier.
pub async fn run(
    redis: &RedisDbs,
    archive_dir: &Path,
    equivalence: &Equivalence,
) -> anyhow::Result<Option<UpgradeReport>> {
    let snapshot: Snapshot<'_> = Box::new(move || {
        Box::pin(async move {
            lanrurugi_api::snapshots::take_full_backup_in(
                redis,
                archive_dir,
                "pre-upgrade",
                Arc::new(lanrurugi_api::snapshots::NoProgress),
            )
            .await
            .map(|entry| entry.name)
        })
    });
    run_with(redis, archive_dir, equivalence, snapshot).await
}

/// [`run`] with the snapshot step supplied by the caller.
pub async fn run_with(
    redis: &RedisDbs,
    archive_dir: &Path,
    equivalence: &Equivalence,
    snapshot: Snapshot<'_>,
) -> anyhow::Result<Option<UpgradeReport>> {
    let mut config = redis.config.get().await?;
    let done: bool = config.exists(MARKER_KEY).await?;
    if done {
        return Ok(None);
    }
    drop(config);
    let started = Instant::now();
    tracing::info!("033 upgrade: checking the library for LANraragi-era data");

    let archives = ArchiveRepository::new(redis.archive.clone());
    let recycle = RecycleRepository::new(redis.archive.clone());
    let bookmarks = BookmarksRepository::new(redis.config.clone());
    let pending = detect(redis, &archives, &recycle, &bookmarks).await?;

    let mut report = UpgradeReport {
        ids_checked: pending.ids_checked,
        files_unreadable: pending.files_unreadable.clone(),
        ..Default::default()
    };
    if !pending.is_empty() {
        let snapshot = snapshot()
            .await
            .map_err(anyhow::Error::msg)
            .context("033 upgrade: the pre-upgrade snapshot failed, so nothing was converted")?;
        tracing::info!(%snapshot, "033 upgrade: pre-upgrade snapshot written");
        report.snapshot = Some(snapshot);
        convert(
            redis,
            archive_dir,
            equivalence,
            &archives,
            &recycle,
            &bookmarks,
            &pending,
            &mut report,
        )
        .await?;
    }

    let mut config = redis.config.get().await?;
    let _: () = config
        .set(MARKER_KEY, jiff::Timestamp::now().to_string())
        .await?;
    report.elapsed_ms = started.elapsed().as_millis();
    if report.changed_anything() {
        tracing::info!(report = %serde_json::to_string(&report).unwrap_or_default(), "033 upgrade: done");
    } else {
        tracing::info!(
            ids_checked = report.ids_checked,
            elapsed_ms = report.elapsed_ms,
            "033 upgrade: nothing to convert"
        );
    }
    if !report.files_unreadable.is_empty() {
        tracing::warn!(
            count = report.files_unreadable.len(),
            "033 upgrade: some archive files could not be read; their IDs were left unchecked"
        );
    }
    Ok(Some(report))
}

async fn detect(
    redis: &RedisDbs,
    archives: &ArchiveRepository,
    recycle: &RecycleRepository,
    bookmarks: &BookmarksRepository,
) -> anyhow::Result<Pending> {
    let comma_tags: Vec<ArchiveId> = archives
        .stored_tags()
        .await?
        .into_iter()
        .filter(|(_, raw)| unreadable_tags(raw))
        .map(|(id, _)| ArchiveId(id))
        .collect();
    let recycle_pending = recycle
        .list()
        .await?
        .iter()
        .any(|entry| unreadable_tags(&entry.snapshot.tags));
    let bookmarks_pending = bookmarks.has_pre031().await?;
    let mut config = redis.config.get().await?;
    let mut config_keys = Vec::new();
    for key in CONFIG_KEYS {
        let exists: bool = config.exists(*key).await?;
        if exists {
            config_keys.push(*key);
        }
    }
    let mut archive_conn = redis.archive.get().await?;
    let auto_tags: bool = archive_conn.exists(AUTO_TAGS_KEY).await?;

    // LANraragi's ID is SHA-1 of the first 512000 bytes; ours appends the file size. Telling them
    // apart needs the file, so each one is read once — on the capped shared pool.
    let files = archives.stored_files().await?;
    let ids_checked = files.len();
    tracing::info!(
        archives = ids_checked,
        "033 upgrade: checking archive IDs against their files"
    );
    let paths: Vec<String> = files.iter().map(|(_, file)| file.clone()).collect();
    let computed = lanrurugi_core::concurrency::parallel_map(paths, |file| {
        lanrurugi_storage::id::size_aware_id(Path::new(&file)).ok()
    })
    .await?;
    let mut legacy_ids = Vec::new();
    let mut files_unreadable = Vec::new();
    for ((id, _), new) in files.into_iter().zip(computed) {
        match new {
            None => files_unreadable.push(id.to_string()),
            Some(new) if new != id.as_str() => legacy_ids.push((id, ArchiveId(new))),
            Some(_) => {}
        }
    }
    Ok(Pending {
        comma_tags,
        recycle: recycle_pending,
        bookmarks: bookmarks_pending,
        config_keys,
        auto_tags,
        legacy_ids,
        ids_checked,
        files_unreadable,
    })
}

#[allow(clippy::too_many_arguments)]
async fn convert(
    redis: &RedisDbs,
    archive_dir: &Path,
    equivalence: &Equivalence,
    archives: &ArchiveRepository,
    recycle: &RecycleRepository,
    bookmarks: &BookmarksRepository,
    pending: &Pending,
    report: &mut UpgradeReport,
) -> anyhow::Result<()> {
    // Bookmarks first: their names Hash is read by nothing else.
    if pending.bookmarks {
        let done = bookmarks.convert_pre031().await?;
        report.bookmarks_converted = done.converted;
        report.bookmark_names_folded = done.names_folded;
        report.bookmarks_unreadable = done.unreadable;
        if done.names_folded > 0 {
            report
                .keys_deleted
                .push("LANRURUGI_BOOKMARK_NAMES".to_string());
        }
    }

    let mut archive_conn = redis.archive.get().await?;
    let auto: std::collections::HashMap<String, String> = if pending.auto_tags {
        archive_conn.hgetall(AUTO_TAGS_KEY).await?
    } else {
        Default::default()
    };
    for (n, id) in pending.comma_tags.iter().enumerate() {
        if let Some(merged) = archives
            .convert_comma_tags(id, auto.get(id.as_str()).map(String::as_str))
            .await?
        {
            report.tags_converted += 1;
            report.tags_rules_applied += merged;
        }
        if (n + 1) % 2000 == 0 {
            tracing::info!(
                done = n + 1,
                total = pending.comma_tags.len(),
                "033 upgrade: converting tags"
            );
        }
    }
    if pending.auto_tags {
        let _: () = archive_conn.del(AUTO_TAGS_KEY).await?;
        report.keys_deleted.push(AUTO_TAGS_KEY.to_string());
    }
    if pending.recycle {
        report.recycle_entries_converted = recycle.convert_comma_tags(archive_dir).await?;
    }

    if !pending.legacy_ids.is_empty() {
        let categories = CategoryRepository::new(redis.archive.clone());
        let groupings = GroupingRepository::new(redis.archive.clone());
        let stamps = StampRepository::new(redis.archive.clone());
        let refs = RekeyRefs {
            archives,
            categories: &categories,
            groupings: &groupings,
            stamps: &stamps,
            bookmarks,
        };
        for (old, new) in &pending.legacy_ids {
            let stamp_ids = archives
                .get(old)
                .await?
                .map(|archive| archive.stamp_ids)
                .unwrap_or_default();
            match rekey_one(&refs, old, new, &stamp_ids).await? {
                Rekeyed::Done => report.ids_rekeyed.push((old.to_string(), new.to_string())),
                Rekeyed::Taken => report.ids_taken.push((old.to_string(), new.to_string())),
                Rekeyed::Gone => {}
            }
        }
        if !report.ids_rekeyed.is_empty() {
            lanrurugi_search::indexer::rebuild_folded_indexes(
                archives,
                &groupings,
                &redis.search,
                equivalence,
            )
            .await?;
        }
    }

    let mut config = redis.config.get().await?;
    for key in &pending.config_keys {
        let _: () = config.del(*key).await?;
        report.keys_deleted.push((*key).to_string());
    }
    Ok(())
}

#[cfg(test)]
mod tests {
    use std::io::Write;
    use std::sync::atomic::{AtomicUsize, Ordering};

    use deadpool_redis::{Config, Pool, Runtime};
    use lanrurugi_storage::redis::ScannerPools;

    use super::*;

    /// Databases no other test in the workspace uses (the upgrade scans whole databases): each
    /// test gets three from `base` (archive, config, search).
    async fn test_dbs(base: u8) -> Option<RedisDbs> {
        let (archive_db, config_db, search_db) = (base, base + 1, base + 2);
        let url = std::env::var("LANRURUGI_TEST_REDIS_URL").ok()?;
        let pool = |db: u8| -> Pool {
            Config::from_url(format!("{}/{db}", url.trim_end_matches('/')))
                .create_pool(Some(Runtime::Tokio1))
                .unwrap()
        };
        for db in [archive_db, config_db, search_db] {
            let mut conn = pool(db).get().await.ok()?;
            let _: () = deadpool_redis::redis::cmd("FLUSHDB")
                .query_async(&mut conn)
                .await
                .ok()?;
        }
        Some(RedisDbs {
            archive: pool(archive_db),
            minion: pool(archive_db),
            config: pool(config_db),
            search: pool(search_db),
            metrics: pool(config_db),
            scanner: ScannerPools {
                archive: pool(archive_db),
                config: pool(config_db),
                search: pool(search_db),
            },
        })
    }

    fn archive_file(dir: &Path, name: &str, body: &[u8]) -> std::path::PathBuf {
        let path = dir.join(name);
        std::fs::File::create(&path)
            .unwrap()
            .write_all(body)
            .unwrap();
        path
    }

    fn counting_snapshot(calls: &AtomicUsize) -> Snapshot<'_> {
        Box::new(move || {
            Box::pin(async move {
                calls.fetch_add(1, Ordering::SeqCst);
                Ok("snapshot-test-pre-upgrade.rdb".to_string())
            })
        })
    }

    #[tokio::test]
    async fn converts_once_and_keeps_every_value() {
        let Some(redis) = test_dbs(56).await else {
            eprintln!("skipping: LANRURUGI_TEST_REDIS_URL not set");
            return;
        };
        let dir = tempfile::tempdir().unwrap();
        let eq = Equivalence::default();
        let mut archive = redis.archive.get().await.unwrap();
        let mut config = redis.config.get().await.unwrap();

        // A record keyed correctly, tags still LANraragi's comma string with two `date_added`.
        let a = archive_file(dir.path(), "a.zip", b"first archive");
        let a_id = lanrurugi_storage::id::size_aware_id(&a).unwrap();
        let _: () = archive
            .hset_multiple(
                &a_id,
                &[
                    ("file", a.to_string_lossy().to_string()),
                    ("title", "A".to_string()),
                    (
                        "tags",
                        "artist:x, date_added:100,,date_added:200,typed".to_string(),
                    ),
                    ("progress", "7".to_string()),
                ],
            )
            .await
            .unwrap();
        let _: () = archive
            .hset(AUTO_TAGS_KEY, &a_id, "artist:x")
            .await
            .unwrap();

        // A record still under LANraragi's ID, with a pre-031 bookmark.
        let b = archive_file(dir.path(), "b.zip", b"second archive");
        let b_old = lanrurugi_storage::id::legacy_id(&b).unwrap();
        let b_new = lanrurugi_storage::id::size_aware_id(&b).unwrap();
        let _: () = archive
            .hset_multiple(
                &b_old,
                &[
                    ("file", b.to_string_lossy().to_string()),
                    ("title", "B".to_string()),
                    ("tags", "[]".to_string()),
                ],
            )
            .await
            .unwrap();
        let field = format!("{b_old}:5");
        let _: () = config
            .hset("LANRURUGI_BOOKMARKS", &field, "1700000000")
            .await
            .unwrap();
        let _: () = config
            .hset("LANRURUGI_BOOKMARK_NAMES", &field, "名")
            .await
            .unwrap();
        let _: () = config
            .hset("LRR_DUPLICATE_GROUPS", "dupgp_x", "[]")
            .await
            .unwrap();

        let calls = AtomicUsize::new(0);
        let report = run_with(&redis, dir.path(), &eq, counting_snapshot(&calls))
            .await
            .unwrap()
            .unwrap();
        assert_eq!(calls.load(Ordering::SeqCst), 1);
        assert_eq!(report.tags_converted, 1);
        assert_eq!(report.tags_rules_applied, 1, "the older date_added goes");
        assert_eq!(report.ids_rekeyed, vec![(b_old.clone(), b_new.clone())]);
        assert_eq!(report.bookmarks_converted, 1);

        let repo = ArchiveRepository::new(redis.archive.clone());
        let a_rec = repo.get(&ArchiveId(a_id.clone())).await.unwrap().unwrap();
        let names: Vec<&str> = a_rec.tags.names().collect();
        assert!(
            names.contains(&"artist:x") && names.contains(&"typed"),
            "{names:?}"
        );
        assert!(names.contains(&"date_added:200") && !names.contains(&"date_added:100"));
        assert_eq!(a_rec.tags.manual_names(), vec!["typed"]);
        assert_eq!(a_rec.lastreadpage, 7);

        assert!(repo.get(&ArchiveId(b_old.clone())).await.unwrap().is_none());
        assert!(repo.get(&ArchiveId(b_new.clone())).await.unwrap().is_some());
        let marks = BookmarksRepository::new(redis.config.clone())
            .list_for_archive(&b_new)
            .await
            .unwrap();
        assert_eq!(marks.len(), 1);
        assert_eq!(marks[0].name.as_deref(), Some("名"));

        for key in ["LRR_DUPLICATE_GROUPS", "LANRURUGI_BOOKMARK_NAMES"] {
            let left: bool = config.exists(key).await.unwrap();
            assert!(!left, "{key}");
        }
        let auto_left: bool = archive.exists(AUTO_TAGS_KEY).await.unwrap();
        assert!(!auto_left);

        // Done: the next start does nothing at all.
        assert!(run_with(&redis, dir.path(), &eq, counting_snapshot(&calls))
            .await
            .unwrap()
            .is_none());
        assert_eq!(calls.load(Ordering::SeqCst), 1);

        // An interrupted run (no marker yet) finishes only what is left.
        let _: () = config.del(MARKER_KEY).await.unwrap();
        let _: () = archive.hset(&a_id, "tags", "late,arrival").await.unwrap();
        let again = run_with(&redis, dir.path(), &eq, counting_snapshot(&calls))
            .await
            .unwrap()
            .unwrap();
        assert_eq!(again.tags_converted, 1);
        assert!(again.ids_rekeyed.is_empty());
    }

    #[tokio::test]
    async fn a_failed_snapshot_changes_nothing() {
        let Some(redis) = test_dbs(59).await else {
            eprintln!("skipping: LANRURUGI_TEST_REDIS_URL not set");
            return;
        };
        let dir = tempfile::tempdir().unwrap();
        let mut archive = redis.archive.get().await.unwrap();
        let a = archive_file(dir.path(), "a.zip", b"only archive");
        let id = lanrurugi_storage::id::size_aware_id(&a).unwrap();
        let _: () = archive
            .hset_multiple(
                &id,
                &[
                    ("file", a.to_string_lossy().to_string()),
                    ("tags", "x,y".to_string()),
                ],
            )
            .await
            .unwrap();
        let failing: Snapshot<'_> = Box::new(|| Box::pin(async { Err("disk full".to_string()) }));
        assert!(
            run_with(&redis, dir.path(), &Equivalence::default(), failing)
                .await
                .is_err()
        );
        let raw: String = archive.hget(&id, "tags").await.unwrap();
        assert_eq!(raw, "x,y");
        let mut config = redis.config.get().await.unwrap();
        let marked: bool = config.exists(MARKER_KEY).await.unwrap();
        assert!(!marked);
    }
}
