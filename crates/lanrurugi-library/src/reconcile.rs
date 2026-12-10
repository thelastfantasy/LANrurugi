//! The start-up check (spec 036 FR-016): every derived set is compared with what the archive and
//! Tankoubon records say, and whatever disagrees is put right one record at a time through
//! [`Library::refresh`] — under that record's lock, so a write landing mid-check is never undone and
//! an archive catalogued after the records were read is not mistaken for a ghost. Runs in the
//! background after the start-up scan; the server answers requests meanwhile.

use std::collections::{BTreeMap, BTreeSet};
use std::time::Instant;

use deadpool_redis::redis::AsyncCommands;
use lanrurugi_core::ids::{ArchiveId, TankId};
use lanrurugi_storage::keys::ARCHIVE_TANKOUBONS_PREFIX;
use lanrurugi_storage::recycle::RecycleRepository;
use serde::Serialize;

use crate::derived::{derive_archive, derive_tank, is_zset_key, Slot, FIXED_KEYS};
use crate::{Library, Result};

/// How many ids a report names per finding; counts are always complete.
const SAMPLE: usize = 20;
/// Members read per round trip from one big index.
const SLICE: isize = 10_000;

#[derive(Debug, Default, Clone, PartialEq, Eq, Serialize)]
pub struct IndexDiff {
    /// Memberships the records call for that were not stored.
    pub missing: usize,
    /// Stored memberships no record calls for (ghost ids included).
    pub extra: usize,
    /// Some of the records involved.
    pub ids: Vec<String>,
}

impl IndexDiff {
    fn note(&mut self, missing: bool, id: &str) {
        if missing {
            self.missing += 1;
        } else {
            self.extra += 1;
        }
        if self.ids.len() < SAMPLE && !self.ids.iter().any(|i| i == id) {
            self.ids.push(id.to_string());
        }
    }

    fn is_clean(&self) -> bool {
        self.missing == 0 && self.extra == 0
    }
}

#[derive(Debug, Default, Clone, PartialEq, Eq, Serialize)]
pub struct ReconcileReport {
    pub archives_checked: usize,
    pub tanks_checked: usize,
    /// By index: a fixed key, or `INDEX_*` for all the tag indexes together.
    pub per_index: BTreeMap<String, IndexDiff>,
    /// The archive → Tankoubon reverse index.
    pub reverse_index: IndexDiff,
    /// `(tank, archive)`: members whose archive no longer exists anywhere; taken out of the tank.
    pub dangling_removed: Vec<(String, String)>,
    /// `(tank, archive)`: members whose archive is in the recycle bin; kept for a restore.
    pub dangling_recycled: Vec<(String, String)>,
    pub records_refreshed: usize,
    pub elapsed_ms: u128,
}

impl ReconcileReport {
    /// Nothing needed changing (members kept for the recycle bin are expected, not drift).
    pub fn is_clean(&self) -> bool {
        self.per_index.values().all(IndexDiff::is_clean)
            && self.reverse_index.is_clean()
            && self.dangling_removed.is_empty()
    }
}

fn family(key: &str) -> String {
    if key.starts_with("INDEX_") {
        "INDEX_*".to_string()
    } else {
        key.to_string()
    }
}

impl Library {
    /// Checks and repairs every derived set; see the module docs.
    pub async fn reconcile(&self) -> Result<ReconcileReport> {
        let started = Instant::now();
        let mut report = ReconcileReport::default();

        let archives = self.archives.list_all().await?;
        let mut groupings = self.groupings.list_all().await?;
        report.archives_checked = archives.len();
        report.tanks_checked = groupings.len();

        // Members whose archive is gone. One in the recycle bin keeps its place for a restore.
        let live: BTreeSet<&str> = archives.iter().map(|a| a.id.as_str()).collect();
        let recycle = RecycleRepository::new(self.archive_pool.clone());
        for grouping in &mut groupings {
            let mut gone: Vec<ArchiveId> = Vec::new();
            for member in &grouping.archives {
                if live.contains(member.as_str()) {
                    continue;
                }
                if recycle.contains(member).await? {
                    report
                        .dangling_recycled
                        .push((grouping.tankid.to_string(), member.to_string()));
                } else {
                    gone.push(member.clone());
                }
            }
            for member in gone {
                if self.remove_dangling(&grouping.tankid, &member).await? {
                    report
                        .dangling_removed
                        .push((grouping.tankid.to_string(), member.to_string()));
                    grouping.archives.retain(|a| a != &member);
                }
            }
        }

        // Search indexes.
        let mut expected: BTreeSet<Slot> = BTreeSet::new();
        for archive in &archives {
            expected.extend(derive_archive(archive, &self.eq));
        }
        for grouping in &groupings {
            expected.extend(derive_tank(grouping, &self.eq));
        }
        drop(archives);
        let actual = self.stored_slots().await?;
        let mut by_owner: BTreeMap<String, Vec<Slot>> = BTreeMap::new();
        for slot in expected.difference(&actual) {
            report
                .per_index
                .entry(family(&slot.key))
                .or_default()
                .note(true, slot.owner());
            by_owner.entry(slot.owner().to_string()).or_default();
        }
        for slot in actual.difference(&expected) {
            report
                .per_index
                .entry(family(&slot.key))
                .or_default()
                .note(false, slot.owner());
            by_owner
                .entry(slot.owner().to_string())
                .or_default()
                .push(slot.clone());
        }
        drop(expected);
        drop(actual);
        for (id, leftovers) in &by_owner {
            if id.is_empty() {
                continue;
            }
            self.refresh(id, leftovers).await?;
            report.records_refreshed += 1;
        }

        // The archive → Tankoubon reverse index, repaired under each Tankoubon's lock.
        let mut wanted: BTreeSet<(String, String)> = BTreeSet::new();
        for grouping in &groupings {
            for member in &grouping.archives {
                wanted.insert((member.to_string(), grouping.tankid.to_string()));
            }
        }
        let stored = self.stored_reverse_index().await?;
        let mut fixes: Vec<(String, String, bool)> = Vec::new();
        for pair in wanted.difference(&stored) {
            fixes.push((pair.0.clone(), pair.1.clone(), true));
        }
        for pair in stored.difference(&wanted) {
            fixes.push((pair.0.clone(), pair.1.clone(), false));
        }
        for (archive, tank, missing) in fixes {
            if self
                .groupings
                .resync_reverse_index(&TankId(tank), &ArchiveId(archive.clone()))
                .await?
            {
                report.reverse_index.note(missing, &archive);
            }
        }

        lanrurugi_search::indexer::set_fold_fingerprint(&self.search_pool, &self.eq.fingerprint())
            .await?;
        report.elapsed_ms = started.elapsed().as_millis();
        Ok(report)
    }

    /// Takes `member` out of `tank` when it is still listed and still has no record anywhere.
    async fn remove_dangling(&self, tank: &TankId, member: &ArchiveId) -> Result<bool> {
        if self.archives.get(member).await?.is_some() {
            return Ok(false);
        }
        let mut removed = false;
        self.groupings
            .update(tank, |g| {
                let before = g.archives.len();
                g.archives.retain(|a| a != member);
                g.chapter_names.retain(|c| c.id != member.as_str());
                removed = g.archives.len() != before;
            })
            .await?;
        Ok(removed)
    }

    /// Every membership the search DB holds in the derived sets.
    async fn stored_slots(&self) -> Result<BTreeSet<Slot>> {
        let mut conn = self.search_pool.get().await?;
        let mut out = BTreeSet::new();
        // In slices: one reply for a 100k-member index outlasts the client's 500 ms response
        // timeout (found by `tests/bench.rs`).
        for key in FIXED_KEYS {
            let mut members: Vec<String> = Vec::new();
            if is_zset_key(key) {
                let mut start: isize = 0;
                loop {
                    let part: Vec<String> = conn.zrange(key, start, start + SLICE - 1).await?;
                    let done = (part.len() as isize) < SLICE;
                    members.extend(part);
                    if done {
                        break;
                    }
                    start += SLICE;
                }
            } else {
                members = scan_set(&mut conn, key).await?;
            }
            out.extend(members.into_iter().map(|member| Slot {
                key: key.to_string(),
                member,
            }));
        }
        let tag_keys: Vec<String> = {
            let mut iter: deadpool_redis::redis::AsyncIter<String> =
                conn.scan_match("INDEX_*").await?;
            let mut keys = Vec::new();
            while let Some(key) = iter.next_item().await {
                keys.push(key?);
            }
            keys
        };
        // Sizes first: a tag every archive carries is itself a library-sized set, read on its own
        // in slices; the rest are pipelined a slice's worth of members at a time.
        let mut sizes: Vec<(String, usize)> = Vec::with_capacity(tag_keys.len());
        for chunk in tag_keys.chunks(1000) {
            let mut pipe = deadpool_redis::redis::pipe();
            for key in chunk {
                pipe.scard(key);
            }
            let counts: Vec<usize> = pipe.query_async(&mut *conn).await?;
            sizes.extend(chunk.iter().cloned().zip(counts));
        }
        let mut batch: Vec<String> = Vec::new();
        let mut batch_members = 0usize;
        for (key, size) in sizes {
            if size >= SLICE as usize {
                let members = scan_set(&mut conn, &key).await?;
                out.extend(members.into_iter().map(|member| Slot {
                    key: key.clone(),
                    member,
                }));
                continue;
            }
            if batch_members + size > SLICE as usize && !batch.is_empty() {
                read_sets(&mut conn, std::mem::take(&mut batch), &mut out).await?;
                batch_members = 0;
            }
            batch_members += size;
            batch.push(key);
        }
        if !batch.is_empty() {
            read_sets(&mut conn, batch, &mut out).await?;
        }
        Ok(out)
    }

    /// `(archive, tank)` pairs the reverse index holds.
    async fn stored_reverse_index(&self) -> Result<BTreeSet<(String, String)>> {
        let mut conn = self.archive_pool.get().await?;
        let keys: Vec<String> = {
            let mut iter: deadpool_redis::redis::AsyncIter<String> = conn
                .scan_match(format!("{ARCHIVE_TANKOUBONS_PREFIX}*"))
                .await?;
            let mut keys = Vec::new();
            while let Some(key) = iter.next_item().await {
                keys.push(key?);
            }
            keys
        };
        let mut out = BTreeSet::new();
        for chunk in keys.chunks(500) {
            let mut pipe = deadpool_redis::redis::pipe();
            for key in chunk {
                pipe.smembers(key);
            }
            let lists: Vec<Vec<String>> = pipe.query_async(&mut *conn).await?;
            for (key, tanks) in chunk.iter().zip(lists) {
                let archive = key
                    .trim_start_matches(ARCHIVE_TANKOUBONS_PREFIX)
                    .to_string();
                out.extend(tanks.into_iter().map(|t| (archive.clone(), t)));
            }
        }
        Ok(out)
    }
}

/// Every member of a set, in `SSCAN` slices (it may repeat one; callers collect into a set).
async fn scan_set(conn: &mut deadpool_redis::Connection, key: &str) -> Result<Vec<String>> {
    let mut members = Vec::new();
    let mut cursor: u64 = 0;
    loop {
        let (next, part): (u64, Vec<String>) = deadpool_redis::redis::cmd("SSCAN")
            .arg(key)
            .arg(cursor)
            .arg("COUNT")
            .arg(SLICE)
            .query_async(&mut **conn)
            .await?;
        members.extend(part);
        if next == 0 {
            return Ok(members);
        }
        cursor = next;
    }
}

/// The members of several small sets, in one pipeline.
async fn read_sets(
    conn: &mut deadpool_redis::Connection,
    keys: Vec<String>,
    out: &mut BTreeSet<Slot>,
) -> Result<()> {
    let mut pipe = deadpool_redis::redis::pipe();
    for key in &keys {
        pipe.smembers(key);
    }
    let lists: Vec<Vec<String>> = pipe.query_async(&mut **conn).await?;
    for (key, members) in keys.into_iter().zip(lists) {
        out.extend(members.into_iter().map(|member| Slot {
            key: key.clone(),
            member,
        }));
    }
    Ok(())
}

/// Grouped by owner, for tests.
#[cfg(test)]
fn owners(slots: &[Slot]) -> std::collections::HashMap<String, usize> {
    let mut out = std::collections::HashMap::new();
    for slot in slots {
        *out.entry(slot.owner().to_string()).or_default() += 1;
    }
    out
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn tag_indexes_are_reported_together() {
        assert_eq!(family("INDEX_artist:x"), "INDEX_*");
        assert_eq!(family("LRR_NEW"), "LRR_NEW");
    }

    #[test]
    fn a_diff_counts_everything_and_names_each_record_once() {
        let mut d = IndexDiff::default();
        for i in 0..30 {
            d.note(i % 2 == 0, &format!("id{}", i % 25));
        }
        assert_eq!((d.missing, d.extra), (15, 15));
        assert_eq!(d.ids.len(), SAMPLE);
    }

    #[test]
    fn slots_group_by_their_record() {
        let slots = vec![
            Slot {
                key: "LRR_TITLES".into(),
                member: "t\0a".into(),
            },
            Slot {
                key: "LRR_NEW".into(),
                member: "a".into(),
            },
        ];
        assert_eq!(owners(&slots).get("a"), Some(&2));
    }
}
