//! Redis persistence for page-level reading bookmarks — additive, LANrurugi-only namespace with
//! no legacy equivalent (legacy's own "bookmark" concept was really just a category alias, see
//! `crates/lanrurugi-api/src/categories.rs`'s own history for the mechanism this replaces).
//!
//! A bookmark is `(archive_id, page)`, not just `archive_id` — a single archive can carry any
//! number of independent bookmarks, one per page, deliberately finer-grained than "this whole
//! book is bookmarked" (that's what a Category is for).
//!
//! One Hash field per bookmark, keyed `"{archive_id}:{page}"`, whose value is a self-contained
//! record `{"at","name"?,"anchor"?}` (031 / #435): the anchor says which page this was, so a later
//! revision of the archive can find it again by content. Every write goes through
//! [`UPSERT_SCRIPT`], so a rename can never overwrite a concurrent move, across processes as well
//! as within one. Pre-031 data (a bare timestamp, the name in a separate Hash) is converted by the 033
//! start-up upgrade ([`BookmarksRepository::convert_pre031`]) before anything reads it.

use std::collections::HashMap;

use deadpool_redis::redis::AsyncCommands;
use deadpool_redis::Pool;
use serde::{Deserialize, Serialize};
use thiserror::Error;

#[derive(Debug, Error)]
pub enum BookmarksError {
    #[error("Redis error: {0}")]
    Redis(#[from] deadpool_redis::redis::RedisError),
    #[error("failed to get a pooled Redis connection: {0}")]
    Pool(#[from] deadpool_redis::PoolError),
    /// A stored value that is neither a timestamp nor a record (only manual tampering does this).
    #[error("bookmark {0} holds an unreadable value")]
    Corrupt(String),
}

type Result<T> = std::result::Result<T, BookmarksError>;

const HASH_KEY: &str = "LANRURUGI_BOOKMARKS";
/// Pre-031 names, `"{archive_id}:{page}" → name`; folded into the records and deleted by
/// [`BookmarksRepository::convert_pre031`].
const NAMES_HASH_KEY: &str = "LANRURUGI_BOOKMARK_NAMES";
/// Single Redis String — the user's saved preference for how `BookmarkHoverGrid` orders pages
/// within its own popup (one of the four `HoverGridPageOrder` variants the frontend defines, e.g.
/// `"bookmarkedAtDesc"`). Stored verbatim as whatever string the frontend sends — this crate
/// doesn't validate it against a fixed enum of its own, same "server trusts the frontend's own
/// closed set of values" posture `settings.rs`'s theme field already takes.
const PAGE_ORDER_KEY: &str = "LANRURUGI_BOOKMARK_HOVER_PAGE_ORDER";
/// Single Redis String (`"1"`/absent, same boolean-as-string-presence convention `settings.rs`
/// uses for its own flag fields) — whether `BookmarkHoverGrid` should, when `/bookmarks`'s own `q`
/// filter matched an archive only via one of its bookmarks' names/page numbers (not the archive's
/// own title/basename), show just the matching bookmark(s) instead of every bookmark on that
/// archive. Absent means the historical always-show-everything behavior.
const ONLY_MATCHING_BOOKMARKS_KEY: &str = "LANRURUGI_BOOKMARK_HOVER_ONLY_MATCHING";
/// Separate Hash, `archive_id → Unix-seconds timestamp` of that archive's own most recent
/// bookmark *event* (add or remove) — distinct from any individual bookmark's own `bookmarked_at`
/// (which only ever moves forward on `add`, and is silently orphaned by a `remove` that happens
/// to delete the very bookmark that held the max). Written by both `add` and `remove`, and the
/// field itself is deleted (not just left stale) the moment an archive's last remaining bookmark
/// is removed — an archive with zero bookmarks has no business appearing in `/bookmarks` at all,
/// so there's nothing for a lingering timestamp to usefully mean once that happens. This is the
/// sort key `GET /bookmarks`'s default `sort=bookmarked_at` actually orders by (despite the query
/// param's own name, kept as-is for API back-compat — see `bookmarks.rs` in `lanrurugi-api`).
const UPDATED_AT_HASH_KEY: &str = "LANRURUGI_BOOKMARKS_UPDATED_AT";

/// Read-modify-write of one bookmark. KEYS: bookmarks. ARGV: field, a JSON object of keys to set
/// (`null` deletes the key), `'1'` when the bookmark must already exist.
/// Returns 1 written, 0 absent (nothing written), -1 unreadable value.
/// cjson keeps 14 significant digits: enough for `at` and a page's byte size.
const UPSERT_SCRIPT: &str = r#"
local v = redis.call('HGET', KEYS[1], ARGV[1])
local rec
if not v then
  if ARGV[3] == '1' then return 0 end
  rec = {}
else
  local ok, decoded = pcall(cjson.decode, v)
  if not ok or type(decoded) ~= 'table' then return -1 end
  rec = decoded
end
for k, val in pairs(cjson.decode(ARGV[2])) do
  if val == cjson.null then rec[k] = nil else rec[k] = val end
end
redis.call('HSET', KEYS[1], ARGV[1], cjson.encode(rec))
return 1
"#;

/// Clears the quick bookmark(s) of one or more archives and writes a new one in a single step.
/// KEYS: bookmarks, updated_at. ARGV: target field, timestamp, target archive id, then prefixes
/// (`"{archive_id}:"`) whose quick fields are replaced. A full-field scan still happens, but
/// atomically inside Redis as one invocation, never as a client-side read followed by a delete.
const SET_QUICK_SCRIPT: &str = r#"
local removed = 0
local fields = redis.call('HKEYS', KEYS[1])
for _, f in ipairs(fields) do
  if string.sub(f, -2) == ':q' then
    for i = 4, #ARGV do
      local prefix = ARGV[i]
      if string.sub(f, 1, #prefix) == prefix then
        redis.call('HDEL', KEYS[1], f)
        removed = removed + 1
        break
      end
    end
  end
end
redis.call('HSET', KEYS[1], ARGV[1], cjson.encode({ at = tonumber(ARGV[2]) }))
redis.call('HSET', KEYS[2], ARGV[3], ARGV[2])
return removed
"#;

/// Drops one archive's quick bookmark fields atomically. KEYS: bookmarks. ARGV: prefix.
const REMOVE_QUICK_SCRIPT: &str = r#"
local removed = 0
local fields = redis.call('HKEYS', KEYS[1])
for _, f in ipairs(fields) do
  if string.sub(f, 1, #ARGV[1]) == ARGV[1] and string.sub(f, -2) == ':q' then
    redis.call('HDEL', KEYS[1], f)
    removed = removed + 1
  end
end
return removed
"#;

pub use lanrurugi_core::entities::PageIdentity;

#[derive(Debug, Clone, PartialEq)]
pub struct Bookmark {
    pub archive_id: String,
    pub page: u32,
    pub bookmarked_at: u64,
    pub name: Option<String>,
    pub anchor: Option<PageIdentity>,
    /// Written by `PUT /archives/{id}/bookmarks/{page}` ("quick bookmark": the archive keeps only
    /// this one). The flag is what lets a listing show it differently from a normal bookmark —
    /// nothing else about the record differs, and an ordinary `POST` on top of it leaves the flag
    /// alone (the reader then has one bookmark, still the quick one).
    pub quick: bool,
}

#[derive(Debug, Serialize, Deserialize)]
struct Record {
    at: u64,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    name: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    anchor: Option<PageIdentity>,
}

/// Both kinds of bookmark live in the same Hash; the *field* carries the kind, so one page can
/// hold an ordinary and a quick bookmark at once. Quick fields take a `:q` suffix — the ordinary
/// layout stays exactly what it was before the quick kind existed.
fn field(archive_id: &str, page: u32, quick: bool) -> String {
    if quick {
        format!("{archive_id}:{page}:q")
    } else {
        format!("{archive_id}:{page}")
    }
}

/// Splits a `"{archive_id}:{page}"` field back into its parts — `rsplit_once` (not
/// `split_once`) so the page number always comes from the *last* `:`-delimited segment,
/// regardless of what an archive id itself could ever contain.
fn parse_field(raw: &str) -> Option<(String, u32, bool)> {
    if let Some(rest) = raw.strip_suffix(":q") {
        let (archive_id, page) = rest.rsplit_once(':')?;
        return Some((archive_id.to_string(), page.parse().ok()?, true));
    }
    let (archive_id, page) = raw.rsplit_once(':')?;
    Some((archive_id.to_string(), page.parse().ok()?, false))
}

/// What the startup conversion did.
#[derive(Debug, Default, Clone, PartialEq, Eq)]
pub struct LegacyMigration {
    pub converted: usize,
    /// Names folded in from the pre-031 names Hash.
    pub names_folded: usize,
    /// Neither a timestamp nor a record; left as they are (only manual tampering makes these).
    pub unreadable: usize,
}

#[derive(Clone)]
pub struct BookmarksRepository {
    pool: Pool,
}

impl BookmarksRepository {
    pub fn new(pool: Pool) -> Self {
        Self { pool }
    }

    async fn upsert(
        &self,
        archive_id: &str,
        page: u32,
        quick: bool,
        patch: serde_json::Value,
        must_exist: bool,
    ) -> Result<bool> {
        let mut conn = self.pool.get().await?;
        let written: i64 = deadpool_redis::redis::Script::new(UPSERT_SCRIPT)
            .key(HASH_KEY)
            .arg(field(archive_id, page, quick))
            .arg(patch.to_string())
            .arg(if must_exist { "1" } else { "0" })
            .invoke_async(&mut conn)
            .await?;
        match written {
            1 => Ok(true),
            0 => Ok(false),
            _ => Err(BookmarksError::Corrupt(field(archive_id, page, quick))),
        }
    }

    /// Every bookmark across every archive — malformed individual entries (should never happen
    /// outside manual Redis tampering) are skipped rather than failing the whole read, same
    /// posture as `ignored_group_suggestions::list_all`.
    pub async fn list_all(&self) -> Result<Vec<Bookmark>> {
        let mut conn = self.pool.get().await?;
        let raw: HashMap<String, String> = conn.hgetall(HASH_KEY).await?;
        Ok(raw
            .into_iter()
            .filter_map(|(f, v)| {
                let (archive_id, page, quick) = parse_field(&f)?;
                let record: Record = serde_json::from_str(&v).ok()?;
                Some(Bookmark {
                    archive_id,
                    page,
                    bookmarked_at: record.at,
                    name: record.name,
                    anchor: record.anchor,
                    quick,
                })
            })
            .collect())
    }

    pub async fn is_bookmarked(&self, archive_id: &str, page: u32) -> Result<bool> {
        self.is_bookmarked_kind(archive_id, page, false).await
    }

    pub async fn is_quick_bookmarked(&self, archive_id: &str, page: u32) -> Result<bool> {
        self.is_bookmarked_kind(archive_id, page, true).await
    }

    async fn is_bookmarked_kind(&self, archive_id: &str, page: u32, quick: bool) -> Result<bool> {
        let mut conn = self.pool.get().await?;
        Ok(conn
            .hexists(HASH_KEY, field(archive_id, page, quick))
            .await?)
    }

    /// A single archive's own bookmarks (ascending isn't guaranteed here — callers that need
    /// sorted `page` numbers, e.g. the `GET /bookmarks/{id}` endpoint, sort after calling this).
    /// No separate index by archive_id exists — same full-Hash-scan-then-filter cost as
    /// `list_all`, acceptable at this data's expected scale.
    pub async fn list_for_archive(&self, archive_id: &str) -> Result<Vec<Bookmark>> {
        Ok(self
            .list_all()
            .await?
            .into_iter()
            .filter(|b| b.archive_id == archive_id)
            .collect())
    }

    /// Drops every bookmark belonging to `archive_id`, plus its own `UPDATED_AT_HASH_KEY` field
    /// (issue #102).
    ///
    /// Bookmarks live in standalone Hashes, not inside the archive's own record, so deleting an
    /// archive leaves them behind as dead cards pointing at something that no longer exists. Called
    /// from the one archive-deletion path (`archives::delete_one_archive`) so both the manual
    /// delete and `clean_database` get it.
    ///
    /// Returns the number of bookmarks removed. Scans the Hash's own fields rather than probing
    /// page-by-page: page numbers aren't contiguous and the archive's page count isn't knowable
    /// here (its record is typically already gone by this point).
    /// Moves every bookmark of `old` to `new` (an archive re-keyed by the 033 upgrade or after a
    /// LANraragi import). Returns how many moved.
    pub async fn rename_archive(&self, old: &str, new: &str) -> Result<u32> {
        let mut conn = self.pool.get().await?;
        let prefix = format!("{old}:");
        let all: HashMap<String, String> = conn.hgetall(HASH_KEY).await?;
        let moved: Vec<(String, String, String)> = all
            .into_iter()
            .filter_map(|(field, value)| {
                let page = field.strip_prefix(&prefix)?.to_string();
                Some((field, format!("{new}:{page}"), value))
            })
            .collect();
        let updated: Option<String> = conn.hget(UPDATED_AT_HASH_KEY, old).await?;
        let mut pipe = deadpool_redis::redis::pipe();
        pipe.atomic();
        for (old_field, new_field, value) in &moved {
            pipe.hset(HASH_KEY, new_field, value).ignore();
            pipe.hdel(HASH_KEY, old_field).ignore();
        }
        if let Some(updated) = updated {
            pipe.hset(UPDATED_AT_HASH_KEY, new, updated).ignore();
            pipe.hdel(UPDATED_AT_HASH_KEY, old).ignore();
        }
        let _: () = pipe.query_async(&mut conn).await?;
        Ok(moved.len() as u32)
    }

    pub async fn remove_all_for_archive(&self, archive_id: &str) -> Result<u32> {
        let mut conn = self.pool.get().await?;
        let prefix = format!("{archive_id}:");
        let fields: Vec<String> = conn.hkeys(HASH_KEY).await?;
        let mine: Vec<String> = fields
            .into_iter()
            .filter(|f| f.starts_with(&prefix))
            .collect();
        if !mine.is_empty() {
            let _: () = conn.hdel(HASH_KEY, &mine).await?;
        }
        let _: () = conn.hdel(UPDATED_AT_HASH_KEY, archive_id).await?;
        Ok(mine.len() as u32)
    }

    /// Each archive_id's own `bookmarks_updated_at` — the sort key for the default
    /// (`sort=bookmarked_at`) ordering of `GET /bookmarks`. A direct read of `UPDATED_AT_HASH_KEY`
    /// (not derived from `list_all()`, unlike the individual-bookmark data this repository
    /// otherwise groups on the fly) — see that constant's own docs for why a per-archive event
    /// timestamp has to be tracked separately from any individual bookmark's own `bookmarked_at`.
    pub async fn latest_bookmark_per_archive(&self) -> Result<HashMap<String, u64>> {
        let mut conn = self.pool.get().await?;
        let raw: HashMap<String, String> = conn.hgetall(UPDATED_AT_HASH_KEY).await?;
        Ok(raw
            .into_iter()
            .filter_map(|(archive_id, v)| Some((archive_id, v.parse().ok()?)))
            .collect())
    }

    /// Bookmarks a page, or re-stamps an existing bookmark's time (keeping its name and anchor).
    pub async fn add(&self, archive_id: &str, page: u32, bookmarked_at: u64) -> Result<()> {
        self.upsert(
            archive_id,
            page,
            false,
            serde_json::json!({ "at": bookmarked_at }),
            false,
        )
        .await?;
        self.touch_updated_at(archive_id, bookmarked_at).await
    }

    /// Bookmarks a page as the archive's *quick* bookmark. It lives in its own field, so an
    /// ordinary bookmark on the same page is untouched — the caller clears the archive's previous
    /// quick bookmark (`remove_all_quick_for_archive` or [`Self::set_quick`]) to keep one per archive.
    pub async fn add_quick(&self, archive_id: &str, page: u32, bookmarked_at: u64) -> Result<()> {
        self.upsert(
            archive_id,
            page,
            true,
            serde_json::json!({ "at": bookmarked_at }),
            false,
        )
        .await?;
        self.touch_updated_at(archive_id, bookmarked_at).await
    }

    /// Replaces the quick bookmark across `prefixes` (one `"{archive_id}:"` per archive — all
    /// members for a Tankoubon) and writes `archive_id`'s new quick bookmark in one Lua step, so
    /// concurrent writes cannot leave two quick fields behind. Returns how many old fields were
    /// removed. An empty `prefixes` falls back to `archive_id`'s own prefix.
    pub async fn set_quick(
        &self,
        archive_id: &str,
        page: u32,
        bookmarked_at: u64,
        prefixes: &[String],
    ) -> Result<u32> {
        let mut conn = self.pool.get().await?;
        let owned;
        let prefixes: &[String] = if prefixes.is_empty() {
            owned = [format!("{archive_id}:")];
            &owned
        } else {
            prefixes
        };
        Ok(deadpool_redis::redis::Script::new(SET_QUICK_SCRIPT)
            .key(HASH_KEY)
            .key(UPDATED_AT_HASH_KEY)
            .arg(field(archive_id, page, true))
            .arg(bookmarked_at.to_string())
            .arg(archive_id)
            .arg(prefixes)
            .invoke_async(&mut conn)
            .await?)
    }

    /// Writes a whole bookmark in one step — a revision carry-over's new field with the new page's
    /// anchor (#435 acceptance 14). A `None` name leaves any name already on that page alone.
    pub async fn put(
        &self,
        archive_id: &str,
        page: u32,
        quick: bool,
        bookmarked_at: u64,
        name: Option<&str>,
        anchor: Option<&PageIdentity>,
    ) -> Result<()> {
        let mut patch = serde_json::json!({ "at": bookmarked_at });
        if let Some(name) = name.filter(|n| !n.is_empty()) {
            patch["name"] = name.into();
        }
        if let Some(anchor) = anchor {
            patch["anchor"] = serde_json::to_value(anchor).unwrap_or_default();
        }
        self.upsert(archive_id, page, quick, patch, false).await?;
        self.touch_updated_at(archive_id, bookmarked_at).await
    }

    /// Records which page a bookmark is on. `false` when the bookmark is gone (nothing written).
    pub async fn set_anchor(
        &self,
        archive_id: &str,
        page: u32,
        quick: bool,
        anchor: &PageIdentity,
    ) -> Result<bool> {
        let patch = serde_json::json!({ "anchor": anchor });
        self.upsert(archive_id, page, quick, patch, true).await
    }

    /// Idempotent — un-bookmarking a page that isn't currently bookmarked is a no-op, not an
    /// error (matches `ignored_group_suggestions::unignore`'s own contract). `removed_at` still
    /// updates `UPDATED_AT_HASH_KEY` even on that no-op path — a caller invoking `remove` at all
    /// (regardless of whether the specific page was actually still bookmarked) is itself evidence
    /// of activity worth bumping the archive's sort position for, and idempotency only promises
    /// "the *bookmark* ends up absent either way", not "an already-absent bookmark leaves no
    /// trace anywhere".
    ///
    /// Deletes `UPDATED_AT_HASH_KEY`'s own field for this archive (rather than leaving
    /// `removed_at` stored there) once this was the archive's *last* remaining bookmark — an
    /// archive with zero bookmarks has no reason to appear in `/bookmarks` at all, so there's
    /// nothing for a lingering timestamp to usefully order there; checked by a fresh
    /// `list_for_archive` call *after* the deletion, not before, so it reflects the post-removal
    /// state.
    pub async fn remove(&self, archive_id: &str, page: u32, removed_at: u64) -> Result<()> {
        self.remove_kind(archive_id, page, false, removed_at).await
    }

    /// Removes only the quick bookmark of that page; an ordinary bookmark on the same page stays.
    pub async fn remove_quick(&self, archive_id: &str, page: u32, removed_at: u64) -> Result<()> {
        self.remove_kind(archive_id, page, true, removed_at).await
    }

    async fn remove_kind(
        &self,
        archive_id: &str,
        page: u32,
        quick: bool,
        removed_at: u64,
    ) -> Result<()> {
        let mut conn = self.pool.get().await?;
        let _: () = conn.hdel(HASH_KEY, field(archive_id, page, quick)).await?;
        if self.list_for_archive(archive_id).await?.is_empty() {
            let _: () = conn.hdel(UPDATED_AT_HASH_KEY, archive_id).await?;
        } else {
            let _: () = conn
                .hset(UPDATED_AT_HASH_KEY, archive_id, removed_at.to_string())
                .await?;
        }
        Ok(())
    }

    /// Bumps `UPDATED_AT_HASH_KEY` for an archive that's already bookmarked, without touching
    /// `HASH_KEY` (no bookmark is added/removed/moved) — for the stamp↔bookmark linkage
    /// (`stamps.rs::add_stamp`) adding a stamp to a page that's *already* bookmarked: the page's
    /// own bookmark state doesn't change, but with the linkage setting on the two are meant to
    /// read as one combined "this page has activity" concept, so the archive's `/bookmarks` sort
    /// position should still move the same way a fresh stamp-triggered `add` would have. A no-op
    /// if the archive has no bookmark at all yet (nothing to bump) — the caller is expected to
    /// have already confirmed at least one bookmark exists on this archive.
    pub async fn touch_updated_at(&self, archive_id: &str, at: u64) -> Result<()> {
        let mut conn = self.pool.get().await?;
        let _: () = conn
            .hset(UPDATED_AT_HASH_KEY, archive_id, at.to_string())
            .await?;
        Ok(())
    }

    /// Sets or clears this bookmark's own name — `name: None` (or an empty string, the caller
    /// having trimmed it) removes the name key rather than storing an empty string. An atomic
    /// read-modify-write: `false`, and nothing written, when the bookmark is gone — a move may
    /// have taken it between the caller's existence check and this call.
    pub async fn set_name(&self, archive_id: &str, page: u32, name: Option<&str>) -> Result<bool> {
        self.set_name_kind(archive_id, page, false, name).await
    }

    /// Renames only the quick bookmark of that page.
    pub async fn set_name_quick(
        &self,
        archive_id: &str,
        page: u32,
        name: Option<&str>,
    ) -> Result<bool> {
        self.set_name_kind(archive_id, page, true, name).await
    }

    async fn set_name_kind(
        &self,
        archive_id: &str,
        page: u32,
        quick: bool,
        name: Option<&str>,
    ) -> Result<bool> {
        let value = match name {
            Some(name) if !name.is_empty() => serde_json::Value::from(name),
            _ => serde_json::Value::Null,
        };
        self.upsert(
            archive_id,
            page,
            quick,
            serde_json::json!({ "name": value }),
            true,
        )
        .await
    }

    /// Drops every *quick* bookmark of `archive_id`, leaving its ordinary bookmarks alone. This is
    /// what keeps one quick bookmark per archive when a new one is written. The HKEYS filter and
    /// HDEL run in one Lua step so concurrent writers cannot interleave.
    pub async fn remove_all_quick_for_archive(&self, archive_id: &str) -> Result<u32> {
        let mut conn = self.pool.get().await?;
        let prefix = format!("{archive_id}:");
        Ok(deadpool_redis::redis::Script::new(REMOVE_QUICK_SCRIPT)
            .key(HASH_KEY)
            .arg(prefix)
            .invoke_async(&mut conn)
            .await?)
    }

    /// Whether any pre-031 data is left: a bare-timestamp value or the names Hash.
    pub async fn has_pre031(&self) -> Result<bool> {
        let mut conn = self.pool.get().await?;
        let names: bool = conn.exists(NAMES_HASH_KEY).await?;
        if names {
            return Ok(true);
        }
        let values: Vec<String> = conn.hvals(HASH_KEY).await?;
        Ok(values.iter().any(|v| v.parse::<u64>().is_ok()))
    }

    /// 033 upgrade: pre-031 bare-timestamp values become records carrying their name from
    /// [`NAMES_HASH_KEY`], which is then deleted. The upgrade's snapshot is the backup. A no-op once
    /// nothing is left to convert. Anchors are not added here; that needs the archive files.
    pub async fn convert_pre031(&self) -> Result<LegacyMigration> {
        let mut conn = self.pool.get().await?;
        let raw: HashMap<String, String> = conn.hgetall(HASH_KEY).await?;
        let names: HashMap<String, String> = conn.hgetall(NAMES_HASH_KEY).await?;
        let mut out = LegacyMigration::default();
        let mut converted: Vec<(String, String)> = Vec::new();
        for (f, v) in &raw {
            if let Ok(at) = v.parse::<u64>() {
                let record = Record {
                    at,
                    name: names.get(f).filter(|n| !n.is_empty()).cloned(),
                    anchor: None,
                };
                let json = serde_json::to_string(&record).expect("a record always serializes");
                converted.push((f.clone(), json));
            } else if serde_json::from_str::<Record>(v).is_err() {
                out.unreadable += 1;
            }
        }
        if converted.is_empty() && names.is_empty() {
            return Ok(out);
        }
        let mut pipe = deadpool_redis::redis::pipe();
        pipe.atomic();
        if !converted.is_empty() {
            pipe.hset_multiple(HASH_KEY, &converted).ignore();
        }
        pipe.del(NAMES_HASH_KEY).ignore();
        let _: () = pipe.query_async(&mut conn).await?;
        out.converted = converted.len();
        out.names_folded = names.len();
        Ok(out)
    }

    /// `None` when never set — the frontend's own `useHoverGridPageOrder` falls back to its
    /// default (`"pageAsc"`) in that case, matching this repository's other "absent means default"
    /// conventions rather than this crate needing to know what that default actually is.
    pub async fn hover_page_order(&self) -> Result<Option<String>> {
        let mut conn = self.pool.get().await?;
        Ok(conn.get(PAGE_ORDER_KEY).await?)
    }

    pub async fn set_hover_page_order(&self, order: &str) -> Result<()> {
        let mut conn = self.pool.get().await?;
        let _: () = conn.set(PAGE_ORDER_KEY, order).await?;
        Ok(())
    }

    /// `false` when never set — same "absent means the historical default" convention this
    /// module's other preferences (`hover_page_order`) already follow.
    pub async fn only_matching_bookmarks(&self) -> Result<bool> {
        let mut conn = self.pool.get().await?;
        let value: Option<String> = conn.get(ONLY_MATCHING_BOOKMARKS_KEY).await?;
        Ok(value.as_deref() == Some("1"))
    }

    pub async fn set_only_matching_bookmarks(&self, value: bool) -> Result<()> {
        let mut conn = self.pool.get().await?;
        let _: () = conn
            .set(ONLY_MATCHING_BOOKMARKS_KEY, if value { "1" } else { "0" })
            .await?;
        Ok(())
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    async fn test_pool() -> Option<Pool> {
        crate::test_support::test_pool().await
    }

    #[test]
    fn field_round_trips_through_parse_field() {
        assert_eq!(
            parse_field(&field("abc123", 42, false)),
            Some(("abc123".to_string(), 42, false))
        );
        assert_eq!(
            parse_field(&field("abc123", 42, true)),
            Some(("abc123".to_string(), 42, true))
        );
    }

    #[test]
    fn parse_field_rejects_missing_colon() {
        assert_eq!(parse_field("no-colon-here"), None);
    }

    #[test]
    fn parse_field_rejects_non_numeric_page() {
        assert_eq!(parse_field("abc123:not-a-number"), None);
    }

    /// Clears both Hashes' fields for the given archives — every test needs this at the start (a
    /// previous failed run can leave stale fields behind) and it's simplest to always leave both
    /// clean at the end too, rather than relying on each test's own `remove` calls to do it
    /// (`remove`'s own `UPDATED_AT_HASH_KEY` cleanup only fires once an archive's bookmarks are
    /// *actually* empty, which a test that intentionally leaves some behind, if any ever did,
    /// wouldn't trigger).
    async fn clear_test_archives(pool: &Pool, archive_ids: &[&str], pages: &[(&str, u32)]) {
        let mut conn = pool.get().await.unwrap();
        let fields: Vec<String> = pages
            .iter()
            .flat_map(|(a, p)| [field(a, *p, false), field(a, *p, true)])
            .collect();
        let _: () = deadpool_redis::redis::AsyncCommands::hdel(&mut conn, HASH_KEY, fields.clone())
            .await
            .unwrap();
        let _: () = deadpool_redis::redis::AsyncCommands::hdel(&mut conn, NAMES_HASH_KEY, fields)
            .await
            .unwrap();
        let _: () = deadpool_redis::redis::AsyncCommands::hdel(
            &mut conn,
            UPDATED_AT_HASH_KEY,
            archive_ids.to_vec(),
        )
        .await
        .unwrap();
    }

    /// Both kinds are their own field, so one page holds an ordinary and a quick bookmark at
    /// once, and each is removed on its own.
    #[tokio::test]
    async fn a_page_can_hold_both_kinds_and_each_is_removed_alone() {
        let Some(pool) = test_pool().await else {
            eprintln!("skipping: LANRURUGI_TEST_REDIS_URL not set");
            return;
        };
        let repo = BookmarksRepository::new(pool.clone());
        let pages = [("test-quick", 3)];
        clear_test_archives(&pool, &["test-quick"], &pages).await;

        repo.add("test-quick", 3, 1_700_000_000).await.unwrap();
        repo.add_quick("test-quick", 3, 1_700_000_001)
            .await
            .unwrap();
        let mut listed = repo.list_for_archive("test-quick").await.unwrap();
        listed.sort_by_key(|b| b.quick);
        assert_eq!(listed.len(), 2);
        assert!(!listed[0].quick);
        assert!(listed[1].quick);

        repo.remove("test-quick", 3, 1_700_000_002).await.unwrap();
        let listed = repo.list_for_archive("test-quick").await.unwrap();
        assert_eq!(listed.len(), 1);
        assert!(
            listed[0].quick,
            "removing the ordinary one keeps the quick one"
        );

        repo.add("test-quick", 3, 1_700_000_003).await.unwrap();
        repo.remove_all_quick_for_archive("test-quick")
            .await
            .unwrap();
        let listed = repo.list_for_archive("test-quick").await.unwrap();
        assert_eq!(listed.len(), 1);
        assert!(
            !listed[0].quick,
            "clearing quick leaves ordinary bookmarks alone"
        );

        clear_test_archives(&pool, &["test-quick"], &pages).await;
    }

    #[tokio::test]
    async fn set_quick_replaces_old_quick_fields_atomically_across_prefixes() {
        let Some(pool) = test_pool().await else {
            eprintln!("skipping: LANRURUGI_TEST_REDIS_URL not set");
            return;
        };
        let repo = BookmarksRepository::new(pool.clone());
        let archives = ["test-set-quick-a", "test-set-quick-b"];
        let pages = [
            ("test-set-quick-a", 1),
            ("test-set-quick-a", 2),
            ("test-set-quick-a", 3),
            ("test-set-quick-b", 1),
            ("test-set-quick-b", 2),
        ];
        clear_test_archives(&pool, &archives, &pages).await;
        repo.add_quick("test-set-quick-a", 1, 100).await.unwrap();
        repo.add_quick("test-set-quick-b", 2, 100).await.unwrap();
        repo.add("test-set-quick-b", 2, 100).await.unwrap();

        let prefixes: Vec<String> = archives.iter().map(|a| format!("{a}:")).collect();
        let removed = repo
            .set_quick("test-set-quick-a", 3, 200, &prefixes)
            .await
            .unwrap();
        assert_eq!(removed, 2);
        assert!(repo
            .is_quick_bookmarked("test-set-quick-a", 3)
            .await
            .unwrap());
        assert!(!repo
            .is_quick_bookmarked("test-set-quick-a", 1)
            .await
            .unwrap());
        assert!(!repo
            .is_quick_bookmarked("test-set-quick-b", 2)
            .await
            .unwrap());
        let b_bookmarks = repo.list_for_archive("test-set-quick-b").await.unwrap();
        assert_eq!(b_bookmarks.len(), 1, "ordinary bookmark survives");
        assert!(!b_bookmarks[0].quick);
        let updated = repo.latest_bookmark_per_archive().await.unwrap();
        assert_eq!(updated.get("test-set-quick-a").copied(), Some(200));

        clear_test_archives(&pool, &archives, &pages).await;
    }

    #[tokio::test]
    async fn round_trips_add_list_and_remove() {
        let Some(pool) = test_pool().await else {
            eprintln!("skipping: LANRURUGI_TEST_REDIS_URL not set");
            return;
        };
        let repo = BookmarksRepository::new(pool.clone());
        let pages = [("test-archive", 5), ("test-archive", 12)];
        clear_test_archives(&pool, &["test-archive"], &pages).await;

        repo.add("test-archive", 5, 1_700_000_000).await.unwrap();
        repo.add("test-archive", 12, 1_700_000_100).await.unwrap();

        assert!(repo.is_bookmarked("test-archive", 5).await.unwrap());
        assert!(!repo.is_bookmarked("test-archive", 999).await.unwrap());

        let all = repo.list_all().await.unwrap();
        let mut ours: Vec<_> = all
            .into_iter()
            .filter(|b| b.archive_id == "test-archive")
            .collect();
        ours.sort_by_key(|b| b.page);
        assert_eq!(ours.len(), 2);
        assert_eq!(ours[0].page, 5);
        assert_eq!(ours[0].bookmarked_at, 1_700_000_000);
        assert_eq!(ours[1].page, 12);

        repo.remove("test-archive", 5, 1_700_000_200).await.unwrap();
        assert!(!repo.is_bookmarked("test-archive", 5).await.unwrap());

        // Idempotent.
        repo.remove("test-archive", 5, 1_700_000_300).await.unwrap();

        repo.remove("test-archive", 12, 1_700_000_400)
            .await
            .unwrap();
    }

    /// Issue #102: deleting an archive must take its bookmarks with it, and must not touch any
    /// other archive's — the prefix match is `"{id}:"`, so an id that is a prefix of another
    /// (`"arc-1"` vs `"arc-10"`) must not collide.
    #[tokio::test]
    async fn remove_all_for_archive_drops_only_that_archives_bookmarks() {
        let Some(pool) = test_pool().await else {
            eprintln!("skipping: LANRURUGI_TEST_REDIS_URL not set");
            return;
        };
        let repo = BookmarksRepository::new(pool.clone());
        let pages = [("arc-1", 1), ("arc-1", 7), ("arc-10", 1), ("arc-2", 3)];
        clear_test_archives(&pool, &["arc-1", "arc-10", "arc-2"], &pages).await;

        repo.add("arc-1", 1, 1_700_000_000).await.unwrap();
        repo.add("arc-1", 7, 1_700_000_100).await.unwrap();
        repo.set_name("arc-1", 7, Some("named")).await.unwrap();
        repo.add("arc-10", 1, 1_700_000_200).await.unwrap();
        repo.add("arc-2", 3, 1_700_000_300).await.unwrap();

        let removed = repo.remove_all_for_archive("arc-1").await.unwrap();
        assert_eq!(removed, 2);

        assert!(repo.list_for_archive("arc-1").await.unwrap().is_empty());
        // The id-prefix neighbour and an unrelated archive both survive untouched.
        assert_eq!(repo.list_for_archive("arc-10").await.unwrap().len(), 1);
        assert_eq!(repo.list_for_archive("arc-2").await.unwrap().len(), 1);

        // The per-archive UPDATED_AT field goes too, so the archive can't resurface in /bookmarks.
        let updated = repo.latest_bookmark_per_archive().await.unwrap();
        assert!(!updated.contains_key("arc-1"));
        assert!(updated.contains_key("arc-10"));

        repo.remove("arc-10", 1, 1_700_000_400).await.unwrap();
        repo.remove("arc-2", 3, 1_700_000_500).await.unwrap();
    }

    /// Removing bookmarks for an archive that has none is a no-op, not an error — archive deletion
    /// calls this unconditionally.
    #[tokio::test]
    async fn remove_all_for_archive_is_a_no_op_when_there_are_none() {
        let Some(pool) = test_pool().await else {
            eprintln!("skipping: LANRURUGI_TEST_REDIS_URL not set");
            return;
        };
        let repo = BookmarksRepository::new(pool.clone());
        assert_eq!(
            repo.remove_all_for_archive("arc-never-bookmarked")
                .await
                .unwrap(),
            0
        );
    }

    #[tokio::test]
    async fn list_for_archive_only_returns_that_archives_bookmarks() {
        let Some(pool) = test_pool().await else {
            eprintln!("skipping: LANRURUGI_TEST_REDIS_URL not set");
            return;
        };
        let repo = BookmarksRepository::new(pool.clone());
        let pages = [("archive-a", 1), ("archive-a", 2), ("archive-b", 1)];
        clear_test_archives(&pool, &["archive-a", "archive-b"], &pages).await;

        repo.add("archive-a", 1, 1_700_000_000).await.unwrap();
        repo.add("archive-a", 2, 1_700_000_100).await.unwrap();
        repo.add("archive-b", 1, 1_700_000_200).await.unwrap();

        let mut a_pages: Vec<u32> = repo
            .list_for_archive("archive-a")
            .await
            .unwrap()
            .into_iter()
            .map(|b| b.page)
            .collect();
        a_pages.sort_unstable();
        assert_eq!(a_pages, vec![1, 2]);

        let b_pages: Vec<u32> = repo
            .list_for_archive("archive-b")
            .await
            .unwrap()
            .into_iter()
            .map(|b| b.page)
            .collect();
        assert_eq!(b_pages, vec![1]);

        repo.remove("archive-a", 1, 1_700_000_300).await.unwrap();
        repo.remove("archive-a", 2, 1_700_000_400).await.unwrap();
        repo.remove("archive-b", 1, 1_700_000_500).await.unwrap();
    }

    #[tokio::test]
    async fn latest_bookmark_per_archive_reads_bookmarks_updated_at_not_individual_bookmarked_at() {
        let Some(pool) = test_pool().await else {
            eprintln!("skipping: LANRURUGI_TEST_REDIS_URL not set");
            return;
        };
        let repo = BookmarksRepository::new(pool.clone());
        let pages = [("archive-c", 1), ("archive-c", 2)];
        clear_test_archives(&pool, &["archive-c"], &pages).await;

        // The individual bookmark carries an *earlier* timestamp than the archive-level
        // `bookmarks_updated_at` this same `add` call also writes — proving the sort key comes
        // from the latter, not (as an earlier version of this method worked) the max of every
        // surviving bookmark's own `bookmarked_at`.
        repo.add("archive-c", 1, 1_700_000_100).await.unwrap();
        repo.add("archive-c", 2, 1_700_000_500).await.unwrap();

        let latest = repo.latest_bookmark_per_archive().await.unwrap();
        assert_eq!(latest.get("archive-c"), Some(&1_700_000_500));

        repo.remove("archive-c", 1, 1_700_000_600).await.unwrap();
        repo.remove("archive-c", 2, 1_700_000_700).await.unwrap();
    }

    #[tokio::test]
    async fn remove_bumps_bookmarks_updated_at_even_though_the_deleted_bookmark_was_older() {
        let Some(pool) = test_pool().await else {
            eprintln!("skipping: LANRURUGI_TEST_REDIS_URL not set");
            return;
        };
        let repo = BookmarksRepository::new(pool.clone());
        let pages = [("archive-d", 1), ("archive-d", 2)];
        clear_test_archives(&pool, &["archive-d"], &pages).await;

        repo.add("archive-d", 1, 1_700_000_100).await.unwrap();
        repo.add("archive-d", 2, 1_700_000_200).await.unwrap();

        // Deleting the *older* bookmark still bumps the archive's own `bookmarks_updated_at` past
        // both bookmarks' own `bookmarked_at` values — this is the actual bug report this feature
        // fixes: a `remove` used to leave the sort key untouched (or, if it happened to delete the
        // bookmark holding the max, make it go *backwards*) instead of reflecting that the archive
        // was just interacted with.
        repo.remove("archive-d", 1, 1_700_000_900).await.unwrap();
        let latest = repo.latest_bookmark_per_archive().await.unwrap();
        assert_eq!(latest.get("archive-d"), Some(&1_700_000_900));

        repo.remove("archive-d", 2, 1_700_001_000).await.unwrap();
    }

    #[tokio::test]
    async fn removing_the_last_bookmark_deletes_bookmarks_updated_at_entirely() {
        let Some(pool) = test_pool().await else {
            eprintln!("skipping: LANRURUGI_TEST_REDIS_URL not set");
            return;
        };
        let repo = BookmarksRepository::new(pool.clone());
        let pages = [("archive-e", 1)];
        clear_test_archives(&pool, &["archive-e"], &pages).await;

        repo.add("archive-e", 1, 1_700_000_100).await.unwrap();
        assert!(repo
            .latest_bookmark_per_archive()
            .await
            .unwrap()
            .contains_key("archive-e"));

        repo.remove("archive-e", 1, 1_700_000_200).await.unwrap();
        assert!(!repo
            .latest_bookmark_per_archive()
            .await
            .unwrap()
            .contains_key("archive-e"));
    }

    #[tokio::test]
    async fn set_name_round_trips_and_list_all_joins_it_in() {
        let Some(pool) = test_pool().await else {
            eprintln!("skipping: LANRURUGI_TEST_REDIS_URL not set");
            return;
        };
        let repo = BookmarksRepository::new(pool.clone());
        let pages = [("archive-f", 1)];
        clear_test_archives(&pool, &["archive-f"], &pages).await;

        repo.add("archive-f", 1, 1_700_000_000).await.unwrap();
        // A bookmark saved with no name yet joins as `None` — same "absent means never named"
        // posture as a pre-this-feature bookmark, not a special case.
        let before = repo.list_for_archive("archive-f").await.unwrap();
        assert_eq!(before[0].name, None);

        repo.set_name("archive-f", 1, Some("决战前夜"))
            .await
            .unwrap();
        let named = repo.list_for_archive("archive-f").await.unwrap();
        assert_eq!(named[0].name, Some("决战前夜".to_string()));

        repo.remove("archive-f", 1, 1_700_000_100).await.unwrap();
    }

    #[tokio::test]
    async fn set_name_with_empty_or_none_clears_it() {
        let Some(pool) = test_pool().await else {
            eprintln!("skipping: LANRURUGI_TEST_REDIS_URL not set");
            return;
        };
        let repo = BookmarksRepository::new(pool.clone());
        let pages = [("archive-g", 1), ("archive-g", 2)];
        clear_test_archives(&pool, &["archive-g"], &pages).await;

        repo.add("archive-g", 1, 1_700_000_000).await.unwrap();
        repo.add("archive-g", 2, 1_700_000_000).await.unwrap();
        repo.set_name("archive-g", 1, Some("temp")).await.unwrap();
        repo.set_name("archive-g", 2, Some("temp2")).await.unwrap();

        // `Some("")` clears (matches an explicitly empty string) — same effect as `None`.
        repo.set_name("archive-g", 1, Some("")).await.unwrap();
        repo.set_name("archive-g", 2, None).await.unwrap();

        let all = repo.list_for_archive("archive-g").await.unwrap();
        assert!(all.iter().all(|b| b.name.is_none()));

        repo.remove("archive-g", 1, 1_700_000_100).await.unwrap();
        repo.remove("archive-g", 2, 1_700_000_100).await.unwrap();
    }

    #[tokio::test]
    async fn remove_also_clears_the_bookmarks_own_name() {
        let Some(pool) = test_pool().await else {
            eprintln!("skipping: LANRURUGI_TEST_REDIS_URL not set");
            return;
        };
        let repo = BookmarksRepository::new(pool.clone());
        let pages = [("archive-h", 1)];
        clear_test_archives(&pool, &["archive-h"], &pages).await;

        repo.add("archive-h", 1, 1_700_000_000).await.unwrap();
        repo.set_name("archive-h", 1, Some("will be removed"))
            .await
            .unwrap();
        repo.remove("archive-h", 1, 1_700_000_100).await.unwrap();

        // Re-adding the same (archive_id, page) after a `remove` must not resurrect the old name:
        // it lives in the record `remove` deletes.
        repo.add("archive-h", 1, 1_700_000_200).await.unwrap();
        let resurrected = repo.list_for_archive("archive-h").await.unwrap();
        assert_eq!(resurrected[0].name, None);

        repo.remove("archive-h", 1, 1_700_000_300).await.unwrap();
    }

    /// Writes a pre-031 bookmark: a bare timestamp, with its name in the legacy Hash.
    async fn write_legacy(pool: &Pool, archive_id: &str, page: u32, at: u64, name: Option<&str>) {
        let mut conn = pool.get().await.unwrap();
        let _: () = conn
            .hset(HASH_KEY, field(archive_id, page, false), at.to_string())
            .await
            .unwrap();
        if let Some(name) = name {
            let _: () = conn
                .hset(NAMES_HASH_KEY, field(archive_id, page, false), name)
                .await
                .unwrap();
        }
    }

    async fn raw_record(pool: &Pool, archive_id: &str, page: u32) -> Option<serde_json::Value> {
        let mut conn = pool.get().await.unwrap();
        let raw: Option<String> = conn
            .hget(HASH_KEY, field(archive_id, page, false))
            .await
            .unwrap();
        raw.map(|r| serde_json::from_str(&r).unwrap())
    }

    /// #435 acceptance 15: renaming a bookmark that is gone writes nothing at all.
    #[tokio::test]
    async fn set_name_on_a_missing_bookmark_writes_nothing() {
        let Some(pool) = test_pool().await else {
            eprintln!("skipping: LANRURUGI_TEST_REDIS_URL not set");
            return;
        };
        let repo = BookmarksRepository::new(pool.clone());
        clear_test_archives(&pool, &["gone-a"], &[("gone-a", 3)]).await;
        assert!(!repo.set_name("gone-a", 3, Some("x")).await.unwrap());
        assert_eq!(raw_record(&pool, "gone-a", 3).await, None);
    }

    /// A rename keeps the anchor; an unnamed record has no name key at all; re-adding keeps both.
    #[tokio::test]
    async fn records_keep_their_fields_across_writes() {
        let Some(pool) = test_pool().await else {
            eprintln!("skipping: LANRURUGI_TEST_REDIS_URL not set");
            return;
        };
        let repo = BookmarksRepository::new(pool.clone());
        clear_test_archives(&pool, &["rec-a"], &[("rec-a", 2)]).await;
        let anchor = PageIdentity {
            name: "2.jpg".into(),
            size: Some(9),
            sha1: Some("cd".repeat(20)),
            phash: None,
        };
        repo.put("rec-a", 2, false, 1_700_000_000, None, Some(&anchor))
            .await
            .unwrap();
        let record = raw_record(&pool, "rec-a", 2).await.unwrap();
        assert!(record.get("name").is_none(), "{record}");

        repo.set_name("rec-a", 2, Some("名")).await.unwrap();
        repo.add("rec-a", 2, 1_700_000_500).await.unwrap();
        let read = repo.list_for_archive("rec-a").await.unwrap();
        assert_eq!(read[0].bookmarked_at, 1_700_000_500);
        assert_eq!(read[0].name.as_deref(), Some("名"));
        assert_eq!(read[0].anchor.as_ref(), Some(&anchor));

        repo.set_name("rec-a", 2, None).await.unwrap();
        let record = raw_record(&pool, "rec-a", 2).await.unwrap();
        assert!(record.get("name").is_none(), "cleared, not empty: {record}");

        repo.remove("rec-a", 2, 1_700_000_600).await.unwrap();
    }

    /// #435 acceptance 12: one conversion turns every timestamp into a record with its name,
    /// deletes the names Hash, and then has nothing left to do.
    #[tokio::test]
    async fn convert_pre031_converts_everything_once() {
        let Some(pool) = test_pool().await else {
            eprintln!("skipping: LANRURUGI_TEST_REDIS_URL not set");
            return;
        };
        let repo = BookmarksRepository::new(pool.clone());
        let pages = [("up-a", 1), ("up-a", 2)];
        clear_test_archives(&pool, &["up-a"], &pages).await;
        write_legacy(&pool, "up-a", 1, 1_700_000_001, Some("有名")).await;
        write_legacy(&pool, "up-a", 2, 1_700_000_002, None).await;
        let mut conn = pool.get().await.unwrap();

        let report = repo.convert_pre031().await.unwrap();
        assert!(report.converted >= 2, "{report:?}");
        assert!(report.names_folded >= 1, "{report:?}");

        let named = raw_record(&pool, "up-a", 1).await.unwrap();
        assert_eq!(named["at"], 1_700_000_001u64);
        assert_eq!(named["name"], "有名");
        let unnamed = raw_record(&pool, "up-a", 2).await.unwrap();
        assert!(unnamed.get("name").is_none(), "{unnamed}");
        let names_left: bool = conn.exists(NAMES_HASH_KEY).await.unwrap();
        assert!(!names_left);

        let before = raw_record(&pool, "up-a", 1).await;
        assert_eq!(repo.convert_pre031().await.unwrap().converted, 0);
        assert_eq!(raw_record(&pool, "up-a", 1).await, before, "idempotent");

        repo.remove_all_for_archive("up-a").await.unwrap();
    }
}
