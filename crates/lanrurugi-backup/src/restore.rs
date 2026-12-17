//! Restore-from-backup logic (User Story 5): re-attaches a `BackupDocument`'s metadata to
//! matching archive IDs on a fresh instance pointed at the same archive files (quickstart.md §5).
//! Archives themselves are not created by restore — they're expected to already exist (via the
//! normal ingestion pipeline, User Story 2) since a backup carries no file-path/content
//! information, only metadata keyed by archive ID.

#![allow(clippy::disallowed_methods, reason = "resource-owner: library-write")]

use lanrurugi_core::entities::{Category, Grouping, Stamp};
use lanrurugi_core::ids::{ArchiveId, CategoryId, StampId, TankId};
use lanrurugi_storage::bookmarks::BookmarksRepository;
use lanrurugi_storage::repository::{
    ArchiveRepository, CategoryRepository, GroupingRepository, RepositoryError, StampRepository,
};

use crate::build::BackupDocument;

fn map_bookmarks_error(e: lanrurugi_storage::bookmarks::BookmarksError) -> RepositoryError {
    match e {
        lanrurugi_storage::bookmarks::BookmarksError::Redis(e) => RepositoryError::Redis(e),
        lanrurugi_storage::bookmarks::BookmarksError::Pool(e) => RepositoryError::Pool(e),
        lanrurugi_storage::bookmarks::BookmarksError::Corrupt(field) => {
            RepositoryError::NotFound("readable bookmark", field)
        }
    }
}

/// Reports `(done, total)` records as a long restore moves through its input.
pub type RecordProgress<'a> = &'a (dyn Fn(u64, u64) + Send + Sync);

#[derive(Debug, Default, Clone, Copy)]
pub struct RestoreSummary {
    pub archives_updated: usize,
    pub archives_skipped_missing: usize,
    pub categories_restored: usize,
    pub tankoubons_restored: usize,
    pub stamps_restored: usize,
    pub bookmarks_restored: usize,
}

pub async fn restore(
    doc: &BackupDocument,
    archives: &ArchiveRepository,
    categories: &CategoryRepository,
    groupings: &GroupingRepository,
    stamps: &StampRepository,
    bookmarks: &BookmarksRepository,
) -> Result<RestoreSummary, RepositoryError> {
    restore_with_progress(
        doc,
        archives,
        categories,
        groupings,
        stamps,
        bookmarks,
        &|_, _| {},
    )
    .await
}

/// [`restore`], reporting per-archive progress. `total` is the document's archive count — the
/// categories/tankoubons/stamps/bookmarks that follow are quick single writes, so the bar is
/// dominated by (and accurate for) the per-archive pass.
pub async fn restore_with_progress(
    doc: &BackupDocument,
    archives: &ArchiveRepository,
    categories: &CategoryRepository,
    groupings: &GroupingRepository,
    stamps: &StampRepository,
    bookmarks: &BookmarksRepository,
    progress: RecordProgress<'_>,
) -> Result<RestoreSummary, RepositoryError> {
    let mut summary = RestoreSummary::default();
    let total = doc.archives.len() as u64;
    let mut done = 0u64;
    progress(done, total);

    for backup_archive in &doc.archives {
        let restored = archives
            .update(&ArchiveId(backup_archive.arcid.clone()), |archive| {
                archive.title = backup_archive.title.clone();
                archive.title_locked = backup_archive.title_locked;
                // A backup document carries the comma-joined list, its manual marks alongside.
                archive.tags = lanrurugi_core::entities::TagList::parse(&backup_archive.tags);
                if !backup_archive.manual_tags.is_empty() {
                    let manual: std::collections::HashSet<String> = backup_archive
                        .manual_tags
                        .split(',')
                        .map(str::trim)
                        .filter(|tag| !tag.is_empty())
                        .map(str::to_owned)
                        .collect();
                    archive.tags.set_marks_of(&manual);
                }
                archive.summary = backup_archive.summary.clone().unwrap_or_default();
                // A backup without one keeps the hash already here.
                if backup_archive.thumbhash.is_some() {
                    archive.thumbhash = backup_archive.thumbhash.clone();
                }
            })
            .await?;
        done += 1;
        progress(done, total);
        if restored.is_none() {
            // Per Backup/Export document semantics: restore only re-attaches metadata to
            // archives that already exist on this instance (matched by ID); it never fabricates
            // an Archive record for content that isn't actually present on disk.
            summary.archives_skipped_missing += 1;
            continue;
        }
        summary.archives_updated += 1;
    }

    for backup_category in &doc.categories {
        categories
            .create_or_replace(&Category {
                catid: CategoryId(backup_category.catid.clone()),
                name: backup_category.name.clone(),
                search: backup_category.search.clone(),
                archives: backup_category
                    .archives
                    .iter()
                    .cloned()
                    .map(ArchiveId)
                    .collect(),
                pinned: false,
                visible_to_guest: false,
            })
            .await?;
        summary.categories_restored += 1;
    }

    for backup_tank in &doc.tankoubons {
        groupings
            .create_or_replace(&Grouping {
                tankid: TankId(backup_tank.tankid.clone()),
                name: backup_tank.name.clone(),
                summary: backup_tank.summary.clone(),
                tags: backup_tank.tags.clone(),
                progress: 0,
                lastreadtime: None,
                archives: backup_tank
                    .archives
                    .iter()
                    .cloned()
                    .map(ArchiveId)
                    .collect(),
                thumbnail_manual: false,
                thumbnail_source_archive: None,
                thumbnail_source_page: None,
                chapter_names: Default::default(),
                created_at: None,
                updated_at: None,
            })
            .await?;
        summary.tankoubons_restored += 1;
    }

    for backup_stamp in &doc.stamps {
        // Stamps are restored verbatim (not via `StampRepository::create`, which mints a fresh
        // key) — the backup's own `stamp_id` is authoritative so the archive's `stamp_ids` list
        // (already restored above via the archive's own tags/etc — no, stamp linkage lives on the
        // Stamp/Archive records independently) stays consistent with what's referenced elsewhere.
        stamps
            .restore_raw(&Stamp {
                stamp_id: StampId(backup_stamp.stamp_id.clone()),
                content: backup_stamp.content.clone(),
                position: backup_stamp.position.clone(),
                archive_id: ArchiveId(backup_stamp.archive_id.clone()),
                icon: backup_stamp.icon.clone(),
                rect: backup_stamp.rect.clone(),
                anchor: None,
            })
            .await?;
        summary.stamps_restored += 1;
    }

    for backup_bookmark in &doc.bookmarks {
        // `add` itself is idempotent (an existing bookmark's `bookmarked_at` is simply
        // overwritten with the backup's own value) — no existence check needed first, same
        // "restore re-applies verbatim" posture as stamps above. Unlike archives, a bookmark
        // referencing an archive id absent from this instance is *not* separately counted/skipped
        // — `BookmarksRepository` has no archive-existence dependency of its own (it's a flat
        // `archive_id:page` hash, not a foreign key), so restoring it is harmless even if that
        // archive never gets re-ingested; it simply never surfaces anywhere until it does.
        bookmarks
            .put(
                &backup_bookmark.archive_id,
                backup_bookmark.page,
                backup_bookmark.quick,
                backup_bookmark.bookmarked_at,
                backup_bookmark.name.as_deref(),
                None,
            )
            .await
            .map_err(map_bookmarks_error)?;
        summary.bookmarks_restored += 1;
    }

    Ok(summary)
}

// Ensures the archive's own `stamps` field (the JSON list of stamp IDs it owns) still lists every
// restored stamp — `StampRepository::restore_raw` intentionally writes the stamp hash directly
// without touching this, so it's reconciled here as a separate, explicit pass.
pub async fn relink_stamp_ids(
    doc: &BackupDocument,
    archives: &ArchiveRepository,
) -> Result<(), RepositoryError> {
    use std::collections::HashMap;

    let mut by_archive: HashMap<ArchiveId, Vec<StampId>> = HashMap::new();
    for stamp in &doc.stamps {
        by_archive
            .entry(ArchiveId(stamp.archive_id.clone()))
            .or_default()
            .push(StampId(stamp.stamp_id.clone()));
    }

    for (archive_id, stamp_ids) in by_archive {
        archives
            .update(&archive_id, |archive| archive.stamp_ids = stamp_ids)
            .await?;
    }
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;

    /// Tags as the assertions compare them: every archive also carries a `date_added:` the
    /// repository fills in, which these tests are not about.
    fn without_date_added(tags: &str) -> String {
        tags.split(',')
            .filter(|t| !t.trim().starts_with("date_added:"))
            .collect::<Vec<_>>()
            .join(",")
    }
    use crate::build::{self, BackupArchive};
    use lanrurugi_core::entities::Archive;

    async fn test_pool() -> Option<deadpool_redis::Pool> {
        let base = std::env::var("LANRURUGI_TEST_REDIS_URL").ok()?;
        let url = format!("{}/0", base.trim_end_matches('/'));
        lanrurugi_storage::test_support::test_pool_for_url(&url).await
    }

    #[tokio::test]
    async fn restore_reattaches_metadata_to_existing_archive_by_id_only() {
        let Some(pool) = test_pool().await else {
            eprintln!("skipping: LANRURUGI_TEST_REDIS_URL not set");
            return;
        };
        let archives = ArchiveRepository::new(pool.clone());
        let categories = CategoryRepository::new(pool.clone());
        let groupings = GroupingRepository::new(pool.clone());
        let stamps = StampRepository::new(pool.clone());
        let bookmarks = BookmarksRepository::new(pool.clone());

        // Archive already exists on "this instance" (as if freshly re-scanned, no metadata yet).
        let id = ArchiveId("7".repeat(40));
        archives
            .create_or_replace(&Archive {
                id: id.clone(),
                name: "n".into(),
                title: "n".into(),
                file: "/x.zip".into(),
                tags: lanrurugi_core::entities::TagList::default(),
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
            })
            .await
            .unwrap();

        let doc = build::BackupDocument {
            archives: vec![BackupArchive {
                arcid: id.to_string(),
                title: "Restored Title".into(),
                tags: "artist:restored".into(),
                manual_tags: String::new(),
                summary: Some("restored summary".into()),
                thumbhash: Some("deadbeef".into()),
                filename: "n".into(),
                title_locked: true,
            }],
            categories: vec![],
            tankoubons: vec![],
            stamps: vec![],
            bookmarks: vec![],
            terminology_glossaries: vec![],
            volume_font_patterns: vec![],
            text_regions: vec![],
            share_node_secret: None,
        };

        let summary = restore(
            &doc,
            &archives,
            &categories,
            &groupings,
            &stamps,
            &bookmarks,
        )
        .await
        .unwrap();
        assert_eq!(summary.archives_updated, 1);
        assert_eq!(summary.archives_skipped_missing, 0);

        let restored = archives.get(&id).await.unwrap().unwrap();
        assert_eq!(restored.title, "Restored Title");
        assert!(restored.title_locked, "the lock comes back with the title");
        assert_eq!(
            without_date_added(&restored.tags.as_string()),
            "artist:restored"
        );
        assert!(
            restored.date_added().is_some(),
            "every archive keeps a date_added"
        );
        assert_eq!(restored.summary, "restored summary");
        assert_eq!(restored.thumbhash.as_deref(), Some("deadbeef"));

        archives.delete(&id).await.unwrap();
    }

    #[tokio::test]
    async fn restore_skips_archives_not_present_on_this_instance() {
        let Some(pool) = test_pool().await else {
            eprintln!("skipping: LANRURUGI_TEST_REDIS_URL not set");
            return;
        };
        let archives = ArchiveRepository::new(pool.clone());
        let categories = CategoryRepository::new(pool.clone());
        let groupings = GroupingRepository::new(pool.clone());
        let stamps = StampRepository::new(pool.clone());
        let bookmarks = BookmarksRepository::new(pool.clone());

        let doc = build::BackupDocument {
            archives: vec![BackupArchive {
                arcid: "0".repeat(40),
                title: "Ghost".into(),
                tags: String::new(),
                manual_tags: String::new(),
                summary: None,
                thumbhash: None,
                filename: "ghost".into(),
                title_locked: false,
            }],
            categories: vec![],
            tankoubons: vec![],
            stamps: vec![],
            bookmarks: vec![],
            terminology_glossaries: vec![],
            volume_font_patterns: vec![],
            text_regions: vec![],
            share_node_secret: None,
        };

        let summary = restore(
            &doc,
            &archives,
            &categories,
            &groupings,
            &stamps,
            &bookmarks,
        )
        .await
        .unwrap();
        assert_eq!(summary.archives_updated, 0);
        assert_eq!(summary.archives_skipped_missing, 1);
    }
}

/// Restores Phase 2 translation state from a backup (FR-022, research.md §17).
///
/// A separate entry point from [`restore`] for the same reason `collect_translation_state` is
/// separate from `build`: an instance that never enabled translation shouldn't need this feature's
/// repositories just to restore a library, and a backup taken before the feature existed simply
/// carries empty vectors here.
///
/// Individual failures are logged and skipped rather than aborting the restore — one malformed
/// record must not cost the user everything else in the backup.
pub async fn restore_translation_state(
    doc: &BackupDocument,
    glossaries: &lanrurugi_translate::glossary::GlossaryRepository,
    font_patterns: &lanrurugi_fontcache::FontPatternRepository,
    regions: &lanrurugi_translate::regions::RegionRepository,
) -> TranslationRestoreSummary {
    use lanrurugi_ocr::entities::VolumeId;

    let mut summary = TranslationRestoreSummary::default();

    for backup in &doc.terminology_glossaries {
        let glossary = lanrurugi_translate::glossary::TerminologyGlossary {
            volume_id: backup.volume_id.clone(),
            entries: backup.entries.clone(),
        };
        match glossaries.save(&glossary).await {
            Ok(()) => summary.glossaries_restored += 1,
            Err(e) => tracing::warn!(
                volume_id = %backup.volume_id,
                error = %e,
                "failed to restore terminology glossary"
            ),
        }
    }

    for backup in &doc.volume_font_patterns {
        let pattern = lanrurugi_fontcache::VolumeFontPattern {
            volume_id: backup.volume_id.clone(),
            is_locked: backup.is_locked,
            vote_pool: backup
                .vote_pool
                .iter()
                .map(|(font, count)| (lanrurugi_fontcache::FontId(font.clone()), *count))
                .collect(),
            golden_set: backup
                .golden_set
                .iter()
                .map(|f| lanrurugi_fontcache::FontId(f.clone()))
                .collect(),
            meltdown_tally: backup
                .meltdown_tally
                .iter()
                .map(|(font, count)| (lanrurugi_fontcache::FontId(font.clone()), *count))
                .collect(),
        };
        let _ = VolumeId::from(backup.volume_id.clone());
        match font_patterns.save(&pattern).await {
            Ok(()) => summary.font_patterns_restored += 1,
            Err(e) => tracing::warn!(
                volume_id = %backup.volume_id,
                error = %e,
                "failed to restore volume font pattern"
            ),
        }
    }

    for backup in &doc.text_regions {
        let parsed: Result<Vec<lanrurugi_ocr::entities::DetectedTextRegion>, _> =
            serde_json::from_value(backup.regions.clone());
        match parsed {
            Ok(records) => match regions.restore_raw(&backup.key, &records).await {
                Ok(()) => summary.text_region_sets_restored += 1,
                Err(e) => tracing::warn!(
                    key = %backup.key,
                    error = %e,
                    "failed to restore translated text regions"
                ),
            },
            Err(e) => tracing::warn!(
                key = %backup.key,
                error = %e,
                "skipping malformed translated text regions in backup"
            ),
        }
    }

    summary
}

#[derive(Debug, Default, Clone, Copy)]
pub struct TranslationRestoreSummary {
    pub glossaries_restored: usize,
    pub font_patterns_restored: usize,
    pub text_region_sets_restored: usize,
}
