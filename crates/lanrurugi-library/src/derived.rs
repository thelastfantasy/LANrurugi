//! Everything the search side keeps about one record, derived from that record alone: where it
//! should appear ([`derive_archive`], [`derive_tank`]) and how to make the stored sets say exactly
//! that ([`apply`]). Writes take the whole before and after, never "what changed", so any drift a
//! record had is corrected the next time anything touches it.

use std::collections::BTreeSet;

use deadpool_redis::Pool;
use lanrurugi_core::entities::{Archive, Grouping};
use lanrurugi_search::indexer::{
    folded_summary_member, folded_tag_key, folded_title_member, has_meaningful_tags,
    has_source_tag, sort_title_member, title_member,
};
use lanrurugi_search::keys::{
    NEW_KEY, SOURCE_TAGGED_KEY, SUMMARIES_FOLDED_KEY, TITLES_FOLDED_KEY, TITLES_KEY,
    TITLES_SORT_KEY, UNTAGGED_KEY,
};
use lanrurugi_search::Equivalence;

/// One membership: `member` in the set or sorted set `key` (search DB).
#[derive(Debug, Clone, PartialEq, Eq, PartialOrd, Ord, Hash)]
pub struct Slot {
    pub key: String,
    pub member: String,
}

impl Slot {
    fn new(key: impl Into<String>, member: impl Into<String>) -> Self {
        Slot {
            key: key.into(),
            member: member.into(),
        }
    }

    /// The title and summary indexes are sorted sets (score 0); everything else is a set.
    pub fn is_zset(&self) -> bool {
        is_zset_key(&self.key)
    }

    /// The record this membership belongs to: a set member is the id itself, a sorted-set member
    /// is `"<text>\0<id>"`.
    pub fn owner(&self) -> &str {
        if self.is_zset() {
            self.member
                .rsplit_once('\0')
                .map(|(_, id)| id)
                .unwrap_or("")
        } else {
            &self.member
        }
    }
}

pub fn is_zset_key(key: &str) -> bool {
    matches!(
        key,
        TITLES_KEY | TITLES_FOLDED_KEY | TITLES_SORT_KEY | SUMMARIES_FOLDED_KEY
    )
}

/// The derived sets every record can appear in, besides one `INDEX_<tag>` per tag.
pub const FIXED_KEYS: [&str; 7] = [
    TITLES_KEY,
    TITLES_FOLDED_KEY,
    TITLES_SORT_KEY,
    SUMMARIES_FOLDED_KEY,
    UNTAGGED_KEY,
    SOURCE_TAGGED_KEY,
    NEW_KEY,
];

fn text_slots(out: &mut BTreeSet<Slot>, eq: &Equivalence, id: &str, title: &str, summary: &str) {
    out.insert(Slot::new(TITLES_KEY, title_member(title, id)));
    out.insert(Slot::new(
        TITLES_FOLDED_KEY,
        folded_title_member(eq, title, id),
    ));
    out.insert(Slot::new(TITLES_SORT_KEY, sort_title_member(eq, title, id)));
    if !summary.trim().is_empty() {
        out.insert(Slot::new(
            SUMMARIES_FOLDED_KEY,
            folded_summary_member(eq, summary, id),
        ));
    }
}

fn tag_slots(out: &mut BTreeSet<Slot>, eq: &Equivalence, id: &str, tags: &str) {
    for tag in tags.split(',').filter(|t| !t.trim().is_empty()) {
        out.insert(Slot::new(folded_tag_key(eq, tag), id));
    }
}

/// Where an archive appears: both title indexes, the summary index when it has one, a tag index
/// per tag, untagged when no tag outside the basic namespaces, has-source, and new.
pub fn derive_archive(archive: &Archive, eq: &Equivalence) -> BTreeSet<Slot> {
    let id = archive.id.as_str();
    let tags = archive.tags.as_string();
    let mut out = BTreeSet::new();
    text_slots(&mut out, eq, id, &archive.title, &archive.summary);
    tag_slots(&mut out, eq, id, &tags);
    if !has_meaningful_tags(&tags) {
        out.insert(Slot::new(UNTAGGED_KEY, id));
    }
    if has_source_tag(&tags) {
        out.insert(Slot::new(SOURCE_TAGGED_KEY, id));
    }
    if archive.isnew {
        out.insert(Slot::new(NEW_KEY, id));
    }
    out
}

/// Where a Tankoubon appears: its name, summary and own tags. Its rows in a grouped search come
/// from its member list at search time (`lanrurugi_search::grouping`), not from a stored set.
pub fn derive_tank(grouping: &Grouping, eq: &Equivalence) -> BTreeSet<Slot> {
    let id = grouping.tankid.as_str();
    let mut out = BTreeSet::new();
    text_slots(&mut out, eq, id, &grouping.name, &grouping.summary);
    tag_slots(&mut out, eq, id, &grouping.tags);
    out
}

/// Makes the stored sets hold `new` and none of `old` that `new` lacks, in one transaction.
pub async fn apply(search: &Pool, old: &BTreeSet<Slot>, new: &BTreeSet<Slot>) -> crate::Result<()> {
    let mut pipe = deadpool_redis::redis::pipe();
    pipe.atomic();
    let mut any = false;
    for slot in old.difference(new) {
        any = true;
        if slot.is_zset() {
            pipe.zrem(&slot.key, &slot.member).ignore();
        } else {
            pipe.srem(&slot.key, &slot.member).ignore();
        }
    }
    for slot in new {
        any = true;
        if slot.is_zset() {
            pipe.zadd(&slot.key, &slot.member, 0).ignore();
        } else {
            pipe.sadd(&slot.key, &slot.member).ignore();
        }
    }
    if !any {
        return Ok(());
    }
    let mut conn = search.get().await?;
    let _: () = pipe.query_async(&mut *conn).await?;
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;
    use lanrurugi_core::entities::TagList;
    use lanrurugi_core::ids::{ArchiveId, TankId};

    fn archive(tags: &str, isnew: bool, summary: &str) -> Archive {
        Archive {
            id: ArchiveId("a".repeat(40)),
            name: "n".into(),
            title: "Title".into(),
            file: String::new(),
            tags: TagList::parse(tags),
            summary: summary.into(),
            arcsize: 0,
            pagecount: 0,
            isnew,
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

    fn keys(slots: &BTreeSet<Slot>) -> Vec<&str> {
        slots.iter().map(|s| s.key.as_str()).collect()
    }

    #[test]
    fn an_untagged_new_archive_without_summary() {
        let eq = Equivalence::default();
        let slots = derive_archive(&archive("", true, ""), &eq);
        let mut want = vec![
            TITLES_KEY,
            TITLES_FOLDED_KEY,
            TITLES_SORT_KEY,
            UNTAGGED_KEY,
            NEW_KEY,
        ];
        want.sort_unstable();
        let mut got = keys(&slots);
        got.sort_unstable();
        assert_eq!(got, want);
        assert!(slots.iter().all(|s| s.owner() == "a".repeat(40)));
    }

    #[test]
    fn tags_summary_and_source_land_where_search_reads_them() {
        let eq = Equivalence::default();
        let slots = derive_archive(
            &archive("artist:x,female:y,source:example.org/1", false, "a story"),
            &eq,
        );
        let ks = keys(&slots);
        assert!(ks.contains(&SUMMARIES_FOLDED_KEY));
        assert!(ks.contains(&SOURCE_TAGGED_KEY));
        assert!(!ks.contains(&UNTAGGED_KEY), "female:y is a meaningful tag");
        assert!(!ks.contains(&NEW_KEY));
        assert_eq!(ks.iter().filter(|k| k.starts_with("INDEX_")).count(), 3);
    }

    #[test]
    fn only_basic_namespaces_still_count_as_untagged() {
        let eq = Equivalence::default();
        let slots = derive_archive(&archive("artist:x,language:ja", false, ""), &eq);
        assert!(keys(&slots).contains(&UNTAGGED_KEY));
    }

    #[test]
    fn a_tank_has_text_and_tags_but_no_archive_flags() {
        let eq = Equivalence::default();
        let tank = Grouping {
            tankid: TankId("TANK_0000000001".into()),
            name: "Vol".into(),
            summary: String::new(),
            tags: "parody:z".into(),
            progress: 0,
            lastreadtime: None,
            archives: vec![],
            thumbnail_manual: false,
            thumbnail_source_archive: None,
            thumbnail_source_page: None,
            chapter_names: Default::default(),
            created_at: None,
            updated_at: None,
        };
        let slots = derive_tank(&tank, &eq);
        let ks = keys(&slots);
        assert!(ks.contains(&TITLES_KEY) && ks.contains(&TITLES_FOLDED_KEY));
        assert!(!ks.contains(&UNTAGGED_KEY) && !ks.contains(&NEW_KEY));
        assert_eq!(ks.iter().filter(|k| k.starts_with("INDEX_")).count(), 1);
    }

    #[test]
    fn a_title_slot_knows_its_owner() {
        let slot = Slot::new(TITLES_KEY, "my book\0abc");
        assert_eq!(slot.owner(), "abc");
        let set = Slot::new(NEW_KEY, "abc");
        assert_eq!(set.owner(), "abc");
    }
}
