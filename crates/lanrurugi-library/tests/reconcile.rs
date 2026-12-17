//! The start-up check against a real Redis: drift of every kind is found, rewritten from the
//! records and reported; nothing a record still calls for is removed. Skipped without
//! `LANRURUGI_TEST_REDIS_URL`.

use std::sync::Arc;

use deadpool_redis::redis::AsyncCommands;
use lanrurugi_core::entities::{Archive, Grouping, TagList};
use lanrurugi_core::ids::{ArchiveId, TankId};
use lanrurugi_library::{derived, Library};
use lanrurugi_search::keys::{NEW_KEY, TITLES_KEY, UNTAGGED_KEY};
use lanrurugi_search::Equivalence;
use lanrurugi_storage::keys::{archive_tankoubons_key, RECYCLE_BIN_KEY};
use lanrurugi_storage::repository::{ArchiveRepository, GroupingRepository};
use lanrurugi_storage::test_support::{test_redis_dbs, RedisTestLock};

fn nonce() -> u128 {
    std::time::SystemTime::now()
        .duration_since(std::time::UNIX_EPOCH)
        .unwrap()
        .as_nanos()
}

fn archive_id(tag: &str, n: u128) -> ArchiveId {
    ArchiveId(format!("{:0>40}", format!("{n}{tag}")))
}

fn archive(id: &ArchiveId, title: &str, tags: &str) -> Archive {
    Archive {
        id: id.clone(),
        name: title.into(),
        title: title.into(),
        file: String::new(),
        tags: TagList::parse(tags),
        summary: String::new(),
        arcsize: 1,
        pagecount: 1,
        isnew: true,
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

fn tank(id: &TankId, members: &[&ArchiveId]) -> Grouping {
    Grouping {
        tankid: id.clone(),
        name: "Reconcile Tank".into(),
        summary: String::new(),
        tags: String::new(),
        progress: 0,
        lastreadtime: None,
        archives: members.iter().map(|a| (*a).clone()).collect(),
        thumbnail_manual: false,
        thumbnail_source_archive: None,
        thumbnail_source_page: None,
        chapter_names: Default::default(),
        created_at: None,
        updated_at: None,
    }
}

#[tokio::test]
async fn drift_of_every_kind_is_found_rewritten_and_reported() {
    let Some(redis) = test_redis_dbs().await else {
        eprintln!("skipping: LANRURUGI_TEST_REDIS_URL not set");
        return;
    };
    let lock = RedisTestLock::acquire(&redis.config, "library-reconcile").await;
    let eq = Arc::new(Equivalence::default());
    let library = Library::new(&redis, eq.clone());
    let archives = ArchiveRepository::new(redis.archive.clone());
    let groupings = GroupingRepository::new(redis.archive.clone());
    let mut search = redis.search.get().await.unwrap();
    let mut arc = redis.archive.get().await.unwrap();

    let n = nonce();
    // Catalogued but never indexed: the NAS case, in every index at once.
    let unindexed = archive_id("a", n);
    archives
        .create_or_replace(&archive(&unindexed, "Never Indexed", "female:x"))
        .await
        .unwrap();
    // A ghost: indexed, record gone.
    let ghost = archive_id("b", n);
    let _: () = search.sadd(UNTAGGED_KEY, ghost.as_str()).await.unwrap();
    // A member whose archive is gone for good, one in the recycle bin, and one that is fine.
    let live = archive_id("c", n);
    archives
        .create_or_replace(&archive(&live, "Live Member", ""))
        .await
        .unwrap();
    let gone = archive_id("d", n);
    let recycled = archive_id("e", n);
    let _: () = arc
        .hset(RECYCLE_BIN_KEY, recycled.as_str(), "{}")
        .await
        .unwrap();
    let tank_id = TankId(format!("TANK_{:0>10}", n % 10_000_000_000));
    groupings
        .create_or_replace(&tank(&tank_id, &[&live, &gone, &recycled]))
        .await
        .unwrap();
    // A reverse-index entry the tank does not back.
    let _: () = arc
        .sadd(archive_tankoubons_key(unindexed.as_str()), tank_id.as_str())
        .await
        .unwrap();

    let report = library.reconcile().await.unwrap();
    assert!(!report.is_clean(), "{report:?}");

    let new: bool = search.sismember(NEW_KEY, unindexed.as_str()).await.unwrap();
    let title: Option<f64> = search
        .zscore(TITLES_KEY, format!("never indexed\0{unindexed}"))
        .await
        .unwrap();
    assert!(
        new && title.is_some(),
        "the unindexed archive is indexed now"
    );
    let ghosted: bool = search
        .sismember(UNTAGGED_KEY, ghost.as_str())
        .await
        .unwrap();
    assert!(!ghosted, "the ghost is gone");
    let reverse: bool = arc
        .sismember(archive_tankoubons_key(unindexed.as_str()), tank_id.as_str())
        .await
        .unwrap();
    assert!(!reverse, "the unbacked reverse entry is gone");

    let after = groupings.get(&tank_id).await.unwrap().unwrap();
    assert_eq!(
        after.archives,
        vec![live.clone(), recycled.clone()],
        "the gone member left; the recycled one stays for a restore"
    );
    assert!(report
        .dangling_removed
        .contains(&(tank_id.to_string(), gone.to_string())));
    assert!(report
        .dangling_recycled
        .contains(&(tank_id.to_string(), recycled.to_string())));
    let new_count = report
        .per_index
        .get(NEW_KEY)
        .map(|d| d.missing)
        .unwrap_or(0);
    assert!(new_count >= 1, "{report:?}");

    // A second run finds nothing of ours left to fix.
    let again = library.reconcile().await.unwrap();
    for diff in again.per_index.values() {
        assert!(!diff
            .ids
            .iter()
            .any(|id| id == unindexed.as_str() || id == ghost.as_str()));
    }
    assert!(again.dangling_removed.is_empty());

    let _: () = arc.hdel(RECYCLE_BIN_KEY, recycled.as_str()).await.unwrap();
    groupings.delete(&tank_id).await.unwrap();
    for id in [&unindexed, &live] {
        library.refresh(id.as_str(), &[]).await.unwrap();
        archives.delete(id).await.unwrap();
        library.refresh(id.as_str(), &[]).await.unwrap();
    }
    lock.release().await;
}

/// A leftover handed to `refresh` that the record still calls for stays: a check that read the
/// records before an archive was written cannot take that archive's new entries away.
#[tokio::test]
async fn refresh_keeps_what_the_record_still_calls_for() {
    let Some(redis) = test_redis_dbs().await else {
        eprintln!("skipping: LANRURUGI_TEST_REDIS_URL not set");
        return;
    };
    let eq = Arc::new(Equivalence::default());
    let library = Library::new(&redis, eq.clone());
    let archives = ArchiveRepository::new(redis.archive.clone());
    let id = archive_id("f", nonce());
    let record = archive(&id, "Fresh", "");
    archives.create_or_replace(&record).await.unwrap();

    let slots: Vec<derived::Slot> = derived::derive_archive(&record, &eq).into_iter().collect();
    library.refresh(id.as_str(), &slots).await.unwrap();

    let mut search = redis.search.get().await.unwrap();
    let new: bool = search.sismember(NEW_KEY, id.as_str()).await.unwrap();
    assert!(new, "still new: the record says so");

    archives.delete(&id).await.unwrap();
    library.refresh(id.as_str(), &slots).await.unwrap();
    let new: bool = search.sismember(NEW_KEY, id.as_str()).await.unwrap();
    assert!(!new, "a deleted record leaves every index");
}
