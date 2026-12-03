//! One-shot conversion of stored `tags` fields to the object shape.
//!
//! Records written before tags carried their own `is_manual` mark hold one flat comma string. This
//! rewrites each of them as the JSON array [`TagList`] stores.
//!
//! The distinction is not lost: the earlier design kept the *plugin-added* tags of every archive in
//! [`LEGACY_AUTO_TAGS_KEY`], so a tag that hash does not name was typed by a person. Records with an
//! entry there are migrated with those tags marked manual; records without one predate that hash
//! entirely and are left unmarked (all plugin output), which is the only honest reading.
//! Runs once; a later run finds nothing to do because the field already parses as the object shape.

use std::collections::HashMap;
use std::collections::HashSet;

use deadpool_redis::redis::AsyncCommands;
use deadpool_redis::Pool;

use crate::repository::RepositoryError;
use crate::repository::ARCHIVE_KEY_GLOB;
use lanrurugi_core::entities::{is_system_tag, TagList};

/// The pre-object design's record of which tags a plugin had added, per archive id.
const LEGACY_AUTO_TAGS_KEY: &str = "LANRURUGI_AUTO_TAGS";

/// What one migration pass did, for the operator running it.
#[derive(Debug, Default, Clone, Copy, PartialEq, Eq)]
pub struct TagMigrationReport {
    /// Archive records whose `tags` field was read.
    pub scanned: u64,
    /// Records rewritten from the flat string to the object shape.
    pub converted: u64,
    /// Tags the old hash identified as hand-typed, and which therefore kept a manual mark.
    pub marked_manual: u64,
}

/// Rewrites every archive record whose `tags` field is still the flat comma string.
pub async fn migrate_legacy_tags(pool: &Pool) -> Result<TagMigrationReport, RepositoryError> {
    let mut conn = pool.get().await?;
    let ids: Vec<String> = conn.keys(ARCHIVE_KEY_GLOB).await?;
    let legacy_auto: HashMap<String, String> =
        conn.hgetall(LEGACY_AUTO_TAGS_KEY).await.unwrap_or_default();
    let mut report = TagMigrationReport::default();
    for chunk in ids.chunks(500) {
        let mut pipe = deadpool_redis::redis::pipe();
        for id in chunk {
            pipe.cmd("HGET").arg(id).arg("tags");
        }
        let stored: Vec<Option<String>> = pipe.query_async(&mut conn).await?;
        for (id, value) in chunk.iter().zip(stored) {
            report.scanned += 1;
            let Some(raw) = value else {
                continue;
            };
            // Already the object shape, and with no old hash entry to recover marks from:
            // re-writing it would be a no-op write.
            let object_shaped = raw.trim_start().starts_with('[');
            let legacy = legacy_auto.get(id.as_str());
            if object_shaped && legacy.is_none() {
                continue;
            }
            let mut tags = TagList::from_stored(&raw);
            if let Some(auto) = legacy {
                let auto: HashSet<&str> = auto
                    .split(',')
                    .map(str::trim)
                    .filter(|t| !t.is_empty())
                    .collect();
                let manual: HashSet<String> = tags
                    .names()
                    .filter(|tag| !auto.contains(tag))
                    .filter(|tag| !is_system_tag(tag))
                    .map(str::to_owned)
                    .collect();
                report.marked_manual += manual.len() as u64;
                tags.set_marks_of(&manual);
            }
            conn.hset::<_, _, _, ()>(id.as_str(), "tags", tags.to_stored())
                .await?;
            report.converted += 1;
        }
    }
    // The hash is superseded by the per-tag marks, so leave nothing stale behind: a later run would
    // otherwise re-mark tags a person has since removed and re-added.
    if !legacy_auto.is_empty() {
        let _: Result<(), _> = conn.del(LEGACY_AUTO_TAGS_KEY).await;
    }
    Ok(report)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[tokio::test]
    async fn leaves_object_shaped_fields_alone() {
        let Some(pool) = crate::test_support::test_pool().await else {
            eprintln!("skipping: LANRURUGI_TEST_REDIS_URL not set");
            return;
        };
        // An archive id is 40 hex digits: the migration only scans keys of that length.
        let id = "fffffffffffffffffffffffffffffffffffff7a9";
        let mut conn = pool.get().await.unwrap();
        let object = r#"[{"tag":"artist:a","is_manual":true}]"#;
        let _: () = conn.hset(id, "tags", object).await.unwrap();
        let report = migrate_legacy_tags(&pool).await.unwrap();
        assert!(report.scanned >= 1);
        let after: String = conn.hget(id, "tags").await.unwrap();
        assert_eq!(after, object);
        let _: () = conn.del(id).await.unwrap();
    }
}
