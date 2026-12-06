//! Search-index maintenance on the **search** logical DB (verified:
//! `~/LANraragi/lib/LANraragi/Utils/Database.pm::update_indexes`/`set_title`/`set_isnew`,
//! `Shinobu.pm::add_archive_to_redis`). Called from `lanrurugi-scanner` on new-archive
//! cataloguing and from `lanrurugi-api` on metadata/isnew updates, so both paths keep the search
//! indexes in sync with the archive DB the same way legacy's callers do.
//!
//! Tags treated as "basic" (don't count toward `LRR_UNTAGGED` membership) match
//! `archives.rs::has_meaningful_tags`'s list exactly — kept in one place there and mirrored here
//! only for the untagged-set bookkeeping, not duplicated search logic.

use deadpool_redis::redis::AsyncCommands;
use deadpool_redis::Pool;
use thiserror::Error;

use lanrurugi_equivalence::Equivalence;
use lanrurugi_storage::repository::{ArchiveRepository, GroupingRepository};

use crate::keys::{
    FOLD_FINGERPRINT_KEY, NEW_KEY, SOURCE_TAGGED_KEY, SOURCE_TAGGED_READY_KEY,
    SUMMARIES_FOLDED_KEY, TANKGROUPED_KEY, TITLES_FOLDED_KEY, TITLES_KEY, UNTAGGED_KEY,
};

#[derive(Debug, Error)]
pub enum IndexerError {
    #[error("Redis error: {0}")]
    Redis(#[from] deadpool_redis::redis::RedisError),
    #[error("pool error: {0}")]
    Pool(#[from] deadpool_redis::PoolError),
    #[error("repository error: {0}")]
    Repository(#[from] lanrurugi_storage::repository::RepositoryError),
}

type Result<T> = std::result::Result<T, IndexerError>;

const BASIC_NAMESPACES: &[&str] = &[
    "artist:",
    "parody:",
    "series:",
    "language:",
    "event:",
    "group:",
    "date_added:",
    "timestamp:",
    "source:",
];

/// Any `source:` tag at all — the `has:source` membership test.
fn has_source_tag(tags: &str) -> bool {
    tags.split(',')
        .any(|t| t.trim().to_ascii_lowercase().starts_with("source:"))
}

fn has_meaningful_tags(tags: &str) -> bool {
    tags.split(',').any(|t| {
        let t = t.trim().to_ascii_lowercase();
        !t.is_empty() && !BASIC_NAMESPACES.iter().any(|ns| t.starts_with(ns))
    })
}

/// Original (display/sort) title-index member.
fn title_member(title: &str, id: &str) -> String {
    format!("{}\0{}", title.to_lowercase(), id)
}

/// Canonical title-index member, used only for matching.
fn folded_title_member(eq: &Equivalence, title: &str, id: &str) -> String {
    format!("{}\0{}", eq.fold(&title.to_lowercase()), id)
}

/// Canonical summary-index member, used only for matching — same `"<text>\0<id>"` shape as the
/// title index, so `engine::collect_title_matches` can scan it unchanged.
fn folded_summary_member(eq: &Equivalence, summary: &str, id: &str) -> String {
    format!("{}\0{}", eq.fold(&summary.to_lowercase()), id)
}

/// Writes the canonical summary-index member for one archive/tank (idempotent). Empty summaries get
/// no member at all: they can never match, and one member per archive would still be scanned by
/// every search.
async fn write_summary_indexes(
    conn: &mut deadpool_redis::Connection,
    eq: &Equivalence,
    id: &str,
    summary: &str,
) -> Result<()> {
    if summary.trim().is_empty() {
        return Ok(());
    }
    let _: () = conn
        .zadd(
            SUMMARIES_FOLDED_KEY,
            folded_summary_member(eq, summary, id),
            0,
        )
        .await?;
    Ok(())
}

/// Canonical tag index key. Lower-casing happens before `fold` so index and query sides apply the
/// same order (grammar already lowercases query tokens).
///
/// `pub(crate)` for `engine::lookup_sources`, which must spell these keys exactly as the writer
/// does — a second copy of the format would drift silently and just stop matching.
pub(crate) fn folded_tag_key(eq: &Equivalence, tag: &str) -> String {
    format!("INDEX_{}", eq.fold(&tag.trim().to_lowercase()))
}

/// Ids (archives and Tankoubons) carrying exactly `tag`, from the folded tag index search reads.
pub async fn ids_with_tag(search_pool: &Pool, eq: &Equivalence, tag: &str) -> Result<Vec<String>> {
    let mut conn = search_pool.get().await?;
    Ok(conn.smembers(folded_tag_key(eq, tag)).await?)
}

/// Writes both the original and canonical title-index members for one archive/tank (idempotent).
async fn write_title_indexes(
    conn: &mut deadpool_redis::Connection,
    eq: &Equivalence,
    id: &str,
    title: &str,
) -> Result<()> {
    let _: () = deadpool_redis::redis::pipe()
        .atomic()
        .zadd(TITLES_KEY, title_member(title, id), 0)
        .zadd(TITLES_FOLDED_KEY, folded_title_member(eq, title, id), 0)
        .query_async(conn)
        .await?;
    Ok(())
}

/// Writes the canonical `INDEX_<fold(tag)>` memberships for one archive/tank (idempotent).
async fn write_tag_indexes(
    conn: &mut deadpool_redis::Connection,
    eq: &Equivalence,
    id: &str,
    tags: &str,
) -> Result<()> {
    let mut pipe = deadpool_redis::redis::pipe();
    pipe.atomic();
    for tag in tags.split(',') {
        if !tag.trim().is_empty() {
            pipe.sadd(folded_tag_key(eq, tag), id);
        }
    }
    let _: () = pipe.query_async(conn).await?;
    Ok(())
}

/// Full index rebuild (the LANraragi import and the 033 upgrade): clears the canonical title/tag indexes and rewrites
/// them for every existing archive **and** Tankoubon. Existing original `INDEX_*` keys are
/// replaced by canonical ones; `LRR_TITLES` is rewritten too (idempotent) so display/sort data
/// stays consistent.
pub async fn rebuild_folded_indexes(
    archives: &ArchiveRepository,
    groupings: &GroupingRepository,
    search_pool: &Pool,
    eq: &Equivalence,
) -> Result<()> {
    // Load first: a failure here must not leave the indexes already deleted.
    let archives = archives.list_all().await?;
    let groupings = groupings.list_all().await?;

    let mut conn = search_pool.get().await?;

    let _: () = conn.del(TITLES_FOLDED_KEY).await?;
    let _: () = conn.del(SUMMARIES_FOLDED_KEY).await?;
    let _: () = conn.del(UNTAGGED_KEY).await?;
    let _: () = conn.del(SOURCE_TAGGED_KEY).await?;
    let _: () = conn.set(SOURCE_TAGGED_READY_KEY, 1).await?;
    let index_keys: Vec<String> = conn.keys("INDEX_*").await?;
    if !index_keys.is_empty() {
        let _: () = conn.del(index_keys).await?;
    }

    for archive in archives {
        write_title_indexes(&mut conn, eq, archive.id.as_str(), &archive.title).await?;
        write_summary_indexes(&mut conn, eq, archive.id.as_str(), &archive.summary).await?;
        write_tag_indexes(
            &mut conn,
            eq,
            archive.id.as_str(),
            &archive.tags.as_string(),
        )
        .await?;
        // The two derived membership sets are rebuilt here too rather than only on tag edits:
        // otherwise a library that has never had a tag change since this key was introduced reads
        // as "no archive has a source" (`has:source` empty) until every archive is edited by hand.
        if has_source_tag(&archive.tags.as_string()) {
            let _: () = conn.sadd(SOURCE_TAGGED_KEY, archive.id.as_str()).await?;
        }
        if !has_meaningful_tags(&archive.tags.as_string()) {
            let _: () = conn.sadd(UNTAGGED_KEY, archive.id.as_str()).await?;
        }
    }
    for grouping in groupings {
        write_title_indexes(&mut conn, eq, grouping.tankid.as_str(), &grouping.name).await?;
        write_summary_indexes(&mut conn, eq, grouping.tankid.as_str(), &grouping.summary).await?;
        write_tag_indexes(&mut conn, eq, grouping.tankid.as_str(), &grouping.tags).await?;
    }

    Ok(())
}

/// Fills `LRR_SOURCE_TAGGED` for a library that predates it — a no-op once the set exists.
///
/// Without this, `has:source` reads as "no archive has a source" and `-has:source` as "every
/// archive is missing one" until each archive's tags happen to be edited. Runs once per boot (the
/// existence check makes it cheap afterwards), the same self-healing shape
/// `backfill_reverse_indexes` uses for the category/tankoubon reverse indexes.
pub async fn backfill_source_tagged(
    archives: &ArchiveRepository,
    search_pool: &Pool,
) -> Result<usize> {
    let mut conn = search_pool.get().await?;
    let ready: bool = conn.exists(SOURCE_TAGGED_READY_KEY).await?;
    if ready {
        return Ok(0);
    }
    let all = archives.list_all().await?;
    let mut written = 0;
    let mut pipe = deadpool_redis::redis::pipe();
    for archive in &all {
        if has_source_tag(&archive.tags.as_string()) {
            pipe.sadd(SOURCE_TAGGED_KEY, archive.id.as_str());
            written += 1;
        }
    }
    // Marks the set as computed even when the result is empty — "never built" and "built, nothing
    // has a source" are different states and only this marker tells them apart.
    pipe.set(SOURCE_TAGGED_READY_KEY, 1);
    let _: () = pipe.query_async(&mut conn).await?;
    Ok(written)
}

/// Registers a freshly-catalogued archive in every search-side set it should start in: title
/// index, untagged (new archives have no tags yet), not-in-a-tank, and new-flag.
///
/// Issued as a single atomic pipeline (`MULTI`/`EXEC`), not four sequential `.await`s — a
/// mid-sequence failure (a transient connection hiccup, timeout, ...) used to leave the archive
/// half-indexed: e.g. present in `LRR_UNTAGGED` but missing from `LRR_TANKGROUPED`/`LRR_NEW`,
/// which made it permanently invisible to the default (`groupby_tanks=true`) search despite
/// `ArchiveRepository::create_or_replace` having already succeeded — a real "ghost record" observed in
/// practice, not just a theoretical race. All four writes now succeed or fail together.
pub async fn index_new_archive(
    search_pool: &Pool,
    eq: &Equivalence,
    id: &str,
    title: &str,
) -> Result<()> {
    let mut conn = search_pool.get().await?;
    let title_key = title_member(title, id);
    let folded_title_key = folded_title_member(eq, title, id);
    let _: () = deadpool_redis::redis::pipe()
        .atomic()
        .zadd(TITLES_KEY, title_key, 0)
        .zadd(TITLES_FOLDED_KEY, folded_title_key, 0)
        .sadd(UNTAGGED_KEY, id)
        .sadd(TANKGROUPED_KEY, id)
        .sadd(NEW_KEY, id)
        .query_async(&mut conn)
        .await?;
    Ok(())
}

/// Strips a deleted archive out of every search-side set/index it could be a member of: title
/// index, untagged, not-in-a-tank, new-flag, and every `INDEX_<tag>` set for its current tags.
///
/// Legacy's own `delete_archive` (`~/LANraragi/lib/LANraragi/Model/Archive.pm:375-415`) never
/// cleans these up either — it only `DEL`s the archive hash itself — so this is a real
/// improvement over legacy's own (buggy) behavior, not a parity requirement. Without it, a
/// deleted id lingers in `LRR_TANKGROUPED`/`LRR_UNTAGGED`/`LRR_NEW`/`INDEX_<tag>` forever: default
/// search silently returns a smaller `data` array than `recordsTotal` claims whenever it's paged
/// past, and endpoints that pick a candidate id at random (`/search/random`) can select the ghost
/// id, fail the `ArchiveRepository::get` lookup for it, and surface as an inexplicably empty
/// result — observed in practice, not just theoretical.
pub async fn remove_archive_index(
    search_pool: &Pool,
    eq: &Equivalence,
    id: &str,
    title: &str,
    tags: &str,
) -> Result<()> {
    let mut conn = search_pool.get().await?;
    let title_key = title_member(title, id);
    let folded_title_key = folded_title_member(eq, title, id);
    let mut pipe = deadpool_redis::redis::pipe();
    pipe.atomic()
        .zrem(TITLES_KEY, title_key)
        .zrem(TITLES_FOLDED_KEY, folded_title_key)
        .srem(UNTAGGED_KEY, id)
        .srem(SOURCE_TAGGED_KEY, id)
        .srem(TANKGROUPED_KEY, id)
        .srem(NEW_KEY, id);
    for tag in tags.split(',') {
        if !tag.trim().is_empty() {
            pipe.srem(folded_tag_key(eq, tag), id);
        }
    }
    let _: () = pipe.query_async(&mut conn).await?;
    Ok(())
}

/// Strips a single title-index entry (legacy Tankoubon delete's own `LRR_TITLES` cleanup — an
/// archive's own delete path removes it as part of `remove_archive_index`'s bigger multi-set
/// pipeline instead, since an archive has more than just a title entry to clean up).
pub async fn remove_title_index(
    search_pool: &Pool,
    eq: &Equivalence,
    id: &str,
    title: &str,
) -> Result<()> {
    let mut conn = search_pool.get().await?;
    let key = title_member(title, id);
    let folded_key = folded_title_member(eq, title, id);
    let _: () = conn.zrem(TITLES_KEY, key).await?;
    let _: () = conn.zrem(TITLES_FOLDED_KEY, folded_key).await?;
    Ok(())
}

/// Strips a summary-index entry — the archive delete path removes its own inside
/// `remove_archive_index`'s bigger pipeline; this is the standalone one Tankoubon deletion needs.
pub async fn remove_summary_index(
    search_pool: &Pool,
    eq: &Equivalence,
    id: &str,
    summary: &str,
) -> Result<()> {
    if summary.trim().is_empty() {
        return Ok(());
    }
    let mut conn = search_pool.get().await?;
    let _: () = conn
        .zrem(SUMMARIES_FOLDED_KEY, folded_summary_member(eq, summary, id))
        .await?;
    Ok(())
}

/// Moves a summary-index entry when an archive's or Tankoubon's summary changes. Presence is the
/// state, so an emptied summary just drops out of the index instead of leaving a stale member.
pub async fn update_summary_index(
    search_pool: &Pool,
    eq: &Equivalence,
    id: &str,
    old_summary: &str,
    new_summary: &str,
) -> Result<()> {
    if old_summary == new_summary {
        return Ok(());
    }
    let mut conn = search_pool.get().await?;
    if !old_summary.trim().is_empty() {
        let _: () = conn
            .zrem(
                SUMMARIES_FOLDED_KEY,
                folded_summary_member(eq, old_summary, id),
            )
            .await?;
    }
    if !new_summary.trim().is_empty() {
        let _: () = conn
            .zadd(
                SUMMARIES_FOLDED_KEY,
                folded_summary_member(eq, new_summary, id),
                0,
            )
            .await?;
    }
    Ok(())
}

/// Moves an archive's title-index entry when its title changes (legacy `set_title`).
pub async fn update_title_index(
    search_pool: &Pool,
    eq: &Equivalence,
    id: &str,
    old_title: &str,
    new_title: &str,
) -> Result<()> {
    if old_title == new_title {
        return Ok(());
    }
    let mut conn = search_pool.get().await?;
    let old_key = title_member(old_title, id);
    let new_key = title_member(new_title, id);
    let old_folded_key = folded_title_member(eq, old_title, id);
    let new_folded_key = folded_title_member(eq, new_title, id);
    let _: () = conn.zrem(TITLES_KEY, old_key).await?;
    let _: () = conn.zrem(TITLES_FOLDED_KEY, old_folded_key).await?;
    let _: () = conn.zadd(TITLES_KEY, new_key, 0).await?;
    let _: () = conn.zadd(TITLES_FOLDED_KEY, new_folded_key, 0).await?;
    Ok(())
}

/// Updates `INDEX_<tag>` membership and `LRR_UNTAGGED` when an archive's tags change (legacy
/// `update_indexes`; `LRR_STATS` tag-popularity counters and the `source:` URL map are skipped —
/// display/statistics niceties, not required for search correctness).
pub async fn update_tag_indexes(
    search_pool: &Pool,
    eq: &Equivalence,
    id: &str,
    old_tags: &str,
    new_tags: &str,
) -> Result<()> {
    let mut conn = search_pool.get().await?;
    for tag in old_tags.split(',') {
        if tag.trim().is_empty() {
            continue;
        }
        let _: () = conn.srem(folded_tag_key(eq, tag), id).await?;
    }
    for tag in new_tags.split(',') {
        if tag.trim().is_empty() {
            continue;
        }
        let _: () = conn.sadd(folded_tag_key(eq, tag), id).await?;
    }

    if has_meaningful_tags(new_tags) {
        let _: () = conn.srem(UNTAGGED_KEY, id).await?;
    } else {
        let _: () = conn.sadd(UNTAGGED_KEY, id).await?;
    }
    if has_source_tag(new_tags) {
        let _: () = conn.sadd(SOURCE_TAGGED_KEY, id).await?;
    } else {
        let _: () = conn.srem(SOURCE_TAGGED_KEY, id).await?;
    }
    Ok(())
}

/// Toggles `LRR_NEW` membership (legacy `set_isnew`).
pub async fn set_isnew_index(search_pool: &Pool, id: &str, isnew: bool) -> Result<()> {
    let mut conn = search_pool.get().await?;
    if isnew {
        let _: () = conn.sadd(NEW_KEY, id).await?;
    } else {
        let _: () = conn.srem(NEW_KEY, id).await?;
    }
    Ok(())
}

/// Keeps `LRR_TANKGROUPED` consistent with a Tankoubon's own member-archive list whenever it
/// changes (bulk archive-list replace, single add, single remove — see `TANKGROUPED_KEY`'s own
/// doc comment for the set's real semantics). Does **not** touch the tank's own id — that's
/// [`add_tank_to_index`]/[`remove_tank_from_index`]'s job, called once at create/delete time only,
/// deliberately independent of membership count: a Tankoubon with zero members is still a real,
/// user-visible record (until explicitly deleted), not something that should vanish from the
/// default grouped search the moment its last archive is removed — a tank that silently disappears
/// the instant it empties out has no discoverable path back for the user to repopulate or delete
/// it, becoming unreachable garbage instead of an intentionally-empty placeholder. Matches how its
/// `LRR_TITLES` entry is also written unconditionally at creation, not conditioned on membership.
///
/// Takes pre-computed deltas rather than diffing a before/after list itself: `joined` (archives
/// pulled out of the pool because they're now folded into this tank) and `left` (archives put
/// back because they no longer are) — because "no longer a member of *this* tank" isn't the same
/// as "should rejoin the pool." An archive can belong to more than one Tankoubon at once (real,
/// observed data, not just a theoretical edge case), so a caller must first confirm an archive
/// isn't still a member of some *other* tank before including it in `left` — matches legacy's own
/// `get_tankoubons_containing_archive` guard in `delete_tankoubon` — otherwise it would wrongly
/// reappear as a standalone search result while still visually folded into its other tank(s).
pub async fn sync_tank_membership(
    search_pool: &Pool,
    joined: &[String],
    left: &[String],
) -> Result<()> {
    if joined.is_empty() && left.is_empty() {
        return Ok(());
    }
    let mut conn = search_pool.get().await?;
    let mut pipe = deadpool_redis::redis::pipe();
    pipe.atomic();
    for id in joined {
        pipe.srem(TANKGROUPED_KEY, id.as_str());
    }
    for id in left {
        pipe.sadd(TANKGROUPED_KEY, id.as_str());
    }
    let _: () = pipe.query_async(&mut conn).await?;
    Ok(())
}

/// Adds a freshly-created Tankoubon's own id to `LRR_TANKGROUPED` — called once, at creation,
/// unconditionally of whether it has any members yet (see [`sync_tank_membership`]'s own docs for
/// why membership count must never gate this). The counterpart to [`remove_tank_from_index`].
pub async fn add_tank_to_index(search_pool: &Pool, tank_id: &str) -> Result<()> {
    let mut conn = search_pool.get().await?;
    let _: () = conn.sadd(TANKGROUPED_KEY, tank_id).await?;
    Ok(())
}

/// Removes a Tankoubon's own id from `LRR_TANKGROUPED` on outright deletion — the only thing that
/// should ever make a tank disappear from the default grouped search, not merely emptying it out.
pub async fn remove_tank_from_index(search_pool: &Pool, tank_id: &str) -> Result<()> {
    let mut conn = search_pool.get().await?;
    let _: () = conn.srem(TANKGROUPED_KEY, tank_id).await?;
    Ok(())
}

/// Records the `Equivalence` fingerprint for the just-rebuilt folded indexes.
pub async fn set_fold_fingerprint(search_pool: &Pool, fingerprint: &str) -> Result<()> {
    let mut conn = search_pool.get().await?;
    let _: () = conn.set(FOLD_FINGERPRINT_KEY, fingerprint).await?;
    Ok(())
}

/// Reads the fingerprint the current folded indexes were built with, if any.
pub async fn get_fold_fingerprint(search_pool: &Pool) -> Result<Option<String>> {
    let mut conn = search_pool.get().await?;
    let value: Option<String> = conn.get(FOLD_FINGERPRINT_KEY).await?;
    Ok(value)
}

/// `true` when the index fingerprint matches the running config (or no fingerprint is stored yet
/// and the index is therefore treated as legacy/stale-explicitly by callers).
pub async fn fold_fingerprint_matches(search_pool: &Pool, eq: &Equivalence) -> Result<bool> {
    let stored = get_fold_fingerprint(search_pool).await?;
    Ok(stored.as_deref() == Some(eq.fingerprint().as_str()))
}

#[cfg(test)]
mod tests {
    use super::*;

    async fn test_pool() -> Option<Pool> {
        let base = std::env::var("LANRURUGI_TEST_REDIS_URL").ok()?;
        let url = format!("{}/3", base.trim_end_matches('/'));
        lanrurugi_storage::test_support::test_pool_for_url(&url).await
    }

    fn test_eq() -> Equivalence {
        Equivalence::new(lanrurugi_equivalence::FoldConfig::all())
    }

    #[tokio::test]
    async fn new_archive_lands_in_untagged_new_and_ungrouped_sets() {
        let Some(pool) = test_pool().await else {
            eprintln!("skipping: LANRURUGI_TEST_REDIS_URL not set");
            return;
        };
        let id = "f".repeat(40);
        let eq = test_eq();
        index_new_archive(&pool, &eq, &id, "My Title")
            .await
            .unwrap();

        let mut conn = pool.get().await.unwrap();
        let untagged: bool = conn.sismember(UNTAGGED_KEY, &id).await.unwrap();
        let is_new: bool = conn.sismember(NEW_KEY, &id).await.unwrap();
        let ungrouped: bool = conn.sismember(TANKGROUPED_KEY, &id).await.unwrap();
        assert!(untagged);
        assert!(is_new);
        assert!(ungrouped);

        let _: () = conn.srem(UNTAGGED_KEY, &id).await.unwrap();
        let _: () = conn.srem(NEW_KEY, &id).await.unwrap();
        let _: () = conn.srem(TANKGROUPED_KEY, &id).await.unwrap();
        let _: () = conn
            .zrem(TITLES_KEY, format!("my title\0{id}"))
            .await
            .unwrap();
        let _: () = conn
            .zrem(TITLES_FOLDED_KEY, format!("my title\0{id}"))
            .await
            .unwrap();
    }

    #[tokio::test]
    async fn remove_archive_index_strips_every_set_and_tag_index() {
        let Some(pool) = test_pool().await else {
            eprintln!("skipping: LANRURUGI_TEST_REDIS_URL not set");
            return;
        };
        let id = "d".repeat(40);
        let eq = test_eq();
        index_new_archive(&pool, &eq, &id, "Ghost Title")
            .await
            .unwrap();
        update_tag_indexes(&pool, &eq, &id, "", "artist:jane")
            .await
            .unwrap();

        remove_archive_index(&pool, &eq, &id, "Ghost Title", "artist:jane")
            .await
            .unwrap();

        let mut conn = pool.get().await.unwrap();
        let untagged: bool = conn.sismember(UNTAGGED_KEY, &id).await.unwrap();
        let is_new: bool = conn.sismember(NEW_KEY, &id).await.unwrap();
        let ungrouped: bool = conn.sismember(TANKGROUPED_KEY, &id).await.unwrap();
        let in_tag_index: bool = conn.sismember("INDEX_artist:jane", &id).await.unwrap();
        let title_score: Option<f64> = conn
            .zscore(TITLES_KEY, format!("ghost title\0{id}"))
            .await
            .unwrap();
        assert!(
            !untagged,
            "delete should remove the untagged membership too"
        );
        assert!(!is_new);
        assert!(!ungrouped);
        assert!(!in_tag_index);
        assert!(title_score.is_none());
    }

    #[tokio::test]
    async fn tag_update_moves_id_between_index_and_untagged_sets() {
        let Some(pool) = test_pool().await else {
            eprintln!("skipping: LANRURUGI_TEST_REDIS_URL not set");
            return;
        };
        // Not "e" × 40: an `engine` test in this same binary uses that id in this same DB and
        // removes it from `LRR_UNTAGGED` while cleaning up, which raced this test.
        let id = "7e".repeat(20);
        let eq = test_eq();
        let mut conn = pool.get().await.unwrap();
        let _: () = conn.sadd(UNTAGGED_KEY, &id).await.unwrap();

        update_tag_indexes(&pool, &eq, &id, "", "adventure,artist:jane")
            .await
            .unwrap();

        let untagged: bool = conn.sismember(UNTAGGED_KEY, &id).await.unwrap();
        let in_adventure: bool = conn.sismember("INDEX_adventure", &id).await.unwrap();
        assert!(
            !untagged,
            "adventure is a meaningful tag, should clear untagged"
        );
        assert!(in_adventure);

        update_tag_indexes(&pool, &eq, &id, "adventure,artist:jane", "artist:jane")
            .await
            .unwrap();
        let untagged_again: bool = conn.sismember(UNTAGGED_KEY, &id).await.unwrap();
        let still_in_adventure: bool = conn.sismember("INDEX_adventure", &id).await.unwrap();
        assert!(
            untagged_again,
            "only a basic tag remains, should be untagged again"
        );
        assert!(!still_in_adventure);

        let _: () = conn.srem("INDEX_artist:jane", &id).await.unwrap();
        let _: () = conn.srem(UNTAGGED_KEY, &id).await.unwrap();
    }

    #[tokio::test]
    async fn fold_fingerprint_round_trips_and_detects_config_change() {
        let Some(pool) = test_pool().await else {
            eprintln!("skipping: LANRURUGI_TEST_REDIS_URL not set");
            return;
        };
        let eq_all = test_eq();
        set_fold_fingerprint(&pool, &eq_all.fingerprint())
            .await
            .unwrap();
        assert!(fold_fingerprint_matches(&pool, &eq_all).await.unwrap());

        let jp_only = Equivalence::new(lanrurugi_equivalence::FoldConfig {
            width: true,
            zh: false,
            jp: true,
            latin: false,
        });
        assert!(!fold_fingerprint_matches(&pool, &jp_only).await.unwrap());

        let mut conn = pool.get().await.unwrap();
        let _: () = conn.del(FOLD_FINGERPRINT_KEY).await.unwrap();
    }
}
