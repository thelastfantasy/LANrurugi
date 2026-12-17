//! Moves what the reader attached to a superseded revision onto the revision that replaced it.
//!
//! `always_overwrite` (issue #107) deletes the older revision once the newer one is catalogued, and
//! that delete takes the archive's bookmarks, stamps, reading position and category membership with
//! it. The newer revision is the same work, usually with a few pages added, removed or fixed, so
//! those are carried across, each page found again by [`crate::page_relocate`] (content, then a
//! unique name, then the page number when the count is unchanged). A page none of these find is
//! dropped, along with whatever was on it, and counted in the returned report.
//!
//! The capture/apply machinery lives in [`crate::archive_replace`] so a page rewrite that already
//! knows its old→new page map (`duplicate_pages`) inherits marks through the same code.

use lanrurugi_core::ids::ArchiveId;

use crate::page_relocate::RelocationReport;
use crate::AppState;

/// Everything to carry, read from the old revision before it is deleted.
pub(crate) type Carryover = crate::archive_replace::Replacement;

/// Reads what `old_id` carries. `None` when there is nothing to carry, or the record is gone.
pub(crate) async fn capture(state: &AppState, old_id: &ArchiveId) -> Option<Carryover> {
    crate::archive_replace::Replacement::capture_revision(state, old_id).await
}

/// Puts what was captured onto `new_id` through the relocation cascade and reports what moved.
pub(crate) async fn apply(
    state: &AppState,
    plan: Carryover,
    new_id: &ArchiveId,
) -> Option<RelocationReport> {
    plan.apply_relocated(state, new_id).await
}

/// Marks, once, the archives that replaced an older revision before `replaced_at` existed, from
/// the replacements the activity log still holds. Later replacements mark themselves.
pub async fn backfill_replaced_at(state: &AppState) {
    const MARKER: &str = "LANRURUGI_REPLACED_AT_BACKFILLED";
    let Ok(mut conn) = state.redis.config.get().await else {
        return;
    };
    if deadpool_redis::redis::AsyncCommands::exists::<_, bool>(&mut conn, MARKER)
        .await
        .unwrap_or(true)
    {
        return;
    }
    let Ok(targets) = state.activity.replacement_targets().await else {
        return;
    };
    let mut marked = 0usize;
    for (id, at) in targets {
        let at = at.max(0) as u64;
        if let Ok(Some(_)) = state
            .lifecycle
            .update_archive(&ArchiveId(id), |a| {
                // The newest replacement wins when the log has several for one archive.
                a.replaced_at = Some(a.replaced_at.map_or(at, |old| old.max(at)));
            })
            .await
        {
            marked += 1;
        }
    }
    let _: Result<(), _> = deadpool_redis::redis::AsyncCommands::set(&mut conn, MARKER, "1").await;
    if marked > 0 {
        tracing::info!(marked, "archives marked as updates of older revisions");
    }
}

#[cfg(test)]
mod tests {
    use std::path::Path;

    use lanrurugi_core::ids::StampId;

    use super::*;

    #[test]
    fn stamp_keys_keep_their_time() {
        use crate::archive_replace::stamp_millis;
        assert_eq!(
            stamp_millis(&StampId("STAMPS_12_1700000000123".into())),
            Some(1700000000123)
        );
        assert_eq!(stamp_millis(&StampId("garbage".into())), None);
    }

    fn zip_with(dir: &Path, name: &str, pages: &[(&str, &str)]) -> String {
        use std::io::Write as _;
        let path = dir.join(name);
        let mut writer = zip::ZipWriter::new(std::fs::File::create(&path).unwrap());
        let options: zip::write::FileOptions<'_, '_, ()> = zip::write::FileOptions::default();
        for (entry, content) in pages {
            writer.start_file(*entry, options).unwrap();
            writer.write_all(content.as_bytes()).unwrap();
        }
        writer.finish().unwrap();
        path.to_string_lossy().into_owned()
    }

    fn archive(id: &str, file: String, pagecount: u32) -> lanrurugi_core::entities::Archive {
        lanrurugi_core::entities::Archive {
            id: ArchiveId(id.to_string()),
            name: id.to_string(),
            title: id.to_string(),
            file,
            tags: lanrurugi_core::entities::TagList::default(),
            summary: String::new(),
            arcsize: 1,
            pagecount,
            isnew: false,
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

    /// The whole path against Redis: a page found by name, one by bytes after a rename, one by
    /// number, and one dropped past the end of the shorter new revision.
    #[tokio::test]
    async fn bookmarks_and_stamps_follow_their_pages_to_the_new_revision() {
        let Some(state) = crate::plugins::tests::test_state().await else {
            eprintln!("skipping: LANRURUGI_TEST_REDIS_URL not set");
            return;
        };
        let dir = tempfile::tempdir().unwrap();
        let old_file = zip_with(
            dir.path(),
            "old.zip",
            &[
                ("01.jpg", "a"),
                ("02.jpg", "b"),
                ("03.jpg", "c"),
                ("04.jpg", "d"),
                ("05.jpg", "e"),
            ],
        );
        // 02 gains a page before it; 03's bytes are renamed to x.jpg; 04 is gone with no match
        // but page 4 still exists; 05 is gone and the archive now ends at page 4.
        let new_file = zip_with(
            dir.path(),
            "new.zip",
            &[
                ("01.jpg", "a"),
                ("01b.jpg", "new"),
                ("02.jpg", "b"),
                ("x.jpg", "c"),
            ],
        );
        let old_id = ArchiveId(format!("carry-old-{}", uuid::Uuid::new_v4()));
        let new_id = ArchiveId(format!("carry-new-{}", uuid::Uuid::new_v4()));
        let mut old = archive(old_id.as_str(), old_file, 5);
        old.lastreadpage = 3;
        // A chapter on page 3 (whose bytes are renamed in the new revision) and one on page 5,
        // which the new revision no longer has.
        old.toc = vec![
            lanrurugi_core::entities::TocEntry {
                page: 3,
                name: "characters1".into(),
                anchor: None,
            },
            lanrurugi_core::entities::TocEntry {
                page: 5,
                name: "afterword".into(),
                anchor: None,
            },
        ];
        state.repos.archives.create_or_replace(&old).await.unwrap();
        state
            .repos
            .archives
            .create_or_replace(&archive(new_id.as_str(), new_file, 4))
            .await
            .unwrap();
        for page in [2, 3, 4, 5] {
            state
                .bookmarks
                .add(old_id.as_str(), page, 100)
                .await
                .unwrap();
        }
        state
            .bookmarks
            .set_name(old_id.as_str(), 2, Some("named"))
            .await
            .unwrap();
        // A quick bookmark on the same page stays a second mark after the move.
        state
            .bookmarks
            .add_quick(old_id.as_str(), 2, 150)
            .await
            .unwrap();
        let stamp = state
            .repos
            .stamps
            .create(&old_id, 3, "note", "10,10", "", "", 1_700_000_000_000)
            .await
            .unwrap();

        let plan = capture(&state, &old_id).await.expect("something to carry");
        // What `purge_one_archive` does to these before `apply` runs.
        state
            .bookmarks
            .remove_all_for_archive(old_id.as_str())
            .await
            .unwrap();
        state.repos.stamps.delete_many_raw(&[stamp]).await.unwrap();
        state.repos.archives.delete(&old_id).await.unwrap();
        let report = apply(&state, plan, &new_id).await.expect("a report");

        let mut carried = state
            .bookmarks
            .list_for_archive(new_id.as_str())
            .await
            .unwrap();
        carried.sort_by_key(|b| (b.page, b.quick));
        let pages: Vec<(u32, bool, Option<String>)> = carried
            .iter()
            .map(|b| (b.page, b.quick, b.name.clone()))
            .collect();
        assert_eq!(
            pages,
            vec![
                (3, false, Some("named".to_string())),
                (3, true, None),
                (4, false, None),
            ],
            "02 by bytes -> 3 (both kinds kept); 03 by bytes -> 4 (x.jpg); 04 and 05 gone and the count changed: dropped"
        );
        // The carried bookmark records the *new* page it sits on.
        let anchor = carried
            .iter()
            .find(|b| b.page == 4)
            .and_then(|b| b.anchor.as_ref())
            .expect("an anchor on the new page");
        assert_eq!(anchor.name, "x.jpg");
        assert_eq!(anchor.size, Some(1));
        assert!(anchor.sha1.is_some());
        assert_eq!(
            (report.moved, report.dropped, report.by_tier.content),
            (5, 2, 5),
            "three bookmarks, the stamp and the position moved by content; two bookmarks dropped"
        );
        let new = state.repos.archives.get(&new_id).await.unwrap().unwrap();
        assert_eq!(
            new.lastreadpage, 4,
            "the reading position follows page 3's bytes"
        );
        assert_eq!(
            new.toc
                .iter()
                .map(|t| (t.page, t.name.as_str()))
                .collect::<Vec<_>>(),
            vec![(4, "characters1")],
            "the chapter on page 3 follows its bytes to x.jpg; the one on page 5 is dropped"
        );
        assert_eq!(
            new.toc[0].anchor.as_ref().map(|a| a.name.as_str()),
            Some("x.jpg"),
            "the carried chapter records the page it now sits on"
        );
        assert_eq!(new.stamp_ids.len(), 1);
        let carried = state
            .repos
            .stamps
            .get(&new.stamp_ids[0])
            .await
            .unwrap()
            .unwrap();
        assert_eq!(carried.page(), Some(4));
        assert_eq!(carried.content, "note");
        assert_eq!(
            carried.anchor.as_ref().map(|a| a.name.as_str()),
            Some("x.jpg"),
            "the carried stamp records its new page too"
        );

        state
            .bookmarks
            .remove_all_for_archive(new_id.as_str())
            .await
            .unwrap();
        state
            .repos
            .stamps
            .delete_many_raw(&new.stamp_ids)
            .await
            .unwrap();
        state.repos.archives.delete(&new_id).await.unwrap();
    }

    /// The same path on real pictures, the way a newer revision usually differs: every page
    /// re-encoded at another size and renamed by position, a page inserted twice and one removed.
    /// Nothing shares bytes or a meaningful name, so every mark is found by its picture — including
    /// after the old file is gone, as it is when `apply` runs.
    #[tokio::test]
    async fn every_kind_of_mark_follows_its_picture_to_a_rescaled_revision() {
        use lanrurugi_anchoring::test_pages as tp;
        let Some(state) = crate::plugins::tests::test_state().await else {
            eprintln!("skipping: LANRURUGI_TEST_REDIS_URL not set");
            return;
        };
        let dir = tempfile::tempdir().unwrap();
        let write = |name: &str, seeds: &[u64], draw: &dyn Fn(u64) -> Vec<u8>| {
            let entries: Vec<(String, Vec<u8>)> = seeds
                .iter()
                .enumerate()
                .map(|(i, s)| (format!("{:04}.jpg", i + 1), draw(*s)))
                .collect();
            let path = dir.path().join(name);
            std::fs::write(&path, tp::zip(&entries)).unwrap();
            path.to_string_lossy().into_owned()
        };
        let old_seeds: Vec<u64> = (1..=12).collect();
        // 1 2 3 [A] 4 5 6 7 8 [B] 10 11 12 — page 9 removed.
        let new_seeds: Vec<u64> = vec![1, 2, 3, 901, 4, 5, 6, 7, 8, 902, 10, 11, 12];
        let old_file = write("old.zip", &old_seeds, &|s| tp::jpeg(&tp::page(s), 92));
        let new_file = write("new.zip", &new_seeds, &|s| {
            tp::jpeg(&tp::scaled(&tp::page(s), 1.3), 80)
        });
        let new_page = |old: u32| match old {
            1..=3 => Some(old),
            4..=8 => Some(old + 1),
            9 => None,
            _ => Some(old + 1),
        };

        let old_id = ArchiveId(format!("carry-pic-old-{}", uuid::Uuid::new_v4()));
        let new_id = ArchiveId(format!("carry-pic-new-{}", uuid::Uuid::new_v4()));
        let mut old = archive(old_id.as_str(), old_file.clone(), 12);
        old.lastreadpage = 10;
        old.toc = [(4, "c1"), (9, "c2"), (12, "afterword")]
            .into_iter()
            .map(|(page, name)| lanrurugi_core::entities::TocEntry {
                page,
                name: name.into(),
                anchor: None,
            })
            .collect();
        state.repos.archives.create_or_replace(&old).await.unwrap();
        state
            .repos
            .archives
            .create_or_replace(&archive(new_id.as_str(), new_file, 13))
            .await
            .unwrap();
        for page in [2, 6, 9, 12] {
            state
                .bookmarks
                .add(old_id.as_str(), page, 100)
                .await
                .unwrap();
        }
        let stamp = state
            .repos
            .stamps
            .create(&old_id, 8, "note", "10,10", "", "", 1_700_000_000_000)
            .await
            .unwrap();

        let plan = capture(&state, &old_id).await.expect("something to carry");
        state
            .bookmarks
            .remove_all_for_archive(old_id.as_str())
            .await
            .unwrap();
        state.repos.stamps.delete_many_raw(&[stamp]).await.unwrap();
        state.repos.archives.delete(&old_id).await.unwrap();
        std::fs::remove_file(&old_file).unwrap();
        let report = apply(&state, plan, &new_id).await.expect("a report");

        let mut bookmarks: Vec<u32> = state
            .bookmarks
            .list_for_archive(new_id.as_str())
            .await
            .unwrap()
            .iter()
            .map(|b| b.page)
            .collect();
        bookmarks.sort_unstable();
        let expected: Vec<u32> = [2, 6, 9, 12].into_iter().filter_map(new_page).collect();
        assert_eq!(
            bookmarks, expected,
            "bookmarks follow their pictures; page 9's is dropped"
        );

        let new = state.repos.archives.get(&new_id).await.unwrap().unwrap();
        assert_eq!(Some(new.lastreadpage), new_page(10), "reading position");
        assert_eq!(
            new.toc
                .iter()
                .map(|t| (t.page, t.name.as_str()))
                .collect::<Vec<_>>(),
            vec![(5, "c1"), (13, "afterword")],
            "chapters follow their pictures; the one on the removed page is dropped"
        );
        assert!(
            new.toc.iter().all(|t| t.anchor.is_some()),
            "carried chapters record their new pages"
        );
        assert_eq!(new.stamp_ids.len(), 1);
        let carried = state
            .repos
            .stamps
            .get(&new.stamp_ids[0])
            .await
            .unwrap()
            .unwrap();
        assert_eq!(carried.page(), new_page(8), "stamp");
        assert_eq!(
            (
                report.dropped,
                report.by_tier.picture,
                report.by_tier.name,
                report.by_tier.page
            ),
            (1, report.moved, 0, 0),
            "everything that moved was found by its picture; page 9's bookmark dropped (chapters \
             are not counted in the report)"
        );

        state
            .bookmarks
            .remove_all_for_archive(new_id.as_str())
            .await
            .unwrap();
        state
            .repos
            .stamps
            .delete_many_raw(&new.stamp_ids)
            .await
            .unwrap();
        state.repos.archives.delete(&new_id).await.unwrap();
    }
}
