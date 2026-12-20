//! Redis read/write mappers for Archive/Category/Grouping/Stamp, matching the legacy field names
//! and key shapes verified against `~/LANraragi` source (see module docs on `entities.rs` and
//! `redis.rs` for what was checked and why). All operations run against the **archive** logical DB
//! (`RedisDbs::archive`) — Category/Grouping/Stamp share that DB with Archive in the legacy layout,
//! they are not split across the other four logical DBs.
//!
//! Scope note: this module covers the entity CRUD itself. Secondary search-index side effects
//! (`LRR_TITLES`, `INDEX_*`, `LRR_UNTAGGED`, ...) live in `lanrurugi-search` and
//! `lanrurugi-scanner`, which call into this module rather than duplicating its Redis access.

#![allow(clippy::disallowed_methods, reason = "resource-owner: library-write")]

use std::path::Path;

use deadpool_redis::redis::AsyncCommands;
use deadpool_redis::Pool;
use lanrurugi_core::entities::{Archive, Category, ChapterNameEntry, Grouping, Stamp, TocEntry};
use lanrurugi_core::ids::{ArchiveId, CategoryId, StampId, TankId};
use thiserror::Error;

#[derive(Debug, Error)]
pub enum RepositoryError {
    #[error("Redis error: {0}")]
    Redis(#[from] deadpool_redis::redis::RedisError),
    #[error("failed to get a pooled Redis connection: {0}")]
    Pool(#[from] deadpool_redis::PoolError),
    #[error("malformed JSON in Redis field {field:?} for key {key:?}: {source}")]
    Json {
        key: String,
        field: &'static str,
        #[source]
        source: serde_json::Error,
    },
    #[error("malformed JSON in Redis key {key:?}: {source}")]
    JsonValue {
        key: String,
        #[source]
        source: serde_json::Error,
    },
    #[error("{0} {1:?} not found")]
    NotFound(&'static str, String),
    /// The record's stored `tags` value is not the JSON this version writes (written by something
    /// else); replacing it would lose a value nobody has read. Fix or clear the field first.
    #[error("archive {0:?} has an unreadable stored tags value; it was not overwritten")]
    UnreadableTags(String),
    #[error("bookmarks: {0}")]
    Bookmarks(String),
    #[error("parallel hashing task failed: {0}")]
    Concurrency(#[from] lanrurugi_core::concurrency::BlockingTaskError),
    /// A field this codebase now requires on every record (added by a schema change) is absent —
    /// deliberately a hard error, not a silent default: pre-existing Redis data must be migrated
    /// once via the dedicated migration tool before this code path is ever exercised again, rather
    /// than every future reader carrying a permanent "what if this field is missing" fallback.
    #[error("required field {field:?} missing on {kind} {key:?} — run the migration tool")]
    MissingField {
        kind: &'static str,
        key: String,
        field: &'static str,
    },
}

pub type Result<T> = std::result::Result<T, RepositoryError>;

/// Shared shape behind `ArchiveRepository`/`CategoryRepository`/`GroupingRepository`'s own
/// `list_all`: list every key matching `glob`, then fetch+collect each one that still exists by
/// the time its own `get` runs (a key can disappear between the `KEYS` scan and the per-id fetch
/// under concurrent writes — same race tolerated by each repository's own hand-written loop this
/// replaces, not a new behavior).
async fn list_all_by_glob<T, F, Fut>(pool: &Pool, glob: &str, get: F) -> Result<Vec<T>>
where
    F: Fn(String) -> Fut,
    Fut: std::future::Future<Output = Result<Option<T>>>,
{
    let mut conn = pool.get().await?;
    let ids: Vec<String> = conn.keys(glob).await?;
    let mut out = Vec::with_capacity(ids.len());
    for id in ids {
        if let Some(item) = get(id).await? {
            out.push(item);
        }
    }
    Ok(out)
}

/// 40 lowercase-hex-char pattern, matching legacy `$redis->keys('????????????????????????????????????????')`.
pub(crate) const ARCHIVE_KEY_GLOB: &str = "????????????????????????????????????????";

/// A library archive that claims a subscription source. `added_at` is its own `date_added:` —
/// when it entered the library. Every archive carries one; `None` only for a record whose stored
/// tags were never rewritten since an older version wrote it without one.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct HeldSource {
    pub archive_id: String,
    pub added_at: Option<u64>,
}

/// How a revision-chain source is keyed in [`crate::keys::REVISION_SOURCES_KEY`]: no `source:`
/// prefix, no scheme, no `www.`, no trailing slash, lowercase — so a chain entry and a pasted URL
/// for the same gallery land on one field.
pub fn revision_source_key(source: &str) -> String {
    let mut s = source.trim();
    if s.len() >= 7 && s.as_bytes()[..7].eq_ignore_ascii_case(b"source:") {
        s = &s[7..];
    }
    for scheme in ["https://", "http://"] {
        if s.len() >= scheme.len()
            && s.as_bytes()[..scheme.len()].eq_ignore_ascii_case(scheme.as_bytes())
        {
            s = &s[scheme.len()..];
        }
    }
    let s = s.trim_end_matches('/').to_ascii_lowercase();
    s.strip_prefix("www.").map(str::to_string).unwrap_or(s)
}

fn split_ids(held: Option<&str>) -> Vec<String> {
    held.unwrap_or_default()
        .split(',')
        .filter(|id| !id.is_empty())
        .map(str::to_string)
        .collect()
}

#[derive(Clone)]
pub struct ArchiveRepository {
    pool: Pool,
}

impl ArchiveRepository {
    pub fn new(pool: Pool) -> Self {
        Self { pool }
    }

    /// The pool this repository reads and writes, for building a `Library` on the same one.
    pub fn pool(&self) -> &Pool {
        &self.pool
    }

    pub async fn get(&self, id: &ArchiveId) -> Result<Option<Archive>> {
        let mut conn = self.pool.get().await?;
        let exists: bool = conn.exists(id.as_str()).await?;
        if !exists {
            return Ok(None);
        }
        let fields: std::collections::HashMap<String, String> = conn.hgetall(id.as_str()).await?;
        Ok(Some(archive_from_fields(id, fields)?))
    }

    /// Just the `name` field, for callers that need nothing else (naming a served cover): the
    /// whole record carries the ToC, stamps and summary.
    pub async fn name(&self, id: &ArchiveId) -> Result<Option<String>> {
        let mut conn = self.pool.get().await?;
        Ok(conn.hget(id.as_str(), "name").await?)
    }

    /// All archive IDs currently in the database (legacy 40-hex-char key glob).
    pub async fn list_ids(&self) -> Result<Vec<ArchiveId>> {
        let mut conn = self.pool.get().await?;
        let ids: Vec<String> = conn.keys(ARCHIVE_KEY_GLOB).await?;
        Ok(ids.into_iter().map(ArchiveId).collect())
    }

    /// Archives carrying a page patch (`has_patch`), one pipelined `HGET` per archive.
    ///
    /// The settings page's background-program section shows this as the patch count; the sidecar
    /// `.patch.zip` files sit next to each archive, so there is no index to count more cheaply.
    pub async fn count_patched(&self) -> Result<usize> {
        let ids = self.list_ids().await?;
        if ids.is_empty() {
            return Ok(0);
        }
        let mut conn = self.pool.get().await?;
        let mut pipe = redis::pipe();
        for id in &ids {
            pipe.hget(id.as_str(), "has_patch");
        }
        let flags: Vec<Option<String>> = pipe.query_async(&mut conn).await?;
        Ok(flags
            .into_iter()
            .filter(|flag| flag.as_deref() == Some("true"))
            .count())
    }

    pub async fn list_all(&self) -> Result<Vec<Archive>> {
        // One `KEYS` + pipelined `HGETALL`s, a thousand ids per round trip.
        //
        // The generic `list_all_by_glob` below fetches each record with `get()`, which is *two*
        // round trips per archive (`EXISTS` then `HGETALL`) issued one after another — for a
        // 10k-archive library that is 20k sequential round trips on every call (`/archives`, the
        // stats page, backup export, the search index rebuild, …). A pipeline sends all of them
        // at once; an absent key simply answers with an empty hash, which is also why the
        // `EXISTS` check can be dropped rather than pipelined.
        let mut conn = self.pool.get().await?;
        let ids: Vec<String> = conn.keys(ARCHIVE_KEY_GLOB).await?;
        if ids.is_empty() {
            return Ok(Vec::new());
        }
        // In chunks: one pipeline for a whole 100k-archive library outlasts the client's response
        // timeout before Redis has answered every `HGETALL` (found by spec 036's benchmark).
        let mut hashes: Vec<std::collections::HashMap<String, String>> =
            Vec::with_capacity(ids.len());
        for chunk in ids.chunks(1000) {
            let mut pipe = deadpool_redis::redis::pipe();
            for id in chunk {
                pipe.cmd("HGETALL").arg(id);
            }
            let part: Vec<std::collections::HashMap<String, String>> =
                pipe.query_async(&mut conn).await?;
            hashes.extend(part);
        }

        let mut archives = Vec::with_capacity(ids.len());
        for (id, fields) in ids.into_iter().zip(hashes) {
            // A key that disappeared between `KEYS` and the pipeline answers empty — the same
            // "skip it" behavior the per-id `get()` loop had.
            if fields.is_empty() {
                continue;
            }
            archives.push(archive_from_fields(&ArchiveId(id), fields)?);
        }
        Ok(archives)
    }

    /// Every in-library archive's canonical `source:` tag, `source -> [`HeldSource`]` (first archive
    /// wins when several share one). One `KEYS` plus one pipelined `HGET … tags`, cheaper than the
    /// full [`Self::list_all`] a caller would otherwise use.
    ///
    /// The subscription history asks this to answer "did this work arrive?" for rows the download
    /// queue can no longer speak for — its finished rows are swept after
    /// `download_queue_retention_days`, and a deleted row leaves nothing behind at all. There is no
    /// source index (legacy's `LRR_URLMAP` has no equivalent here), so this is a scan.
    ///
    /// Each entry also carries the archive's own `date_added:`, read from the same `tags` string the
    /// scan already has in hand: it is when the work entered the library, which is the time a
    /// catalogued row is about.
    pub async fn held_sources(&self) -> Result<std::collections::HashMap<String, HeldSource>> {
        let mut conn = self.pool.get().await?;
        let ids: Vec<String> = conn.keys(ARCHIVE_KEY_GLOB).await?;
        let mut out = std::collections::HashMap::new();
        for chunk in ids.chunks(500) {
            let mut pipe = deadpool_redis::redis::pipe();
            for id in chunk {
                pipe.cmd("HGET").arg(id).arg("tags");
            }
            let tags: Vec<Option<String>> = pipe.query_async(&mut conn).await?;
            for (id, tags) in chunk.iter().zip(tags) {
                let Some(tags) = tags else { continue };
                let tags = lanrurugi_core::entities::TagList::from_stored(&tags);
                let added_at = tags.iter().find_map(|tag| {
                    tag.tag
                        .strip_prefix("date_added:")
                        .and_then(|v| v.trim().parse::<u64>().ok())
                });
                for tag in tags.names() {
                    let Some(source) = tag.strip_prefix("source:") else {
                        continue;
                    };
                    let source = source.trim();
                    // First archive wins, as this used to: a duplicate of the same source in the
                    // library reports whichever id was indexed first.
                    if source.is_empty() || out.contains_key(source) {
                        continue;
                    }
                    out.insert(
                        source.to_string(),
                        HeldSource {
                            archive_id: id.clone(),
                            added_at,
                        },
                    );
                }
            }
        }
        Ok(out)
    }

    /// Finds the archive whose stored `file` path has `filename` as its basename, if any —
    /// returns only the *first* match. No indexed lookup exists for this (legacy has none either
    /// — `file` is not a secondary Redis index anywhere) so this is a full `list_all` scan;
    /// acceptable given this project's existing library-size assumptions (`list_all` is already
    /// called unconditionally by, e.g., full-library search-index rebuilds).
    ///
    /// Prefer [`Self::find_all_by_filename`] over this when the caller needs to know *whether*
    /// the match was unambiguous — `lanrurugi-backup::import_legacy`'s accuracy requirement means
    /// a caller that silently takes "the first match" when several archives share a basename
    /// (different subdirectories, same filename) can end up attaching a legacy record's metadata
    /// to the wrong file. This method still exists for callers that only ever care about "is
    /// there at least one" and don't need to distinguish ambiguous from unambiguous.
    pub async fn find_by_filename(&self, filename: &str) -> Result<Option<Archive>> {
        Ok(self
            .find_all_by_filename(filename)
            .await?
            .into_iter()
            .next())
    }

    /// Same basename match as [`Self::find_by_filename`], but returns *every* match rather than
    /// just the first — lets a caller detect ambiguity (more than one archive sharing the same
    /// basename in different subdirectories) instead of silently picking one. Used by
    /// `lanrurugi-backup::import_legacy`, whose accuracy requirement means an ambiguous match
    /// must be surfaced, never guessed.
    pub async fn find_all_by_filename(&self, filename: &str) -> Result<Vec<Archive>> {
        let archives = self.list_all().await?;
        // `a.name` (legacy's own `name` field — see `Archive::name`'s own docs) is already the
        // extension-less basename `filename` needs to match against. `Path::new(&a.file
        // ).file_name()` was tried here first but is wrong: `a.file` is the *full disk path*, so
        // its `file_name()` always includes the extension (e.g. "foo.zip"), which can never equal
        // an extension-less legacy `filename` ("foo") — that comparison silently failed for every
        // archive, making this whole basename-fallback path a no-op. Confirmed live via an
        // external code review against a real backup export, 2026-08-29.
        Ok(archives
            .into_iter()
            .filter(|a| a.name == filename)
            .collect())
    }

    /// Finds the archive whose stored `file` path has `filename` as its literal basename
    /// (extension included) — used by `lanrurugi-scanner::pipeline`'s filename-collision check
    /// for `DuplicatePolicy`, where the caller's `intended_filename` is always a real destination
    /// filename (e.g. `"foo.zip"`), not `Archive::name`'s own extension-less form. Do not use
    /// [`Self::find_by_filename`] for this — that method matches `a.name` (extension-less)
    /// on purpose for its own caller (`import_legacy`'s legacy-basename reconciliation), so an
    /// extensioned filename never matches there; confirmed live as the root cause of
    /// `lanrurugi-scanner::pipeline::tests::overwrite_policy_deletes_old_archive_on_filename_collision`
    /// silently never finding its collision target (2026-08-31).
    pub async fn find_by_exact_file_basename(&self, filename: &str) -> Result<Option<Archive>> {
        let archives = self.list_all().await?;
        Ok(archives
            .into_iter()
            .find(|a| Path::new(&a.file).file_name().and_then(|n| n.to_str()) == Some(filename)))
    }

    /// Finds the archive whose stored `file` matches `file` exactly (full path, not just
    /// basename) — used by `lanrurugi-backup::import_legacy`'s id-reconciliation fallback, where
    /// a full-path match is the correct precision level: the two libraries being reconciled are
    /// only guaranteed to share the same *directory tree* (a "same manga folder" precondition),
    /// not that every basename within it is globally unique, so `find_by_filename`'s
    /// basename-only match would risk a false-positive collision across different subdirectories
    /// that this stricter check avoids. Same full-`list_all()`-scan caveat as `find_by_filename`
    /// above applies.
    pub async fn find_by_file_path(&self, file: &str) -> Result<Option<Archive>> {
        let archives = self.list_all().await?;
        Ok(archives.into_iter().find(|a| a.file == file))
    }

    /// Every stored field of `archive`, as written: `None` for an optional field that is absent
    /// (and must not linger from an earlier record).
    fn stored_fields(archive: &Archive) -> Result<Vec<(&'static str, Option<String>)>> {
        let json = |field: &'static str, value: std::result::Result<String, serde_json::Error>| {
            value.map_err(|e| RepositoryError::Json {
                key: archive.id.to_string(),
                field,
                source: e,
            })
        };
        let flag = |b: bool| Some(if b { "true" } else { "false" }.to_string());
        Ok(vec![
            ("name", Some(archive.name.clone())),
            ("title", Some(archive.title.clone())),
            ("file", Some(archive.file.clone())),
            ("tags", Some(archive.tags.to_stored())),
            ("summary", Some(archive.summary.clone())),
            ("arcsize", Some(archive.arcsize.to_string())),
            ("pagecount", Some(archive.pagecount.to_string())),
            ("isnew", flag(archive.isnew)),
            ("progress", Some(archive.lastreadpage.to_string())),
            ("furthest_page", Some(archive.furthest_page.to_string())),
            ("lastreadtime", Some(archive.lastreadtime.to_string())),
            // An entry array: the older `{page: name}` object could not carry a page's identity.
            // Libraries still holding the object are converted at start-up (`upgrade_toc_array`).
            (
                "toc",
                Some(json("toc", serde_json::to_string(&archive.toc))?),
            ),
            (
                "stamps",
                Some(json("stamps", serde_json::to_string(&archive.stamp_ids))?),
            ),
            (
                "corrupted_pages",
                Some(json(
                    "corrupted_pages",
                    serde_json::to_string(&archive.corrupted_pages),
                )?),
            ),
            ("has_patch", flag(archive.has_patch)),
            ("has_duplicate_pages", flag(archive.has_duplicate_pages)),
            ("title_locked", flag(archive.title_locked)),
            ("blake3", archive.blake3.clone()),
            ("primary_source", archive.primary_source.clone()),
            (
                "progress_pages",
                archive.progress_pages.map(|n| n.to_string()),
            ),
            ("thumbhash", archive.thumbhash.clone()),
            (
                "heal_failed_at",
                archive.heal_failed_at.map(|ts| ts.to_string()),
            ),
            ("replaced_at", archive.replaced_at.map(|ts| ts.to_string())),
            (
                "origin",
                match &archive.origin {
                    Some(origin) => Some(json("origin", serde_json::to_string(origin))?),
                    None => None,
                },
            ),
        ])
    }

    /// Creates or fully overwrites an archive record — except reading progress (`progress`,
    /// `lastreadtime`), written only when the record has none yet, and `blake3`/`thumbhash`, never
    /// cleared by a save that does not carry them.
    ///
    /// For a new record, or one replaced as a whole (re-keyed, restored). Changing an existing
    /// record is [`Self::update`]'s: a save from a snapshot puts back whatever another writer changed
    /// since it was read (#302 — clearing `isnew` from a stale snapshot erased the page the reader
    /// had just recorded). Progress is protected here as well, since the reader writes it on its
    /// own at any moment.
    pub async fn create_or_replace(&self, archive: &Archive) -> Result<()> {
        {
            let mut conn = self.pool.get().await?;
            let raw: Option<String> = conn.hget(archive.id.as_str(), "tags").await?;
            if raw.as_deref().is_some_and(unreadable_tags) {
                return Err(RepositoryError::UnreadableTags(archive.id.to_string()));
            }
        }
        let mut archive = std::borrow::Cow::Borrowed(archive);
        if !archive.tags.has_date_added() {
            archive.to_mut().ensure_date_added();
        }
        let archive = archive.as_ref();
        let key = archive.id.as_str();
        // One round trip: a catalogue pass saves thousands of these.
        let mut pipe = deadpool_redis::redis::pipe();
        for (field, value) in Self::stored_fields(archive)? {
            match (field, value) {
                ("progress" | "lastreadtime" | "progress_pages" | "furthest_page", Some(value)) => {
                    pipe.hset_nx(key, field, value).ignore();
                }
                (_, Some(value)) => {
                    pipe.hset(key, field, value).ignore();
                }
                // `replaced_at` and `origin` survive a whole-record rewrite (rekey, restore): history.
                (
                    "blake3" | "thumbhash" | "primary_source" | "progress_pages" | "replaced_at"
                    | "origin",
                    None,
                ) => {}
                // `heal_failed_at`: a fresh catalogue must not inherit an old failure marker.
                (_, None) => {
                    pipe.hdel(key, field).ignore();
                }
            }
        }
        let mut conn = self.pool.get().await?;
        let _: () = pipe.query_async(&mut conn).await?;
        Ok(())
    }

    /// Changes an existing record: under the record's lock, reads it as it is now, applies `change`,
    /// and writes back only the fields that changed. `None` when the record does not exist (or is
    /// deleted meanwhile — never recreated).
    ///
    /// Do slow work before calling this: `change` runs while the lock is held, and every other
    /// writer of this archive waits for it.
    pub async fn update<F>(&self, id: &ArchiveId, change: F) -> Result<Option<Archive>>
    where
        F: FnOnce(&mut Archive),
    {
        self.update_then(id, change, |_, _| async {}).await
    }

    /// [`Self::update`], then `after(before, after)` while the lock is still held, when the record
    /// changed. For what is derived from the record elsewhere (the search index diffs old against
    /// new tags): run after the lock, two changes could reach it in the other order.
    pub async fn update_then<F, A, Fut>(
        &self,
        id: &ArchiveId,
        change: F,
        then: A,
    ) -> Result<Option<Archive>>
    where
        F: FnOnce(&mut Archive),
        A: FnOnce(Archive, Archive) -> Fut,
        Fut: std::future::Future<Output = ()>,
    {
        let _guard = crate::record_lock::lock(&format!("archive:{id}")).await;
        let Some(before) = self.get(id).await? else {
            return Ok(None);
        };
        let mut archive = before.clone();
        change(&mut archive);
        // Only the record being written gets the date, so a stored one without it is filled in.
        archive.ensure_date_added();
        let old = Self::stored_fields(&before)?;
        let new = Self::stored_fields(&archive)?;
        let mut set: Vec<String> = Vec::new();
        let mut unset: Vec<&str> = Vec::new();
        for ((field, was), (_, now)) in old.iter().zip(new.iter()) {
            if was == now {
                continue;
            }
            match now {
                Some(value) => {
                    set.push((*field).to_string());
                    set.push(value.clone());
                }
                None => unset.push(field),
            }
        }
        if set.is_empty() && unset.is_empty() {
            return Ok(Some(archive));
        }
        // Only a record that still exists: one deleted meanwhile must not come back as a hash of
        // just these fields. A `tags` value this version cannot read is never replaced (-1).
        const SCRIPT: &str = "if redis.call('EXISTS', KEYS[1]) == 0 then return 0 end \
            local n = tonumber(ARGV[1]) \
            for i = 2, 2 * n, 2 do \
              if ARGV[i] == 'tags' then \
                local cur = redis.call('HGET', KEYS[1], 'tags') \
                if cur and string.find(cur, '^%s*[^%s%[]') then return -1 end \
              end \
            end \
            for i = 2, 2 * n, 2 do redis.call('HSET', KEYS[1], ARGV[i], ARGV[i + 1]) end \
            for i = 2 * n + 2, #ARGV do redis.call('HDEL', KEYS[1], ARGV[i]) end \
            return 1";
        let mut conn = self.pool.get().await?;
        let script = deadpool_redis::redis::Script::new(SCRIPT);
        let mut invocation = script.prepare_invoke();
        invocation.key(id.as_str()).arg(set.len() / 2);
        for value in &set {
            invocation.arg(value);
        }
        for field in &unset {
            invocation.arg(*field);
        }
        let written: i64 = invocation.invoke_async(&mut conn).await?;
        drop(conn);
        if written == 0 {
            return Ok(None);
        }
        if written < 0 {
            return Err(RepositoryError::UnreadableTags(id.to_string()));
        }
        then(before, archive.clone()).await;
        Ok(Some(archive))
    }

    /// Every archive's `file` field, by id, without loading the records.
    pub async fn stored_files(&self) -> Result<Vec<(ArchiveId, String)>> {
        let mut conn = self.pool.get().await?;
        let ids: Vec<String> = conn.keys(ARCHIVE_KEY_GLOB).await?;
        let mut out = Vec::with_capacity(ids.len());
        for chunk in ids.chunks(500) {
            let mut pipe = deadpool_redis::redis::pipe();
            for id in chunk {
                pipe.cmd("HGET").arg(id).arg("file");
            }
            let files: Vec<Option<String>> = pipe.query_async(&mut conn).await?;
            for (id, file) in chunk.iter().zip(files) {
                if let Some(file) = file {
                    out.push((ArchiveId(id.clone()), file));
                }
            }
        }
        Ok(out)
    }

    /// Every archive's `tags` field exactly as stored, by id: one `KEYS` plus pipelined `HGET`s.
    pub async fn stored_tags(&self) -> Result<std::collections::HashMap<String, String>> {
        self.stored_field("tags").await
    }

    /// Every archive's `toc` field exactly as stored, by id.
    pub async fn stored_tocs(&self) -> Result<std::collections::HashMap<String, String>> {
        self.stored_field("toc").await
    }

    async fn stored_field(&self, field: &str) -> Result<std::collections::HashMap<String, String>> {
        let mut conn = self.pool.get().await?;
        let ids: Vec<String> = conn.keys(ARCHIVE_KEY_GLOB).await?;
        let mut out = std::collections::HashMap::new();
        for chunk in ids.chunks(500) {
            let mut pipe = deadpool_redis::redis::pipe();
            for id in chunk {
                pipe.cmd("HGET").arg(id).arg(field);
            }
            let values: Vec<Option<String>> = pipe.query_async(&mut conn).await?;
            for (id, value) in chunk.iter().zip(values) {
                if let Some(value) = value {
                    out.insert(id.clone(), value);
                }
            }
        }
        Ok(out)
    }

    /// Writes `tags` back in the form [`TagList`] keeps, when the stored text still carries what the
    /// one-value rule drops on every read (a second `date_added:` written by an older version).
    /// [`Self::update`] cannot: before and after read the same. Returns the stored and the kept
    /// tags as comma strings, for the search index; `None` when there was nothing to rewrite.
    /// 033 upgrade: rewrites a `tags` field still in LANraragi's comma shape as the JSON this
    /// version reads, under the record's lock, by the same rules a comma list gets anywhere else.
    /// `auto` is the record's entry in the pre-object `LANRURUGI_AUTO_TAGS` hash: tags it does not
    /// name were typed by a person. `None` when the field is already JSON (or gone); otherwise how
    /// many stored values the rules dropped or merged.
    pub async fn convert_comma_tags(
        &self,
        id: &ArchiveId,
        auto: Option<&str>,
    ) -> Result<Option<usize>> {
        let _guard = crate::record_lock::lock(&format!("archive:{id}")).await;
        let mut conn = self.pool.get().await?;
        let raw: Option<String> = conn.hget(id.as_str(), "tags").await?;
        let Some(raw) = raw.filter(|raw| unreadable_tags(raw)) else {
            return Ok(None);
        };
        let mut tags = lanrurugi_core::entities::TagList::parse(&raw);
        if let Some(auto) = auto {
            let auto: std::collections::HashSet<&str> = auto
                .split(',')
                .map(str::trim)
                .filter(|t| !t.is_empty())
                .collect();
            let manual: std::collections::HashSet<String> = tags
                .names()
                .filter(|tag| !auto.contains(tag) && !lanrurugi_core::entities::is_system_tag(tag))
                .map(str::to_owned)
                .collect();
            tags.set_marks_of(&manual);
        }
        let stored_count = raw.split(',').filter(|t| !t.trim().is_empty()).count();
        let _: () = conn.hset(id.as_str(), "tags", tags.to_stored()).await?;
        Ok(Some(stored_count.saturating_sub(tags.iter().count())))
    }

    /// Rewrites a `toc` field still in the pre-anchor `{page: name}` object shape as the entry array
    /// this version reads, under the record's lock. `false` when it is already an array (or gone).
    pub async fn convert_legacy_toc(&self, id: &ArchiveId) -> Result<bool> {
        let _guard = crate::record_lock::lock(&format!("archive:{id}")).await;
        let mut conn = self.pool.get().await?;
        let raw: Option<String> = conn.hget(id.as_str(), "toc").await?;
        let Some(raw) = raw.filter(|raw| legacy_toc(raw)) else {
            return Ok(false);
        };
        // An object this cannot read is left as stored rather than written back as no chapters: the
        // runtime then logs it on every read, and the pre-upgrade backup still holds it.
        if serde_json::from_str::<std::collections::BTreeMap<String, String>>(&raw).is_err() {
            tracing::error!(archive = %id, "ToC array: unreadable chapter object left as stored");
            return Ok(false);
        }
        let entries = serde_json::to_string(&toc_from_legacy_json(&raw)).map_err(|source| {
            RepositoryError::Json {
                key: id.to_string(),
                field: "toc",
                source,
            }
        })?;
        // Only into a record that still exists: a bare `HSET` would recreate a deleted archive as
        // a hash holding nothing but `toc`.
        const SCRIPT: &str = "if redis.call('EXISTS', KEYS[1]) == 1 then \
            redis.call('HSET', KEYS[1], 'toc', ARGV[1]) return 1 end return 0";
        let written: i64 = deadpool_redis::redis::Script::new(SCRIPT)
            .key(id.as_str())
            .arg(entries)
            .invoke_async(&mut conn)
            .await?;
        Ok(written == 1)
    }

    pub async fn rewrite_stored_tags(&self, id: &ArchiveId) -> Result<Option<(String, String)>> {
        let _guard = crate::record_lock::lock(&format!("archive:{id}")).await;
        let mut conn = self.pool.get().await?;
        let raw: Option<String> = conn.hget(id.as_str(), "tags").await?;
        let Some(raw) = raw else {
            return Ok(None);
        };
        let kept = lanrurugi_core::entities::TagList::from_stored(&raw);
        let stored = lanrurugi_core::entities::TagList::stored_names(&raw).join(",");
        if stored == kept.as_string() {
            return Ok(None);
        }
        const SCRIPT: &str = "if redis.call('EXISTS', KEYS[1]) == 1 then \
            redis.call('HSET', KEYS[1], 'tags', ARGV[1]) return 1 end return 0";
        let written: i64 = deadpool_redis::redis::Script::new(SCRIPT)
            .key(id.as_str())
            .arg(kept.to_stored())
            .invoke_async(&mut conn)
            .await?;
        Ok((written == 1).then(|| (stored, kept.as_string())))
    }

    /// Writes only the `isnew` flag, of a record that still exists; `false` when it does not.
    /// Never a whole-record save: clearing the flag is what the reader does as it opens an archive,
    /// right beside its own progress write (#302).
    pub async fn set_isnew(&self, id: &ArchiveId, isnew: bool) -> Result<bool> {
        const SCRIPT: &str = "if redis.call('EXISTS', KEYS[1]) == 1 then \
            redis.call('HSET', KEYS[1], 'isnew', ARGV[1]) return 1 end return 0";
        let mut conn = self.pool.get().await?;
        let written: i64 = deadpool_redis::redis::Script::new(SCRIPT)
            .key(id.as_str())
            .arg(if isnew { "true" } else { "false" })
            .invoke_async(&mut conn)
            .await?;
        Ok(written == 1)
    }

    /// Writes only the whole-file fingerprint (027 backfill), so a concurrent edit of any other
    /// field is never overwritten by a stale full record.
    /// Only touches a record that still exists: an archive deleted while it was being hashed must
    /// not come back as a hash holding nothing but this field.
    pub async fn set_blake3(&self, id: &ArchiveId, blake3: &str) -> Result<bool> {
        const SCRIPT: &str = "if redis.call('EXISTS', KEYS[1]) == 1 then \
            redis.call('HSET', KEYS[1], 'blake3', ARGV[1]) return 1 end return 0";
        let mut conn = self.pool.get().await?;
        let written: i64 = deadpool_redis::redis::Script::new(SCRIPT)
            .key(id.as_str())
            .arg(blake3)
            .invoke_async(&mut conn)
            .await?;
        Ok(written == 1)
    }

    pub async fn delete(&self, id: &ArchiveId) -> Result<()> {
        if let Ok(Some(chain)) = self.version_history(id).await {
            self.unindex_revision_sources(id, &chain).await?;
        }
        let mut conn = self.pool.get().await?;
        let _: () = conn.del(id.as_str()).await?;
        // Its revision chain is part of the archive's own record and would otherwise outlive it —
        // the same orphan class issue #102 dealt with.
        let _: () = conn
            .del(crate::keys::archive_version_history_key(id.as_str()))
            .await?;
        Ok(())
    }

    /// Stores this archive's revision chain — see `keys::archive_version_history_key` for why it is
    /// kept at all. Written at ingestion from the chain the download plugin itself reported, so it
    /// costs nothing beyond a Redis write.
    pub async fn set_version_history(
        &self,
        id: &ArchiveId,
        entries: &[(String, String)],
    ) -> Result<()> {
        if let Ok(Some(previous)) = self.version_history(id).await {
            self.unindex_revision_sources(id, &previous).await?;
        }
        self.index_revision_sources(id, entries).await?;
        let mut conn = self.pool.get().await?;
        let key = crate::keys::archive_version_history_key(id.as_str());
        if entries.is_empty() {
            let _: () = conn.del(&key).await?;
        } else {
            let payload =
                serde_json::to_string(entries).map_err(|source| RepositoryError::JsonValue {
                    key: key.clone(),
                    source,
                })?;
            let _: () = conn.set(&key, payload).await?;
        }
        Ok(())
    }

    async fn index_revision_sources(
        &self,
        id: &ArchiveId,
        chain: &[(String, String)],
    ) -> Result<()> {
        if chain.is_empty() {
            return Ok(());
        }
        let mut conn = self.pool.get().await?;
        let fields: Vec<String> = chain.iter().map(|(s, _)| revision_source_key(s)).collect();
        let current: Vec<Option<String>> = deadpool_redis::redis::cmd("HMGET")
            .arg(crate::keys::REVISION_SOURCES_KEY)
            .arg(&fields)
            .query_async(&mut conn)
            .await?;
        let mut pipe = deadpool_redis::redis::pipe();
        for (field, held) in fields.iter().zip(current) {
            let mut ids = split_ids(held.as_deref());
            if !ids.iter().any(|held| held == id.as_str()) {
                ids.push(id.as_str().to_string());
            }
            pipe.hset(crate::keys::REVISION_SOURCES_KEY, field, ids.join(","));
        }
        let _: () = pipe.query_async(&mut conn).await?;
        Ok(())
    }

    async fn unindex_revision_sources(
        &self,
        id: &ArchiveId,
        chain: &[(String, String)],
    ) -> Result<()> {
        if chain.is_empty() {
            return Ok(());
        }
        let mut conn = self.pool.get().await?;
        let fields: Vec<String> = chain.iter().map(|(s, _)| revision_source_key(s)).collect();
        let current: Vec<Option<String>> = deadpool_redis::redis::cmd("HMGET")
            .arg(crate::keys::REVISION_SOURCES_KEY)
            .arg(&fields)
            .query_async(&mut conn)
            .await?;
        let mut pipe = deadpool_redis::redis::pipe();
        for (field, held) in fields.iter().zip(current) {
            let ids: Vec<String> = split_ids(held.as_deref())
                .into_iter()
                .filter(|held| held != id.as_str())
                .collect();
            if ids.is_empty() {
                pipe.hdel(crate::keys::REVISION_SOURCES_KEY, field);
            } else {
                pipe.hset(crate::keys::REVISION_SOURCES_KEY, field, ids.join(","));
            }
        }
        let _: () = pipe.query_async(&mut conn).await?;
        Ok(())
    }

    /// Archive ids whose stored revision chain lists each source (any spelling), in input order.
    pub async fn revision_holders(&self, sources: &[String]) -> Result<Vec<Vec<String>>> {
        if sources.is_empty() {
            return Ok(Vec::new());
        }
        let mut conn = self.pool.get().await?;
        let fields: Vec<String> = sources.iter().map(|s| revision_source_key(s)).collect();
        let held: Vec<Option<String>> = deadpool_redis::redis::cmd("HMGET")
            .arg(crate::keys::REVISION_SOURCES_KEY)
            .arg(&fields)
            .query_async(&mut conn)
            .await?;
        Ok(held.iter().map(|ids| split_ids(ids.as_deref())).collect())
    }

    /// Rebuilds [`crate::keys::REVISION_SOURCES_KEY`] from every stored chain. Run once at startup;
    /// returns how many chains were read.
    pub async fn rebuild_revision_index(&self) -> Result<usize> {
        let mut conn = self.pool.get().await?;
        let prefix = crate::keys::archive_version_history_key("");
        let mut keys: Vec<String> = Vec::new();
        {
            let mut iter: deadpool_redis::redis::AsyncIter<String> =
                conn.scan_match(format!("{prefix}*")).await?;
            while let Some(key) = iter.next_item().await {
                keys.push(key?);
            }
        }
        let mut index: std::collections::HashMap<String, Vec<String>> = Default::default();
        for chunk in keys.chunks(500) {
            let payloads: Vec<Option<String>> = deadpool_redis::redis::cmd("MGET")
                .arg(chunk)
                .query_async(&mut conn)
                .await?;
            for (key, payload) in chunk.iter().zip(payloads) {
                let id = key.trim_start_matches(&prefix);
                let Some(chain) =
                    payload.and_then(|p| serde_json::from_str::<Vec<(String, String)>>(&p).ok())
                else {
                    continue;
                };
                for (source, _) in chain {
                    let holders = index.entry(revision_source_key(&source)).or_default();
                    if !holders.iter().any(|held| held == id) {
                        holders.push(id.to_string());
                    }
                }
            }
        }
        let mut pipe = deadpool_redis::redis::pipe();
        pipe.del(crate::keys::REVISION_SOURCES_KEY);
        for (field, ids) in &index {
            pipe.hset(crate::keys::REVISION_SOURCES_KEY, field, ids.join(","));
        }
        let _: () = pipe.query_async(&mut conn).await?;
        Ok(keys.len())
    }

    /// The stored chains for many archives at once, as `(archive_id, chain)` pairs.
    ///
    /// Pipelined into a single round trip because the caller (revision classification) asks about the
    /// whole library: one `GET` per archive would be thousands of round trips for a large library,
    /// and this path runs once per download.
    pub async fn version_histories_for(
        &self,
        ids: &[ArchiveId],
    ) -> Result<Vec<(ArchiveId, Vec<(String, String)>)>> {
        if ids.is_empty() {
            return Ok(Vec::new());
        }
        let mut conn = self.pool.get().await?;
        let mut pipe = deadpool_redis::redis::pipe();
        for id in ids {
            pipe.get(crate::keys::archive_version_history_key(id.as_str()));
        }
        let payloads: Vec<Option<String>> = pipe.query_async(&mut conn).await?;
        let mut out = Vec::with_capacity(payloads.len());
        for (id, payload) in ids.iter().zip(payloads) {
            let Some(p) = payload else { continue };
            let chain: Vec<(String, String)> =
                serde_json::from_str(&p).map_err(|source| RepositoryError::JsonValue {
                    key: crate::keys::archive_version_history_key(id.as_str()),
                    source,
                })?;
            out.push((id.clone(), chain));
        }
        Ok(out)
    }

    /// This archive's stored chain, if any. `None` covers both "never recorded" and "the plugin
    /// reported no history for it" — a caller that needs to tell them apart has no reason to.
    pub async fn version_history(&self, id: &ArchiveId) -> Result<Option<Vec<(String, String)>>> {
        let mut conn = self.pool.get().await?;
        let key = crate::keys::archive_version_history_key(id.as_str());
        let payload: Option<String> = conn.get(&key).await?;
        match payload {
            Some(p) => Ok(Some(serde_json::from_str(&p).map_err(|source| {
                RepositoryError::JsonValue {
                    key: key.clone(),
                    source,
                }
            })?)),
            None => Ok(None),
        }
    }

    /// Reading-progress accessors: legacy stores this as plain fields on the Archive hash, not a
    /// separate entity (verified: `Utils::Database::build_json` reads `progress`/`lastreadtime`
    /// straight off the archive's own hash).
    /// Records the reader's page, with the length of the page list it was counted in when the
    /// caller knows it (`pages`; `None` clears a length left by an earlier save, which no longer
    /// describes this page). Under the record's lock: an [`Self::update`] that moves the page (a
    /// patch's pages dropping out) must not interleave with it.
    pub async fn set_progress(
        &self,
        id: &ArchiveId,
        page: u32,
        pages: Option<u32>,
        read_at_unix: u64,
    ) -> Result<()> {
        let _guard = crate::record_lock::lock(&format!("archive:{id}")).await;
        let mut conn = self.pool.get().await?;
        // The furthest page only rises; progress 0 ("mark as unread") is what clears it. Under the
        // record lock, so two page turns cannot both read the old value.
        let (furthest, previous): (Option<u32>, Option<u32>) = deadpool_redis::redis::cmd("HMGET")
            .arg(id.as_str())
            .arg("furthest_page")
            .arg("progress")
            .query_async(&mut conn)
            .await?;
        let furthest = furthest.unwrap_or(0).max(previous.unwrap_or(0));
        let mut pipe = deadpool_redis::redis::pipe();
        pipe.hset_multiple(
            id.as_str(),
            &[
                ("progress", page.to_string()),
                ("lastreadtime", read_at_unix.to_string()),
            ],
        )
        .ignore();
        if page == 0 {
            pipe.hdel(id.as_str(), "furthest_page").ignore();
        } else {
            pipe.hset(id.as_str(), "furthest_page", furthest.max(page))
                .ignore();
        }
        match pages {
            Some(pages) => pipe.hset(id.as_str(), "progress_pages", pages).ignore(),
            None => pipe.hdel(id.as_str(), "progress_pages").ignore(),
        };
        let _: () = pipe.query_async(&mut conn).await?;
        Ok(())
    }

    /// "Mark as read" / "mark as unread": not a page turn, so no saved page-list length either.
    /// Read is finished just now; unread is never opened, its read time cleared with the rest
    /// (zeros rather than deletes, so a whole-record write's write-if-absent cannot bring them back).
    pub async fn set_read_state(
        &self,
        id: &ArchiveId,
        read: bool,
        pagecount: u32,
        now_unix: u64,
    ) -> Result<()> {
        let _guard = crate::record_lock::lock(&format!("archive:{id}")).await;
        let mut conn = self.pool.get().await?;
        let (page, at) = if read { (pagecount, now_unix) } else { (0, 0) };
        let mut pipe = deadpool_redis::redis::pipe();
        pipe.hset_multiple(
            id.as_str(),
            &[
                ("progress", page.to_string()),
                ("furthest_page", page.to_string()),
                ("lastreadtime", at.to_string()),
            ],
        )
        .ignore();
        pipe.hdel(id.as_str(), "progress_pages").ignore();
        let _: () = pipe.query_async(&mut conn).await?;
        Ok(())
    }

    /// "Start again from page 1": only the current page moves. The furthest page and read time
    /// stay, so the archive is still read and keeps its place in reading history. `furthest` is
    /// written too, for a record saved before `furthest_page` existed.
    pub async fn restart_reading(&self, id: &ArchiveId, furthest: u32) -> Result<()> {
        let _guard = crate::record_lock::lock(&format!("archive:{id}")).await;
        let mut conn = self.pool.get().await?;
        let mut pipe = deadpool_redis::redis::pipe();
        pipe.hset_multiple(
            id.as_str(),
            &[("progress", 1), ("furthest_page", furthest.max(1))],
        )
        .ignore();
        pipe.hdel(id.as_str(), "progress_pages").ignore();
        let _: () = pipe.query_async(&mut conn).await?;
        Ok(())
    }

    pub async fn rename_id(&self, old_id: &ArchiveId, new_id: &ArchiveId) -> Result<()> {
        let mut conn = self.pool.get().await?;
        let _: () = deadpool_redis::redis::cmd("RENAME")
            .arg(old_id.as_str())
            .arg(new_id.as_str())
            .query_async(&mut conn)
            .await?;
        Ok(())
    }
}

/// A stored `tags` value that is neither empty nor the JSON array this version writes.
pub fn unreadable_tags(raw: &str) -> bool {
    let trimmed = raw.trim_start();
    !trimmed.is_empty() && !trimmed.starts_with('[')
}

/// Whether a stored `toc` is still the pre-anchor `{page: name}` object, which only the start-up
/// conversion reads.
pub fn legacy_toc(raw: &str) -> bool {
    raw.trim_start().starts_with('{')
}

/// The stored ToC, an entry array. Anything else reads as no chapters, logged at error level so it
/// reaches the diagnostics capture: the object shape older versions wrote is converted at start-up,
/// before requests, so finding one here means something wrote it since. The stored value is left
/// alone; only a chapter edit replaces it, since `update` writes changed fields only.
fn toc_from_stored(id: &ArchiveId, raw: &str) -> Vec<TocEntry> {
    if raw.trim().is_empty() {
        return Vec::new();
    }
    serde_json::from_str::<Vec<TocEntry>>(raw).unwrap_or_else(|e| {
        tracing::error!(archive = %id, error = %e, legacy = legacy_toc(raw), "unreadable stored toc; shown as none, kept as stored");
        Vec::new()
    })
}

fn toc_from_legacy_json(raw: &str) -> Vec<TocEntry> {
    let Ok(map) = serde_json::from_str::<std::collections::BTreeMap<String, String>>(raw) else {
        return Vec::new();
    };
    let mut entries: Vec<TocEntry> = map
        .into_iter()
        .filter_map(|(page, name)| {
            page.parse().ok().map(|page| TocEntry {
                page,
                name,
                anchor: None,
            })
        })
        .collect();
    entries.sort_by_key(|e| e.page);
    entries
}

fn archive_from_fields(
    id: &ArchiveId,
    mut fields: std::collections::HashMap<String, String>,
) -> Result<Archive> {
    let name = fields.remove("name").unwrap_or_default();
    let title = {
        let t = fields.remove("title").unwrap_or_default();
        if t.trim().is_empty() {
            name.clone()
        } else {
            t
        }
    };
    let stamp_ids: Vec<StampId> = fields
        .get("stamps")
        .and_then(|s| serde_json::from_str(s).ok())
        .unwrap_or_default();
    let corrupted_pages: Vec<String> = fields
        .remove("corrupted_pages")
        .and_then(|s| serde_json::from_str(&s).ok())
        .unwrap_or_default();
    let arcsize = fields.remove("arcsize").unwrap_or_default();
    let pagecount = fields.remove("pagecount").unwrap_or_default();
    let isnew = fields.remove("isnew").unwrap_or_default();
    let progress = fields.remove("progress").unwrap_or_default();
    let lastreadtime = fields.remove("lastreadtime").unwrap_or_default();
    let heal_failed_at = fields.remove("heal_failed_at").and_then(|s| s.parse().ok());
    let has_patch = fields.remove("has_patch").unwrap_or_default() == "true";
    let has_duplicate_pages = fields.remove("has_duplicate_pages").unwrap_or_default() == "true";
    let title_locked = fields.remove("title_locked").unwrap_or_default() == "true";

    Ok(Archive {
        id: id.clone(),
        name,
        title,
        file: fields.remove("file").unwrap_or_default(),
        tags: {
            let raw = fields.remove("tags").unwrap_or_default();
            lanrurugi_core::entities::TagList::try_from_stored(&raw).unwrap_or_else(|e| {
                // An error-level event reaches the diagnostics capture with the archive named.
                tracing::error!(archive = %id, error = %e, "unreadable stored tags; shown as none, kept as stored");
                lanrurugi_core::entities::TagList::default()
            })
        },
        summary: fields.remove("summary").unwrap_or_default(),
        arcsize: arcsize.parse().unwrap_or(0),
        pagecount: pagecount.parse().unwrap_or(0),
        isnew: isnew == "true",
        lastreadpage: progress.parse().unwrap_or(0),
        lastreadtime: lastreadtime.parse().unwrap_or(0),
        thumbhash: fields.remove("thumbhash"),
        toc: fields
            .get("toc")
            .map(|raw| toc_from_stored(id, raw))
            .unwrap_or_default(),
        stamp_ids,
        heal_failed_at,
        replaced_at: fields.remove("replaced_at").and_then(|s| s.parse().ok()),
        corrupted_pages,
        has_patch,
        has_duplicate_pages,
        title_locked,
        blake3: fields.remove("blake3").filter(|v| !v.is_empty()),
        primary_source: fields.remove("primary_source").filter(|v| !v.is_empty()),
        progress_pages: fields.remove("progress_pages").and_then(|v| v.parse().ok()),
        furthest_page: fields
            .remove("furthest_page")
            .and_then(|v| v.parse().ok())
            .unwrap_or(0),
        origin: fields
            .remove("origin")
            .and_then(|v| serde_json::from_str(&v).ok()),
    })
}

/// Categories are `SET_<10-digit-unix-timestamp>` hashes (verified: `Model/Category.pm`).
#[derive(Clone)]
pub struct CategoryRepository {
    pool: Pool,
}

impl CategoryRepository {
    pub fn new(pool: Pool) -> Self {
        Self { pool }
    }

    /// The category bar's order, as ids; empty until someone arranges it.
    pub async fn order(&self) -> Result<Vec<CategoryId>> {
        let mut conn = self.pool.get().await?;
        let ids: Vec<String> = conn.lrange(crate::keys::CATEGORY_ORDER_KEY, 0, -1).await?;
        Ok(ids.into_iter().map(CategoryId).collect())
    }

    /// Replaces the category bar's order.
    pub async fn set_order(&self, ids: &[CategoryId]) -> Result<()> {
        let key = crate::keys::CATEGORY_ORDER_KEY;
        let mut conn = self.pool.get().await?;
        let mut pipe = deadpool_redis::redis::pipe();
        pipe.atomic().del(key);
        if !ids.is_empty() {
            pipe.rpush(key, ids.iter().map(|id| id.0.as_str()).collect::<Vec<_>>());
        }
        let () = pipe.query_async(&mut conn).await?;
        Ok(())
    }

    pub async fn get(&self, catid: &CategoryId) -> Result<Option<Category>> {
        let mut conn = self.pool.get().await?;
        let exists: bool = conn.exists(catid.as_str()).await?;
        if !exists {
            return Ok(None);
        }
        let fields: std::collections::HashMap<String, String> =
            conn.hgetall(catid.as_str()).await?;
        let search = fields.get("search").cloned().filter(|s| !s.is_empty());
        let archives: Vec<ArchiveId> = if search.is_none() {
            fields
                .get("archives")
                .and_then(|raw| serde_json::from_str(raw).ok())
                .unwrap_or_default()
        } else {
            Vec::new()
        };
        // Defaults to `false` rather than hard-erroring on absence, same leniency as `pinned`
        // just above — a legacy LANraragi category hash (e.g. one read via a one-off pool
        // pointed at a foreign legacy Redis instance, `lanrurugi-backup::import_legacy`) never
        // had this LANrurugi-only field at all, and "not guest-visible" is the correct, safe
        // interpretation of that absence, not an error condition.
        let visible_to_guest = fields
            .get("visible_to_guest")
            .map(|v| v == "1")
            .unwrap_or(false);
        Ok(Some(Category {
            catid: catid.clone(),
            name: fields.get("name").cloned().unwrap_or_default(),
            search,
            archives,
            pinned: fields.get("pinned").map(|p| p == "1").unwrap_or(false),
            visible_to_guest,
        }))
    }

    pub async fn list_all(&self) -> Result<Vec<Category>> {
        list_all_by_glob(&self.pool, "SET_??????????", |id| async move {
            self.get(&CategoryId(id)).await
        })
        .await
    }

    /// Every static category a given archive is currently a member of — the reverse-index-backed
    /// replacement for what `get_archive_categories` (`lanrurugi-api`) used to answer by calling
    /// `list_all()` and linearly `.contains()`-checking every category in the library (issue #67).
    /// `SMEMBERS` the small per-archive index set first, then only `get()`s those specific
    /// categories — a handful of targeted Redis round trips instead of one that scales with the
    /// total number of categories in the library regardless of how many actually contain this
    /// archive. Dynamic categories never appear here, matching `save`'s own indexing rule.
    /// Removes `archive_id` from every static category that lists it, and drops its reverse-index
    /// set (issue #102).
    ///
    /// Category membership lives in two places — each Category's own `archives` JSON array and the
    /// `archive_categories:<id>` reverse index — and neither is touched by deleting the archive
    /// record itself, so a deleted archive stays a member: inflated counts and dangling ids. Goes
    /// through `save` for each affected category rather than rewriting the Hash field directly, so
    /// the reverse-index bookkeeping `save` already owns stays the single implementation.
    ///
    /// Returns how many categories actually changed.
    pub async fn remove_archive_from_all(&self, archive_id: &ArchiveId) -> Result<u32> {
        let mut changed = 0u32;
        for category in self.for_archive(archive_id).await? {
            let mut removed = false;
            self.update(&category.catid, |c| {
                let before = c.archives.len();
                c.archives.retain(|a| a != archive_id);
                removed = c.archives.len() != before;
            })
            .await?;
            changed += u32::from(removed);
        }
        // `save` above already prunes this archive's own reverse-index entry for each category it
        // touched; this clears whatever would survive a category that somehow indexed the archive
        // without listing it, so no stale set is left behind either way.
        let mut conn = self.pool.get().await?;
        let _: () = conn
            .del(crate::keys::archive_categories_key(archive_id.as_str()))
            .await?;
        Ok(changed)
    }

    pub async fn for_archive(&self, archive_id: &ArchiveId) -> Result<Vec<Category>> {
        let mut conn = self.pool.get().await?;
        let catids: Vec<String> = conn
            .smembers(crate::keys::archive_categories_key(archive_id.as_str()))
            .await?;
        let mut categories = Vec::with_capacity(catids.len());
        for catid in catids {
            if let Some(category) = self.get(&CategoryId(catid)).await? {
                categories.push(category);
            }
        }
        Ok(categories)
    }

    /// Unconditionally `SADD`s this category into every one of its current members' reverse-index
    /// entries, with no diff-against-previous-state check — used only by
    /// `rebuild::backfill_reverse_indexes`, which needs to (re-)index a category's membership
    /// regardless of whether the category's own stored `archives` field has "changed" from
    /// whatever's already in Redis. `save`'s own diffing can't do this: it diffs the *new* archives
    /// list against `self.get()`'s *current* stored state, which for an already-saved,
    /// never-modified category is identical to what's being "saved" again — every diff comes up
    /// empty and no `SADD` happens, exactly the case (a category saved before this index existed,
    /// re-saved unchanged) this backfill exists to fix. Never `SREM`s anything — a backfill only
    /// ever needs to add missing entries back, not remove stale ones (nothing else in this codebase
    /// can make the index *drop* membership it should still have without going through `save`'s own
    /// correctly-diffed path).
    pub(crate) async fn reindex_archive_membership(&self, category: &Category) -> Result<()> {
        if category.is_dynamic() {
            return Ok(());
        }
        let mut conn = self.pool.get().await?;
        for archive_id in &category.archives {
            let _: () = conn
                .sadd(
                    crate::keys::archive_categories_key(archive_id.as_str()),
                    category.catid.as_str(),
                )
                .await?;
        }
        Ok(())
    }

    /// Creates a new static (non-dynamic) category or overwrites metadata on an existing one.
    ///
    /// Issue #67: also keeps the `archive_id -> [category_id]` reverse index
    /// ([`crate::keys::archive_categories_key`]) in sync — diffed against whatever membership was
    /// previously stored (an extra `get` before the write, only paid on save, not on the much
    /// hotter read path this index exists to speed up) so a caller changing `category.archives`
    /// never has to remember to touch the index separately. A dynamic category (`search` set) is
    /// never indexed here (nor was its previous state, if it was static and just became dynamic —
    /// `old_archives` comes up empty for a dynamic `previous`), matching `get_archive_categories`'s
    /// own `!c.is_dynamic()` filter on the read side.
    /// Writes a new category, or replaces one as a whole. Changing an existing one is
    /// [`Self::update`]'s, so a change made from an older copy cannot undo another (#302).
    pub async fn create_or_replace(&self, category: &Category) -> Result<()> {
        let _guard = crate::record_lock::lock(&format!("category:{}", category.catid)).await;
        self.write(category).await
    }

    /// Changes an existing category under its lock: reads it as it is now, applies `change`, and
    /// writes it back. `None` when it does not exist.
    pub async fn update<F>(&self, catid: &CategoryId, change: F) -> Result<Option<Category>>
    where
        F: FnOnce(&mut Category),
    {
        let _guard = crate::record_lock::lock(&format!("category:{catid}")).await;
        let Some(mut category) = self.get(catid).await? else {
            return Ok(None);
        };
        let before = category.clone();
        change(&mut category);
        if category != before {
            self.write(&category).await?;
        }
        Ok(Some(category))
    }

    async fn write(&self, category: &Category) -> Result<()> {
        let mut conn = self.pool.get().await?;
        let archives_json =
            serde_json::to_string(&category.archives).map_err(|e| RepositoryError::Json {
                key: category.catid.to_string(),
                field: "archives",
                source: e,
            })?;
        // Same `Cow` reasoning as `ArchiveRepository::create_or_replace` above — `category: &Category` already
        // outlives this call, so the text fields don't need deep-copying just to unify with the
        // fields that were already allocating (`archives_json`/the `pinned` bool-to-string).
        let fields: Vec<(&str, std::borrow::Cow<'_, str>)> = vec![
            ("name", category.name.as_str().into()),
            (
                "search",
                category.search.as_deref().unwrap_or_default().into(),
            ),
            ("archives", archives_json.into()),
            ("pinned", if category.pinned { "1" } else { "0" }.into()),
            (
                "visible_to_guest",
                if category.visible_to_guest { "1" } else { "0" }.into(),
            ),
        ];

        let previous = self.get(&category.catid).await?;
        let old_archives: std::collections::HashSet<ArchiveId> = previous
            .filter(|p| !p.is_dynamic())
            .map(|p| p.archives.into_iter().collect())
            .unwrap_or_default();
        let new_archives: std::collections::HashSet<ArchiveId> = if category.is_dynamic() {
            std::collections::HashSet::new()
        } else {
            category.archives.iter().cloned().collect()
        };

        let _: () = conn.hset_multiple(category.catid.as_str(), &fields).await?;

        for removed in old_archives.difference(&new_archives) {
            let _: () = conn
                .srem(
                    crate::keys::archive_categories_key(removed.as_str()),
                    category.catid.as_str(),
                )
                .await?;
        }
        for added in new_archives.difference(&old_archives) {
            let _: () = conn
                .sadd(
                    crate::keys::archive_categories_key(added.as_str()),
                    category.catid.as_str(),
                )
                .await?;
        }
        Ok(())
    }

    pub async fn delete(&self, catid: &CategoryId) -> Result<()> {
        let _guard = crate::record_lock::lock(&format!("category:{catid}")).await;
        let mut conn = self.pool.get().await?;
        // Clear this category's own membership out of every member archive's reverse-index entry
        // before dropping the category hash itself — otherwise a deleted category's ID would keep
        // showing up in `get_archive_categories` responses for archives that were in it (a stale
        // reverse-index entry pointing at a now-nonexistent `SET_*` key).
        if let Some(category) = self.get(catid).await? {
            for archive_id in &category.archives {
                let _: () = conn
                    .srem(
                        crate::keys::archive_categories_key(archive_id.as_str()),
                        catid.as_str(),
                    )
                    .await?;
            }
        }
        let _: () = conn.del(catid.as_str()).await?;
        Ok(())
    }
}

/// Tankoubons are `TANK_<10-digit-timestamp>` **ZSETs** with packed metadata (verified:
/// `Model/Tankoubon.pm`). Metadata members sit at scores 0/-1/-2/-3; archive IDs occupy positive
/// scores 1..N in volume order.
#[derive(Clone)]
pub struct GroupingRepository {
    pool: Pool,
}

const SCORE_NAME: isize = 0;
const SCORE_SUMMARY: isize = -1;
const SCORE_TAGS: isize = -2;
const SCORE_PROGRESS: isize = -3;
/// Additive beyond legacy's own `%TANK_METADATA` layout (`name`/`summary`/`tags`/`progress` only)
/// — see `Grouping::thumbnail_manual`'s own docs for what this tracks.
const SCORE_THUMBNAIL_MANUAL: isize = -4;
/// See `Grouping::thumbnail_source_archive`/`thumbnail_source_page`'s own docs. Always written
/// (matching every other metadata slot's own convention), empty string meaning `None` rather than
/// omitting the zset member entirely — simpler `get`/`save` symmetry than an optional member.
const SCORE_THUMBNAIL_SOURCE_ARCHIVE: isize = -5;
const SCORE_THUMBNAIL_SOURCE_PAGE: isize = -6;
const SCORE_CHAPTER_NAMES: isize = -7;
const SCORE_CREATED_AT: isize = -8;
const SCORE_UPDATED_AT: isize = -9;
/// The tank's own `lastreadtime` — additive beyond legacy, see `Grouping::lastreadtime`.
const SCORE_LASTREADTIME: isize = -10;

impl GroupingRepository {
    pub fn new(pool: Pool) -> Self {
        Self { pool }
    }

    /// Just the name, without reading the member list.
    pub async fn name(&self, tankid: &TankId) -> Result<Option<String>> {
        let mut conn = self.pool.get().await?;
        let members: Vec<String> = conn
            .zrangebyscore(tankid.as_str(), SCORE_NAME, SCORE_NAME)
            .await?;
        Ok(members
            .iter()
            .find_map(|m| m.strip_prefix("name_"))
            .map(str::to_string))
    }

    /// Looks up `id` only when it is shaped like a Tankoubon id (`TANK_…`). The archive and
    /// tankoubon records share Redis and an archive id is a valid Redis key of a different type,
    /// so a caller that accepts either kind of id must check this before calling [`Self::get`].
    pub async fn get_if_tank(&self, id: &str) -> Result<Option<Grouping>> {
        if !id.starts_with("TANK_") {
            return Ok(None);
        }
        self.get(&TankId(id.to_string())).await
    }

    pub async fn get(&self, tankid: &TankId) -> Result<Option<Grouping>> {
        let mut conn = self.pool.get().await?;
        let exists: bool = conn.exists(tankid.as_str()).await?;
        if !exists {
            return Ok(None);
        }

        let metadata_members: Vec<String> = conn
            .zrangebyscore(tankid.as_str(), SCORE_LASTREADTIME, SCORE_NAME)
            .await?;
        let mut name = String::new();
        let mut summary = String::new();
        let mut tags = String::new();
        let mut progress = 0u32;
        let mut thumbnail_manual = false;
        let mut thumbnail_source_archive = None;
        let mut thumbnail_source_page = None;
        let mut chapter_names = String::new();
        let mut created_at = None;
        let mut updated_at = None;
        let mut lastreadtime = None;
        for member in metadata_members {
            if let Some(v) = member.strip_prefix("name_") {
                name = v.to_string();
            } else if let Some(v) = member.strip_prefix("summary_") {
                summary = v.to_string();
            } else if let Some(v) = member.strip_prefix("tags_") {
                tags = v.to_string();
            } else if let Some(v) = member.strip_prefix("progress_") {
                progress = v.parse().unwrap_or(0);
            } else if let Some(v) = member.strip_prefix("thumbnail_manual_") {
                thumbnail_manual = v == "1";
            } else if let Some(v) = member.strip_prefix("thumbnail_source_archive_") {
                thumbnail_source_archive = (!v.is_empty()).then(|| ArchiveId(v.to_string()));
            } else if let Some(v) = member.strip_prefix("thumbnail_source_page_") {
                thumbnail_source_page = v.parse().ok();
            } else if let Some(v) = member.strip_prefix("chapter_names_") {
                chapter_names = v.to_string();
            } else if let Some(v) = member.strip_prefix("created_at_") {
                created_at = v.parse().ok();
            } else if let Some(v) = member.strip_prefix("updated_at_") {
                updated_at = v.parse().ok();
            } else if let Some(v) = member.strip_prefix("lastreadtime_") {
                lastreadtime = v.parse().ok();
            }
        }

        let archive_strs: Vec<String> = conn.zrangebyscore(tankid.as_str(), 1, "+inf").await?;
        let archives: Vec<ArchiveId> = archive_strs.into_iter().map(ArchiveId).collect();

        let chapter_names: Vec<ChapterNameEntry> =
            serde_json::from_str(&chapter_names).unwrap_or_default();

        Ok(Some(Grouping {
            tankid: tankid.clone(),
            name,
            summary,
            tags,
            progress,
            lastreadtime,
            archives,
            thumbnail_manual,
            thumbnail_source_archive,
            thumbnail_source_page,
            chapter_names,
            created_at,
            updated_at,
        }))
    }

    pub async fn list_all(&self) -> Result<Vec<Grouping>> {
        list_all_by_glob(&self.pool, "TANK_??????????", |id| async move {
            self.get(&TankId(id)).await
        })
        .await
    }

    /// Every Tankoubon a given archive is currently a member of — reverse-index-backed, same
    /// reasoning as `CategoryRepository::for_archive` (issue #67).
    pub async fn for_archive(&self, archive_id: &ArchiveId) -> Result<Vec<Grouping>> {
        let mut conn = self.pool.get().await?;
        let tankids: Vec<String> = conn
            .smembers(crate::keys::archive_tankoubons_key(archive_id.as_str()))
            .await?;
        let mut groupings = Vec::with_capacity(tankids.len());
        for tankid in tankids {
            if let Some(grouping) = self.get(&TankId(tankid)).await? {
                groupings.push(grouping);
            }
        }
        Ok(groupings)
    }

    /// Every Tankoubon that lists at least one of `archives`, as tank id → the archives it holds.
    /// One pipeline rather than a round trip per archive: the duplicate scan asks this for a whole
    /// group at once.
    pub async fn holding(
        &self,
        archives: &[String],
    ) -> Result<std::collections::HashMap<String, Vec<String>>> {
        let mut out: std::collections::HashMap<String, Vec<String>> =
            std::collections::HashMap::new();
        if archives.is_empty() {
            return Ok(out);
        }
        let mut conn = self.pool.get().await?;
        let mut pipe = redis::pipe();
        for archive in archives {
            pipe.smembers(crate::keys::archive_tankoubons_key(archive.as_str()));
        }
        let rows: Vec<Vec<String>> = pipe.query_async(&mut conn).await?;
        for (archive, tanks) in archives.iter().zip(rows) {
            for tank in tanks {
                out.entry(tank).or_default().push(archive.clone());
            }
        }
        for members in out.values_mut() {
            members.sort();
            members.dedup();
        }
        Ok(out)
    }

    /// Unconditionally `SADD`s this grouping into every one of its current members' reverse-index
    /// entries — same "backfill needs an undiffed write" reasoning as
    /// `CategoryRepository::reindex_archive_membership`, see that method's own docs.
    pub(crate) async fn reindex_archive_membership(&self, grouping: &Grouping) -> Result<()> {
        let mut conn = self.pool.get().await?;
        for archive_id in &grouping.archives {
            let _: () = conn
                .sadd(
                    crate::keys::archive_tankoubons_key(archive_id.as_str()),
                    grouping.tankid.as_str(),
                )
                .await?;
        }
        Ok(())
    }

    /// Makes `archive`'s reverse-index entry for `tankid` agree with the tank's own member list,
    /// under the tank's lock so a concurrent membership change cannot be undone: present when the
    /// tank lists the archive, absent otherwise (also when the tank is gone). Whether it changed.
    pub async fn resync_reverse_index(&self, tankid: &TankId, archive: &ArchiveId) -> Result<bool> {
        let _guard = crate::record_lock::lock(&format!("tankoubon:{tankid}")).await;
        let listed = self
            .get(tankid)
            .await?
            .is_some_and(|g| g.archives.contains(archive));
        let mut conn = self.pool.get().await?;
        let key = crate::keys::archive_tankoubons_key(archive.as_str());
        let changed: i64 = if listed {
            conn.sadd(&key, tankid.as_str()).await?
        } else {
            conn.srem(&key, tankid.as_str()).await?
        };
        Ok(changed > 0)
    }

    /// Writes metadata members and the ordered archive-membership members in one call. Intended
    /// for create/full-replace; incremental add/remove-one-archive belongs in a higher-level
    /// service that also maintains `LRR_TITLES` (lanrurugi-search).
    ///
    /// Issue #67: also keeps the `archive_id -> [tankoubon_id]` reverse index
    /// ([`crate::keys::archive_tankoubons_key`]) in sync — same diff-against-previous-membership
    /// approach as `CategoryRepository::create_or_replace`, see that method's own docs for the reasoning.
    pub async fn create_or_replace(&self, grouping: &Grouping) -> Result<()> {
        let _guard = crate::record_lock::lock(&format!("tankoubon:{}", grouping.tankid)).await;
        let mut grouping = grouping.clone();
        grouping.tags = lanrurugi_core::entities::without_single_valued_tags(&grouping.tags);
        self.write(&grouping).await
    }

    /// Changes an existing tankoubon under its lock (#302): reads it as it is now, applies
    /// `change`, and writes it back. `None` when it does not exist.
    pub async fn update<F>(&self, tankid: &TankId, change: F) -> Result<Option<Grouping>>
    where
        F: FnOnce(&mut Grouping),
    {
        self.update_then(tankid, change, |_, _| async {}).await
    }

    /// [`Self::update`], then `then(before, after)` under the same lock when it changed — see
    /// [`ArchiveRepository::update_then`].
    pub async fn update_then<F, A, Fut>(
        &self,
        tankid: &TankId,
        change: F,
        then: A,
    ) -> Result<Option<Grouping>>
    where
        F: FnOnce(&mut Grouping),
        A: FnOnce(Grouping, Grouping) -> Fut,
        Fut: std::future::Future<Output = ()>,
    {
        let _guard = crate::record_lock::lock(&format!("tankoubon:{tankid}")).await;
        let Some(mut grouping) = self.get(tankid).await? else {
            return Ok(None);
        };
        let before = grouping.clone();
        change(&mut grouping);
        // Only on the copy being written, so one stored with them is cleaned by any update.
        grouping.tags = lanrurugi_core::entities::without_single_valued_tags(&grouping.tags);
        if grouping != before {
            self.write(&grouping).await?;
            then(before, grouping.clone()).await;
        }
        Ok(Some(grouping))
    }

    async fn write(&self, grouping: &Grouping) -> Result<()> {
        let mut conn = self.pool.get().await?;
        let old_archives: std::collections::HashSet<ArchiveId> = self
            .get(&grouping.tankid)
            .await?
            .map(|p| p.archives.into_iter().collect())
            .unwrap_or_default();

        let mut members: Vec<(isize, String)> = vec![
            (SCORE_NAME, format!("name_{}", grouping.name)),
            (SCORE_SUMMARY, format!("summary_{}", grouping.summary)),
            (SCORE_TAGS, format!("tags_{}", grouping.tags)),
            (SCORE_PROGRESS, format!("progress_{}", grouping.progress)),
            (
                SCORE_LASTREADTIME,
                format!(
                    "lastreadtime_{}",
                    grouping
                        .lastreadtime
                        .map(|v| v.to_string())
                        .unwrap_or_default()
                ),
            ),
            (
                SCORE_THUMBNAIL_MANUAL,
                format!(
                    "thumbnail_manual_{}",
                    if grouping.thumbnail_manual { "1" } else { "0" }
                ),
            ),
            (
                SCORE_THUMBNAIL_SOURCE_ARCHIVE,
                format!(
                    "thumbnail_source_archive_{}",
                    grouping
                        .thumbnail_source_archive
                        .as_ref()
                        .map(|a| a.as_str())
                        .unwrap_or("")
                ),
            ),
            (
                SCORE_THUMBNAIL_SOURCE_PAGE,
                format!(
                    "thumbnail_source_page_{}",
                    grouping
                        .thumbnail_source_page
                        .map(|p| p.to_string())
                        .unwrap_or_default()
                ),
            ),
            (
                SCORE_CHAPTER_NAMES,
                format!(
                    "chapter_names_{}",
                    serde_json::to_string(&grouping.chapter_names).unwrap_or_default()
                ),
            ),
            (
                SCORE_CREATED_AT,
                format!(
                    "created_at_{}",
                    grouping
                        .created_at
                        .map(|v| v.to_string())
                        .unwrap_or_default()
                ),
            ),
            (
                SCORE_UPDATED_AT,
                format!(
                    "updated_at_{}",
                    grouping
                        .updated_at
                        .map(|v| v.to_string())
                        .unwrap_or_default()
                ),
            ),
        ];
        for (i, archive_id) in grouping.archives.iter().enumerate() {
            members.push(((i + 1) as isize, archive_id.to_string()));
        }
        let new_archives: std::collections::HashSet<ArchiveId> =
            grouping.archives.iter().cloned().collect();
        // One MULTI/EXEC: issued as separate awaits, a request cancelled between the DEL and the
        // ZADD (e.g. a superseded progress PUT) left the tankoubon deleted.
        let mut pipe = deadpool_redis::redis::pipe();
        pipe.atomic()
            .del(grouping.tankid.as_str())
            .ignore()
            .zadd_multiple(grouping.tankid.as_str(), &members)
            .ignore();
        for removed in old_archives.difference(&new_archives) {
            pipe.srem(
                crate::keys::archive_tankoubons_key(removed.as_str()),
                grouping.tankid.as_str(),
            )
            .ignore();
        }
        for added in new_archives.difference(&old_archives) {
            pipe.sadd(
                crate::keys::archive_tankoubons_key(added.as_str()),
                grouping.tankid.as_str(),
            )
            .ignore();
        }
        let _: () = pipe.query_async(&mut conn).await?;
        Ok(())
    }

    pub async fn delete(&self, tankid: &TankId) -> Result<()> {
        let _guard = crate::record_lock::lock(&format!("tankoubon:{tankid}")).await;
        let mut conn = self.pool.get().await?;
        // Same "clear the reverse-index entries before dropping the forward key" reasoning as
        // `CategoryRepository::delete`.
        if let Some(grouping) = self.get(tankid).await? {
            for archive_id in &grouping.archives {
                let _: () = conn
                    .srem(
                        crate::keys::archive_tankoubons_key(archive_id.as_str()),
                        tankid.as_str(),
                    )
                    .await?;
            }
        }
        let _: () = conn.del(tankid.as_str()).await?;
        Ok(())
    }

    /// Maps a Tankoubon-global page number to the real member archive it falls in (and that
    /// archive's own local page number), by walking `archives` in order and summing each member's
    /// own `pagecount` — same cumulative-offset approach as the frontend's own
    /// `useTankoubonReading.ts::getArchiveForPage` and this crate's former private
    /// `tankoubons.rs::resolve_global_page` (now a thin caller of this method instead of its own
    /// copy). `archive_index` (0-based) is included alongside the resolved archive/page so a
    /// caller building a chapter-numbered label (e.g. `bookmarks.rs`'s Tankoubon-bookmark listing)
    /// doesn't have to re-walk `archives` a second time just to find the member's own position.
    /// `None` if `global_page` is out of range, including when every member's `pagecount` is `0`
    /// (an archive not yet scanned, or one that's vanished — same tolerance
    /// `TankoubonFullResponse`'s own docs describe for `full_data` silently omitting a missing
    /// member).
    pub async fn resolve_global_page(
        &self,
        archives_repo: &ArchiveRepository,
        archives: &[ArchiveId],
        global_page: u32,
    ) -> Result<Option<(ArchiveId, u32, usize)>> {
        let mut offset = 0u32;
        for (index, id) in archives.iter().enumerate() {
            let pagecount = archives_repo
                .get(id)
                .await?
                .map(|a| a.pagecount)
                .unwrap_or(0);
            if global_page > offset && global_page <= offset + pagecount {
                return Ok(Some((id.clone(), global_page - offset, index)));
            }
            offset += pagecount;
        }
        Ok(None)
    }

    /// The inverse of [`Self::resolve_global_page`]: given a real archive id and that archive's
    /// own local page number, finds every Tankoubon this archive is currently a member of (via
    /// [`Self::for_archive`]) and, for each, the equivalent Tankoubon-global page number and this
    /// member's 0-based position in that Tankoubon's own reading order. An archive can be a member
    /// of more than one Tankoubon (issue #67 — the reverse index this relies on is many-to-many),
    /// so this returns a `Vec`, not a single result; empty when the archive isn't a member of any
    /// Tankoubon. Used by `bookmarks.rs`'s `GET /bookmarks` aggregation to fold a bookmark sitting
    /// on a Tankoubon member into that Tankoubon's own card instead of listing the bare archive.
    pub async fn resolve_local_page(
        &self,
        archives_repo: &ArchiveRepository,
        archive_id: &ArchiveId,
        local_page: u32,
    ) -> Result<Vec<(TankId, u32, usize)>> {
        let mut results = Vec::new();
        for grouping in self.for_archive(archive_id).await? {
            let mut offset = 0u32;
            for (index, id) in grouping.archives.iter().enumerate() {
                if id == archive_id {
                    results.push((grouping.tankid.clone(), offset + local_page, index));
                    break;
                }
                let pagecount = archives_repo
                    .get(id)
                    .await?
                    .map(|a| a.pagecount)
                    .unwrap_or(0);
                offset += pagecount;
            }
        }
        Ok(results)
    }
}

/// Whether `id` is a Tankoubon id rather than an archive id (`TANK_<unix seconds>`).
pub fn is_tank_id(id: &str) -> bool {
    id.starts_with("TANK_")
}

/// The Redis id of a stamp at `page` stamped at `millis` (`STAMPS_<page>_<millis>`).
pub fn stamp_id(page: u32, millis: u64) -> StampId {
    StampId(format!("STAMPS_{page}_{millis}"))
}

/// The millisecond timestamp encoded in a stamp id (`0` when it is not one).
pub fn stamp_millis(stamp_id: &str) -> u64 {
    stamp_id
        .strip_prefix("STAMPS_")
        .and_then(|rest| rest.rsplit_once('_'))
        .and_then(|(_, millis)| millis.parse().ok())
        .unwrap_or(0)
}

/// Stamps are `STAMPS_<page>_<millisecond-timestamp>` hashes (verified: `Model/Stamp.pm`).
#[derive(Clone)]
pub struct StampRepository {
    pool: Pool,
}

impl StampRepository {
    pub fn new(pool: Pool) -> Self {
        Self { pool }
    }

    pub async fn get(&self, stamp_id: &StampId) -> Result<Option<Stamp>> {
        let mut conn = self.pool.get().await?;
        let exists: bool = conn.exists(stamp_id.as_str()).await?;
        if !exists {
            return Ok(None);
        }
        let fields: std::collections::HashMap<String, String> =
            conn.hgetall(stamp_id.as_str()).await?;
        Ok(Some(Stamp {
            stamp_id: stamp_id.clone(),
            content: fields.get("content").cloned().unwrap_or_default(),
            position: fields.get("position").cloned().unwrap_or_default(),
            archive_id: ArchiveId(fields.get("archive_id").cloned().unwrap_or_default()),
            icon: fields.get("icon").cloned().unwrap_or_default(),
            rect: fields.get("rect").cloned().unwrap_or_default(),
            // An unreadable value is treated as never recorded: relocation re-reads the page.
            anchor: fields
                .get("anchor")
                .and_then(|raw| serde_json::from_str(raw).ok()),
        }))
    }

    /// Records which page a stamp sits on (031). Only a stamp that still exists: one deleted
    /// meanwhile must not come back as a hash holding nothing but this field.
    pub async fn set_anchor(
        &self,
        stamp_id: &StampId,
        anchor: &lanrurugi_core::entities::PageIdentity,
    ) -> Result<bool> {
        const SCRIPT: &str = "if redis.call('EXISTS', KEYS[1]) == 1 then \
            redis.call('HSET', KEYS[1], 'anchor', ARGV[1]) return 1 end return 0";
        let json = serde_json::to_string(anchor).map_err(|e| RepositoryError::Json {
            key: stamp_id.to_string(),
            field: "anchor",
            source: e,
        })?;
        let mut conn = self.pool.get().await?;
        let written: i64 = deadpool_redis::redis::Script::new(SCRIPT)
            .key(stamp_id.as_str())
            .arg(json)
            .invoke_async(&mut conn)
            .await?;
        Ok(written == 1)
    }

    /// Writes a stamp hash verbatim under its own (already-known) key, without touching the
    /// owning archive's `stamps` list — used by backup restore, which reconciles that list
    /// separately in one pass (`lanrurugi-backup::restore::relink_stamp_ids`) rather than via
    /// `create`'s incremental read-modify-write per stamp.
    pub async fn restore_raw(&self, stamp: &Stamp) -> Result<()> {
        let mut conn = self.pool.get().await?;
        let anchor = stamp
            .anchor
            .as_ref()
            .and_then(|a| serde_json::to_string(a).ok());
        let mut fields: Vec<(&str, &str)> = vec![
            ("content", &stamp.content),
            ("position", &stamp.position),
            ("archive_id", stamp.archive_id.as_str()),
            ("icon", &stamp.icon),
            ("rect", &stamp.rect),
        ];
        if let Some(anchor) = &anchor {
            fields.push(("anchor", anchor));
        }
        let _: () = conn.hset_multiple(stamp.stamp_id.as_str(), &fields).await?;
        Ok(())
    }

    /// Creates a new stamp for `archive_id`'s page `page` and appends it to that archive's
    /// `stamps` JSON list (legacy `add_stamp`), returning the new stamp's key.
    #[allow(clippy::too_many_arguments)]
    pub async fn create(
        &self,
        archive_id: &ArchiveId,
        page: u32,
        content: &str,
        position: &str,
        icon: &str,
        rect: &str,
        now_millis: u64,
    ) -> Result<StampId> {
        let mut conn = self.pool.get().await?;
        let stamp_id = stamp_id(page, now_millis);

        let fields: Vec<(&str, &str)> = vec![
            ("content", content),
            ("position", position),
            ("archive_id", archive_id.as_str()),
            ("icon", icon),
            ("rect", rect),
        ];
        let _: () = conn.hset_multiple(stamp_id.as_str(), &fields).await?;

        let existing: Option<String> = conn.hget(archive_id.as_str(), "stamps").await?;
        let mut stamps: Vec<StampId> = existing
            .and_then(|raw| serde_json::from_str(&raw).ok())
            .unwrap_or_default();
        stamps.push(stamp_id.clone());
        let stamps_json = serde_json::to_string(&stamps).map_err(|e| RepositoryError::Json {
            key: archive_id.to_string(),
            field: "stamps",
            source: e,
        })?;
        let _: () = conn
            .hset(archive_id.as_str(), "stamps", stamps_json)
            .await?;

        Ok(stamp_id)
    }

    pub async fn update(
        &self,
        stamp_id: &StampId,
        content: Option<&str>,
        position: Option<&str>,
        icon: Option<&str>,
        rect: Option<&str>,
    ) -> Result<()> {
        let mut conn = self.pool.get().await?;
        if let Some(content) = content {
            let _: () = conn.hset(stamp_id.as_str(), "content", content).await?;
        }
        if let Some(position) = position {
            let _: () = conn.hset(stamp_id.as_str(), "position", position).await?;
        }
        if let Some(icon) = icon {
            let _: () = conn.hset(stamp_id.as_str(), "icon", icon).await?;
        }
        if let Some(rect) = rect {
            let _: () = conn.hset(stamp_id.as_str(), "rect", rect).await?;
        }
        Ok(())
    }

    /// Deletes the `STAMPS_*` entities named by `stamp_ids`, without the per-stamp read-modify-write
    /// of the owning archive's `stamps` list that [`delete`](Self::delete) does (issue #102).
    ///
    /// For archive deletion that list is about to disappear with the record, so maintaining it
    /// stamp by stamp is pure overhead. A stamp's own hash is a separate key and does NOT go away
    /// with the archive record, which is how orphaned `STAMPS_*` entities accumulated.
    pub async fn delete_many_raw(&self, stamp_ids: &[StampId]) -> Result<u32> {
        if stamp_ids.is_empty() {
            return Ok(0);
        }
        let mut conn = self.pool.get().await?;
        let keys: Vec<&str> = stamp_ids.iter().map(|s| s.as_str()).collect();
        let removed: u32 = conn.del(keys).await?;
        Ok(removed)
    }

    pub async fn delete(&self, stamp_id: &StampId) -> Result<()> {
        let mut conn = self.pool.get().await?;
        let archive_id: Option<String> = conn.hget(stamp_id.as_str(), "archive_id").await?;
        if let Some(archive_id) = archive_id {
            let existing: Option<String> = conn.hget(&archive_id, "stamps").await?;
            let mut stamps: Vec<StampId> = existing
                .and_then(|raw| serde_json::from_str(&raw).ok())
                .unwrap_or_default();
            stamps.retain(|s| s != stamp_id);
            if let Ok(stamps_json) = serde_json::to_string(&stamps) {
                let _: () = conn.hset(&archive_id, "stamps", stamps_json).await?;
            }
        }
        let _: () = conn.del(stamp_id.as_str()).await?;
        Ok(())
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use lanrurugi_core::entities::TocEntry;

    /// These tests exercise real Redis I/O and are skipped (with a message, not a failure) unless
    /// `LANRURUGI_TEST_REDIS_URL` is set and reachable — CI wires that up via a Redis service
    /// container (T007); locally, point it at a throwaway container.
    async fn test_pool() -> Option<Pool> {
        crate::test_support::test_pool().await
    }

    #[test]
    fn only_the_array_toc_is_read_at_runtime() {
        let id = ArchiveId("0".repeat(40));
        let array = r#"[{"page":3,"name":"c1"}]"#;
        assert!(!legacy_toc(array));
        assert_eq!(toc_from_stored(&id, array).len(), 1);

        let object = r#"{"3":"c1","10":"c2"}"#;
        assert!(legacy_toc(object));
        assert!(toc_from_stored(&id, object).is_empty());
        let converted = toc_from_legacy_json(object);
        assert_eq!(
            converted.iter().map(|e| e.page).collect::<Vec<_>>(),
            [3, 10]
        );
    }

    #[tokio::test]
    async fn converting_a_legacy_toc_neither_clears_nor_recreates() {
        let Some(pool) = test_pool().await else {
            eprintln!("skipping: LANRURUGI_TEST_REDIS_URL not set");
            return;
        };
        let repo = ArchiveRepository::new(pool.clone());
        let mut conn = pool.get().await.unwrap();
        let n = std::time::SystemTime::now()
            .duration_since(std::time::UNIX_EPOCH)
            .unwrap()
            .as_nanos();
        let id = |tag: &str| ArchiveId(format!("{:0>40}", format!("{n}{tag}")));

        let good = id("a");
        let _: () = conn
            .hset(good.as_str(), "toc", r#"{"3":"c1"}"#)
            .await
            .unwrap();
        assert!(repo.convert_legacy_toc(&good).await.unwrap());
        let stored: String = conn.hget(good.as_str(), "toc").await.unwrap();
        assert_eq!(toc_from_stored(&good, &stored).len(), 1);

        // Not `{page: name}` strings: left as stored, not written back as no chapters.
        let odd = id("b");
        let _: () = conn.hset(odd.as_str(), "toc", r#"{"3":5}"#).await.unwrap();
        assert!(!repo.convert_legacy_toc(&odd).await.unwrap());
        let stored: String = conn.hget(odd.as_str(), "toc").await.unwrap();
        assert_eq!(stored, r#"{"3":5}"#);

        // A record that is gone stays gone.
        let gone = id("c");
        assert!(!repo.convert_legacy_toc(&gone).await.unwrap());
        let exists: bool = conn.exists(gone.as_str()).await.unwrap();
        assert!(!exists);

        let _: () = conn.del(&[good.as_str(), odd.as_str()]).await.unwrap();
    }

    #[test]
    fn revision_sources_key_every_spelling_of_one_gallery_alike() {
        let key = revision_source_key("e-hentai.org/g/4360774/1e1aa799fe");
        for spelling in [
            "https://e-hentai.org/g/4360774/1e1aa799fe/",
            "source:http://www.E-Hentai.org/g/4360774/1e1aa799fe",
            "  e-hentai.org/g/4360774/1e1aa799fe/ ",
        ] {
            assert_eq!(revision_source_key(spelling), key, "{spelling}");
        }
    }

    #[tokio::test]
    async fn revision_index_follows_chains_and_deletes() {
        let Some(pool) = test_pool().await else {
            eprintln!("skipping: LANRURUGI_TEST_REDIS_URL not set");
            return;
        };
        let repo = ArchiveRepository::new(pool);
        let old = ArchiveId("7".repeat(40));
        let new = ArchiveId("8".repeat(40));
        let chain = vec![
            ("x.test/g/2/b".to_string(), "2026-11-27".to_string()),
            ("x.test/g/1/a".to_string(), "2026-11-20".to_string()),
        ];
        repo.set_version_history(&old, &chain[1..]).await.unwrap();
        repo.set_version_history(&new, &chain).await.unwrap();
        let holders = repo
            .revision_holders(&[
                "https://x.test/g/1/a/".to_string(),
                "x.test/g/2/b".to_string(),
            ])
            .await
            .unwrap();
        assert_eq!(holders[0].len(), 2);
        assert_eq!(holders[1], vec![new.as_str().to_string()]);

        repo.delete(&old).await.unwrap();
        let holders = repo
            .revision_holders(&["x.test/g/1/a".to_string()])
            .await
            .unwrap();
        assert_eq!(holders[0], vec![new.as_str().to_string()]);

        repo.delete(&new).await.unwrap();
        let holders = repo
            .revision_holders(&["x.test/g/1/a".to_string()])
            .await
            .unwrap();
        assert!(holders[0].is_empty());
    }

    #[tokio::test]
    async fn archive_roundtrip_preserves_all_fields() {
        let Some(pool) = test_pool().await else {
            eprintln!("skipping: LANRURUGI_TEST_REDIS_URL not set");
            return;
        };
        let repo = ArchiveRepository::new(pool);
        let id = ArchiveId("a".repeat(40));
        let archive = Archive {
            id: id.clone(),
            name: "some manga v1".to_string(),
            title: "Some Manga Vol. 1".to_string(),
            file: "/library/some manga v1.zip".to_string(),
            tags: "date_added:1793928516,artist:jane,language:english"
                .to_string()
                .into(),
            summary: "a summary".to_string(),
            arcsize: 123456,
            pagecount: 20,
            isnew: true,
            lastreadpage: 5,
            lastreadtime: 1_700_000_000,
            thumbhash: Some("deadbeef".to_string()),
            toc: vec![TocEntry {
                page: 1,
                name: "Chapter 1".to_string(),
                anchor: None,
            }],
            stamp_ids: vec![],
            heal_failed_at: Some(1_700_000_500),
            replaced_at: None,
            corrupted_pages: vec!["page03.jpg".to_string(), "page07.jpg".to_string()],
            has_patch: true,
            has_duplicate_pages: false,
            title_locked: true,
            blake3: None,
            primary_source: None,
            progress_pages: None,
            furthest_page: 0,
            origin: None,
        };

        repo.create_or_replace(&archive).await.unwrap();
        let fetched = repo.get(&id).await.unwrap().unwrap();
        assert_eq!(fetched, archive);

        repo.delete(&id).await.unwrap();
        assert!(repo.get(&id).await.unwrap().is_none());
    }

    /// The subscription history reads this to answer "when did it enter the library", so the archive
    /// id and its own `date_added:` both have to survive the scan — and an archive stored without
    /// one gets one on the way in.
    #[tokio::test]
    async fn held_sources_reports_the_archive_and_when_it_entered() {
        let Some(pool) = test_pool().await else {
            eprintln!("skipping: LANRURUGI_TEST_REDIS_URL not set");
            return;
        };
        let repo = ArchiveRepository::new(pool);
        let dated = ArchiveId("5".repeat(40));
        let undated = ArchiveId("6".repeat(40));
        let mut dated_archive = minimal_archive(&dated, 1);
        dated_archive.tags = "source:e-hentai.org/g/1/abc,date_added:1793928516"
            .to_string()
            .into();
        let mut undated_archive = minimal_archive(&undated, 1);
        undated_archive.tags = "source:e-hentai.org/g/2/def,artist:x".to_string().into();
        repo.create_or_replace(&dated_archive).await.unwrap();
        repo.create_or_replace(&undated_archive).await.unwrap();

        let held = repo.held_sources().await.unwrap();
        assert_eq!(
            held.get("e-hentai.org/g/1/abc"),
            Some(&HeldSource {
                archive_id: dated.as_str().to_string(),
                added_at: Some(1_793_928_516),
            })
        );
        // Stored without one, the archive was given a `date_added:` on the way in.
        assert!(held
            .get("e-hentai.org/g/2/def")
            .is_some_and(|h| h.added_at.is_some()));

        repo.delete(&dated).await.unwrap();
        repo.delete(&undated).await.unwrap();
    }

    /// #302: a whole-record save from a snapshot taken before a progress write must not put the
    /// old progress back, and clearing `isnew` touches nothing else.
    #[tokio::test]
    async fn a_stale_save_or_an_isnew_change_keeps_the_progress_written_meanwhile() {
        let Some(pool) = test_pool().await else {
            eprintln!("skipping: LANRURUGI_TEST_REDIS_URL not set");
            return;
        };
        let repo = ArchiveRepository::new(pool);
        let id = ArchiveId("3".repeat(40));
        let archive = Archive {
            id: id.clone(),
            name: "n".into(),
            title: "t".into(),
            file: "/x.zip".into(),
            tags: lanrurugi_core::entities::TagList::default(),
            summary: String::new(),
            arcsize: 1,
            pagecount: 10,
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
        };
        repo.create_or_replace(&archive).await.unwrap();

        // The reader's interleaving: a snapshot is read, the first page is saved, and then the
        // snapshot is written back with only `isnew` changed.
        let mut stale = repo.get(&id).await.unwrap().unwrap();
        repo.set_progress(&id, 1, None, 1_794_797_658)
            .await
            .unwrap();
        stale.isnew = false;
        repo.create_or_replace(&stale).await.unwrap();
        let after = repo.get(&id).await.unwrap().unwrap();
        assert_eq!((after.lastreadpage, after.lastreadtime), (1, 1_794_797_658));
        assert!(!after.isnew);

        // The narrow flag write leaves progress alone too, and never recreates a deleted record.
        repo.set_progress(&id, 4, None, 1_794_800_000)
            .await
            .unwrap();
        assert!(repo.set_isnew(&id, true).await.unwrap());
        let after = repo.get(&id).await.unwrap().unwrap();
        assert_eq!((after.lastreadpage, after.isnew), (4, true));
        repo.delete(&id).await.unwrap();
        assert!(!repo.set_isnew(&id, false).await.unwrap());
        assert!(repo.get(&id).await.unwrap().is_none());
    }

    /// #302: concurrent changes to one record all land, only changed fields are written, a field
    /// set to `None` is removed, and a deleted record is never recreated.
    #[tokio::test]
    async fn concurrent_updates_all_land_and_a_deleted_record_stays_deleted() {
        let Some(pool) = test_pool().await else {
            eprintln!("skipping: LANRURUGI_TEST_REDIS_URL not set");
            return;
        };
        let repo = ArchiveRepository::new(pool.clone());
        // Distinctive: tests share one Redis, and this one deletes its record at the end.
        let id = ArchiveId("302a".repeat(10));
        repo.create_or_replace(&Archive {
            id: id.clone(),
            name: "n".into(),
            title: "t".into(),
            file: "/x.zip".into(),
            tags: lanrurugi_core::entities::TagList::default(),
            summary: String::new(),
            arcsize: 1,
            pagecount: 10,
            isnew: true,
            lastreadpage: 0,
            lastreadtime: 0,
            thumbhash: None,
            toc: vec![],
            stamp_ids: vec![],
            heal_failed_at: Some(5),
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

        // Twenty writers each append their own tag; with whole-record writes from snapshots most
        // of them would be lost.
        let writers = (0..20).map(|i| {
            let repo = repo.clone();
            let id = id.clone();
            tokio::spawn(async move {
                repo.update(&id, |a| {
                    a.tags.merge_from(&format!("t{i}"));
                })
                .await
                .unwrap()
            })
        });
        for writer in writers {
            assert!(writer.await.unwrap().is_some());
        }
        // Progress written outside `update` is not touched by one that does not change it.
        repo.set_progress(&id, 3, None, 1_794_797_658)
            .await
            .unwrap();
        repo.update(&id, |a| a.heal_failed_at = None).await.unwrap();
        let after = repo.get(&id).await.unwrap().unwrap();
        // The 20 written by the racing updates, plus the `date_added:` every record carries.
        assert_eq!(after.tags.as_string().split(',').count(), 21);
        assert_eq!((after.lastreadpage, after.lastreadtime), (3, 1_794_797_658));
        assert_eq!(after.heal_failed_at, None);
        let mut conn = pool.get().await.unwrap();
        let marker: Option<String> = conn.hget(id.as_str(), "heal_failed_at").await.unwrap();
        assert_eq!(marker, None);

        repo.delete(&id).await.unwrap();
        assert!(repo
            .update(&id, |a| a.title = "back".into())
            .await
            .unwrap()
            .is_none());
        let exists: bool = conn.exists(id.as_str()).await.unwrap();
        assert!(!exists);
    }

    /// #302: two members added to one category at once are both kept.
    #[tokio::test]
    async fn concurrent_category_adds_are_both_kept() {
        let Some(pool) = test_pool().await else {
            eprintln!("skipping: LANRURUGI_TEST_REDIS_URL not set");
            return;
        };
        let repo = CategoryRepository::new(pool);
        let catid = CategoryId("SET_3020000001".into());
        repo.create_or_replace(&Category {
            catid: catid.clone(),
            name: "c".into(),
            search: None,
            archives: vec![],
            pinned: false,
            visible_to_guest: false,
        })
        .await
        .unwrap();
        let adds = (0..10).map(|i| {
            let repo = repo.clone();
            let catid = catid.clone();
            tokio::spawn(async move {
                repo.update(&catid, |c| {
                    c.archives.push(ArchiveId(format!("{:040x}", 0x302b00 + i)))
                })
                .await
                .unwrap()
            })
        });
        for add in adds {
            add.await.unwrap();
        }
        assert_eq!(repo.get(&catid).await.unwrap().unwrap().archives.len(), 10);
        repo.delete(&catid).await.unwrap();
        assert!(repo
            .update(&catid, |c| c.name = "x".into())
            .await
            .unwrap()
            .is_none());
    }

    /// 027: the fingerprint survives a save that does not carry it (every whole-record writer that
    /// predates it), and the backfill never resurrects a deleted record.
    #[tokio::test]
    async fn the_fingerprint_is_written_alone_and_never_cleared_by_a_save() {
        let Some(pool) = test_pool().await else {
            eprintln!("skipping: LANRURUGI_TEST_REDIS_URL not set");
            return;
        };
        let repo = ArchiveRepository::new(pool);
        let id = ArchiveId("b3".repeat(20));
        let mut archive = Archive {
            id: id.clone(),
            name: "n".into(),
            title: "t".into(),
            file: "/library/n.zip".into(),
            tags: lanrurugi_core::entities::TagList::default(),
            summary: String::new(),
            arcsize: 1,
            pagecount: 1,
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
        };
        repo.create_or_replace(&archive).await.unwrap();
        assert!(repo.set_blake3(&id, &"ab".repeat(32)).await.unwrap());
        archive.title = "edited".into();
        repo.create_or_replace(&archive).await.unwrap();
        let fetched = repo.get(&id).await.unwrap().unwrap();
        assert_eq!(fetched.title, "edited");
        assert_eq!(fetched.blake3.as_deref(), Some("ab".repeat(32).as_str()));

        repo.delete(&id).await.unwrap();
        assert!(!repo.set_blake3(&id, &"cd".repeat(32)).await.unwrap());
        assert!(repo.get(&id).await.unwrap().is_none());
    }

    #[tokio::test]
    async fn grouping_roundtrip_preserves_order_and_metadata() {
        let Some(pool) = test_pool().await else {
            eprintln!("skipping: LANRURUGI_TEST_REDIS_URL not set");
            return;
        };
        let repo = GroupingRepository::new(pool);
        let tankid = TankId("TANK_1700000000".to_string());
        let grouping = Grouping {
            tankid: tankid.clone(),
            name: "My Series".to_string(),
            summary: "series summary".to_string(),
            tags: "series:my series".to_string(),
            progress: 42,
            // Round-trips through the metadata member at score -10, not a struct field of its own.
            lastreadtime: Some(1_700_000_123),
            archives: vec![
                ArchiveId("b".repeat(40)),
                ArchiveId("c".repeat(40)),
                ArchiveId("d".repeat(40)),
            ],
            thumbnail_manual: true,
            thumbnail_source_archive: Some(ArchiveId("c".repeat(40))),
            thumbnail_source_page: Some(7),
            chapter_names: Default::default(),
            created_at: None,
            updated_at: None,
        };

        repo.create_or_replace(&grouping).await.unwrap();
        let fetched = repo.get(&tankid).await.unwrap().unwrap();
        assert_eq!(fetched, grouping);

        repo.delete(&tankid).await.unwrap();
        assert!(repo.get(&tankid).await.unwrap().is_none());
    }

    /// Issue #102: deleting an archive must drop it from every category that lists it, and clear
    /// its reverse index — otherwise categories keep dangling member ids and inflated counts.
    #[tokio::test]
    async fn remove_archive_from_all_prunes_membership_and_reverse_index() {
        let Some(pool) = test_pool().await else {
            eprintln!("skipping: LANRURUGI_TEST_REDIS_URL not set");
            return;
        };
        let repo = CategoryRepository::new(pool.clone());
        let doomed = ArchiveId("d".repeat(40));
        let kept = ArchiveId("k".repeat(40));
        let in_both = CategoryId("SET_1700000101".to_string());
        let only_kept = CategoryId("SET_1700000102".to_string());

        repo.create_or_replace(&Category {
            catid: in_both.clone(),
            name: "Both".to_string(),
            search: None,
            archives: vec![doomed.clone(), kept.clone()],
            pinned: false,
            visible_to_guest: false,
        })
        .await
        .unwrap();
        repo.create_or_replace(&Category {
            catid: only_kept.clone(),
            name: "Untouched".to_string(),
            search: None,
            archives: vec![kept.clone()],
            pinned: false,
            visible_to_guest: false,
        })
        .await
        .unwrap();

        assert_eq!(repo.remove_archive_from_all(&doomed).await.unwrap(), 1);

        // Dropped from the category it belonged to, without disturbing the other member.
        let after = repo.get(&in_both).await.unwrap().unwrap();
        assert_eq!(after.archives, vec![kept.clone()]);
        // A category it was never in is left entirely alone.
        assert_eq!(
            repo.get(&only_kept).await.unwrap().unwrap().archives,
            vec![kept.clone()]
        );
        // Reverse index gone, so `for_archive` can't resurrect the membership.
        assert!(repo.for_archive(&doomed).await.unwrap().is_empty());
        assert_eq!(repo.for_archive(&kept).await.unwrap().len(), 2);

        repo.delete(&in_both).await.unwrap();
        repo.delete(&only_kept).await.unwrap();
    }

    #[tokio::test]
    async fn category_roundtrip_static_and_dynamic() {
        let Some(pool) = test_pool().await else {
            eprintln!("skipping: LANRURUGI_TEST_REDIS_URL not set");
            return;
        };
        let repo = CategoryRepository::new(pool);
        let catid = CategoryId("SET_1700000001".to_string());
        let category = Category {
            catid: catid.clone(),
            name: "Favorites".to_string(),
            search: None,
            archives: vec![ArchiveId("e".repeat(40))],
            pinned: true,
            visible_to_guest: true,
        };
        repo.create_or_replace(&category).await.unwrap();
        assert_eq!(repo.get(&catid).await.unwrap().unwrap(), category);

        let dyn_catid = CategoryId("SET_1700000002".to_string());
        let dynamic = Category {
            catid: dyn_catid.clone(),
            name: "Recently added".to_string(),
            search: Some("date_added:*".to_string()),
            archives: vec![],
            pinned: false,
            visible_to_guest: false,
        };
        repo.create_or_replace(&dynamic).await.unwrap();
        let fetched = repo.get(&dyn_catid).await.unwrap().unwrap();
        assert!(fetched.is_dynamic());
        assert!(fetched.archives.is_empty());

        repo.delete(&catid).await.unwrap();
        repo.delete(&dyn_catid).await.unwrap();
    }

    /// Issue #102: a stamp's `STAMPS_*` hash is its own key and does NOT disappear with the
    /// archive record, so archive deletion has to clear them explicitly or they pile up as
    /// orphans. `delete_many_raw` skips the per-stamp rewrite of the owning archive's `stamps`
    /// list that `delete` does — that list is about to vanish with the record anyway.
    /// The chain has to survive exactly as written, because a later check decides "is this an older
    /// revision of something held?" from it without asking the source again.
    #[tokio::test]
    async fn a_stored_revision_chain_reads_back_and_dies_with_its_archive() {
        let Some(pool) = test_pool().await else {
            eprintln!("skipping: LANRURUGI_TEST_REDIS_URL not set");
            return;
        };
        let repo = ArchiveRepository::new(pool);
        let id = ArchiveId("0".repeat(40));
        let chain = vec![
            (
                "e-hentai.org/g/1/aaaaaaaaaa".to_string(),
                "2026-10-01T00:00:00Z".to_string(),
            ),
            (
                "e-hentai.org/g/2/bbbbbbbbbb".to_string(),
                "2026-10-02T00:00:00Z".to_string(),
            ),
        ];
        repo.set_version_history(&id, &chain).await.unwrap();

        assert_eq!(
            repo.version_history(&id).await.unwrap(),
            Some(chain.clone())
        );
        let batch = repo
            .version_histories_for(std::slice::from_ref(&id))
            .await
            .unwrap();
        assert_eq!(batch, vec![(id.clone(), chain)]);

        // An empty chain clears the record rather than storing `[]`, and deletion takes it with the
        // archive — a chain outliving its archive would be the orphan class issue #102 dealt with.
        repo.set_version_history(&id, &[]).await.unwrap();
        assert!(repo.version_history(&id).await.unwrap().is_none());
        repo.set_version_history(&id, &[("a".to_string(), "b".to_string())])
            .await
            .unwrap();
        repo.delete(&id).await.unwrap();
        assert!(repo.version_history(&id).await.unwrap().is_none());
    }

    #[tokio::test]
    async fn delete_many_raw_drops_stamp_entities_without_touching_the_archive() {
        let Some(pool) = test_pool().await else {
            eprintln!("skipping: LANRURUGI_TEST_REDIS_URL not set");
            return;
        };
        let archive_repo = ArchiveRepository::new(pool.clone());
        let stamp_repo = StampRepository::new(pool);
        let archive_id = ArchiveId("a7".repeat(20));
        let archive = Archive {
            id: archive_id.clone(),
            name: "n".to_string(),
            title: "t".to_string(),
            file: "/x.zip".to_string(),
            tags: lanrurugi_core::entities::TagList::default(),
            summary: String::new(),
            arcsize: 1,
            pagecount: 10,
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
        };
        archive_repo.create_or_replace(&archive).await.unwrap();

        let a = stamp_repo
            .create(
                &archive_id,
                1,
                "one",
                "0,0",
                "A",
                "0,0,1,1,tl,#000",
                1_700_000_001_000,
            )
            .await
            .unwrap();
        let b = stamp_repo
            .create(
                &archive_id,
                2,
                "two",
                "0,0",
                "B",
                "0,0,1,1,tl,#000",
                1_700_000_002_000,
            )
            .await
            .unwrap();

        assert_eq!(
            stamp_repo
                .delete_many_raw(&[a.clone(), b.clone()])
                .await
                .unwrap(),
            2
        );
        assert!(stamp_repo.get(&a).await.unwrap().is_none());
        assert!(stamp_repo.get(&b).await.unwrap().is_none());

        archive_repo.delete(&archive_id).await.unwrap();
    }

    /// Called unconditionally on archive deletion, so an archive with no stamps must be fine.
    #[tokio::test]
    async fn delete_many_raw_is_a_no_op_for_an_empty_list() {
        let Some(pool) = test_pool().await else {
            eprintln!("skipping: LANRURUGI_TEST_REDIS_URL not set");
            return;
        };
        let stamp_repo = StampRepository::new(pool);
        assert_eq!(stamp_repo.delete_many_raw(&[]).await.unwrap(), 0);
    }

    #[tokio::test]
    async fn stamp_create_links_to_archive_and_delete_unlinks() {
        let Some(pool) = test_pool().await else {
            eprintln!("skipping: LANRURUGI_TEST_REDIS_URL not set");
            return;
        };
        let archive_repo = ArchiveRepository::new(pool.clone());
        let stamp_repo = StampRepository::new(pool);

        let archive_id = ArchiveId("f".repeat(40));
        let archive = Archive {
            id: archive_id.clone(),
            name: "n".to_string(),
            title: "t".to_string(),
            file: "/x.zip".to_string(),
            tags: lanrurugi_core::entities::TagList::default(),
            summary: String::new(),
            arcsize: 1,
            pagecount: 10,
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
        };
        archive_repo.create_or_replace(&archive).await.unwrap();

        let stamp_id = stamp_repo
            .create(
                &archive_id,
                3,
                "hello",
                "10,20",
                "🎯",
                "10,20,30,40,tl,#ff0000",
                1_700_000_000_000,
            )
            .await
            .unwrap();
        assert_eq!(stamp_id.as_str(), "STAMPS_3_1700000000000");

        let fetched = stamp_repo.get(&stamp_id).await.unwrap().unwrap();
        assert_eq!(fetched.content, "hello");
        assert_eq!(fetched.archive_id, archive_id);
        assert_eq!(fetched.page(), Some(3));
        assert_eq!(fetched.icon, "🎯");
        assert_eq!(fetched.rect, "10,20,30,40,tl,#ff0000");

        let updated_archive = archive_repo.get(&archive_id).await.unwrap().unwrap();
        assert_eq!(updated_archive.stamp_ids, vec![stamp_id.clone()]);

        stamp_repo.delete(&stamp_id).await.unwrap();
        assert!(stamp_repo.get(&stamp_id).await.unwrap().is_none());
        let final_archive = archive_repo.get(&archive_id).await.unwrap().unwrap();
        assert!(final_archive.stamp_ids.is_empty());

        archive_repo.delete(&archive_id).await.unwrap();
    }

    fn minimal_archive(id: &ArchiveId, pagecount: u32) -> Archive {
        Archive {
            id: id.clone(),
            name: id.as_str().to_string(),
            title: id.as_str().to_string(),
            file: format!("/x/{}.zip", id.as_str()),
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

    /// `resolve_global_page`/`resolve_local_page` are the mapping this crate now offers so a
    /// Tankoubon can be addressed by a single global page number end to end (bookmarks/stamps
    /// placed while reading a Tankoubon as one concatenated book — issue #97's own follow-on) —
    /// covers both directions plus their edge cases: a page landing on the boundary between two
    /// members, out-of-range in both directions, a zero-`pagecount` member (not yet scanned) being
    /// skipped over rather than treated as a valid 0-length range, and an archive that's a member
    /// of more than one Tankoubon (issue #67's own many-to-many reverse index).
    #[tokio::test]
    async fn resolve_global_and_local_page_round_trip_across_tankoubon_members() {
        let Some(pool) = test_pool().await else {
            eprintln!("skipping: LANRURUGI_TEST_REDIS_URL not set");
            return;
        };
        let archives_repo = ArchiveRepository::new(pool.clone());
        let groupings_repo = GroupingRepository::new(pool);

        let a1 = ArchiveId("1".repeat(40));
        let a2 = ArchiveId("2".repeat(40));
        let a3_unscanned = ArchiveId("3".repeat(40));
        let a4 = ArchiveId("4".repeat(40));
        archives_repo
            .create_or_replace(&minimal_archive(&a1, 5))
            .await
            .unwrap();
        archives_repo
            .create_or_replace(&minimal_archive(&a2, 3))
            .await
            .unwrap();
        archives_repo
            .create_or_replace(&minimal_archive(&a3_unscanned, 0))
            .await
            .unwrap();
        archives_repo
            .create_or_replace(&minimal_archive(&a4, 4))
            .await
            .unwrap();

        let tankid = TankId("TANK_1700000010".to_string());
        let grouping = Grouping {
            tankid: tankid.clone(),
            name: "Series".to_string(),
            summary: String::new(),
            tags: String::new(),
            progress: 0,
            lastreadtime: None,
            archives: vec![a1.clone(), a2.clone(), a3_unscanned.clone(), a4.clone()],
            thumbnail_manual: false,
            thumbnail_source_archive: None,
            thumbnail_source_page: None,
            chapter_names: Default::default(),
            created_at: None,
            updated_at: None,
        };
        groupings_repo.create_or_replace(&grouping).await.unwrap();

        // Global pages 1-5 -> a1 (pagecount 5), local pages 1-5.
        assert_eq!(
            groupings_repo
                .resolve_global_page(&archives_repo, &grouping.archives, 1)
                .await
                .unwrap(),
            Some((a1.clone(), 1, 0))
        );
        assert_eq!(
            groupings_repo
                .resolve_global_page(&archives_repo, &grouping.archives, 5)
                .await
                .unwrap(),
            Some((a1.clone(), 5, 0))
        );
        // Global page 6 is the first page of a2 (the boundary right after a1 ends) — not off-by-one
        // into a1's own range.
        assert_eq!(
            groupings_repo
                .resolve_global_page(&archives_repo, &grouping.archives, 6)
                .await
                .unwrap(),
            Some((a2.clone(), 1, 1))
        );
        assert_eq!(
            groupings_repo
                .resolve_global_page(&archives_repo, &grouping.archives, 8)
                .await
                .unwrap(),
            Some((a2.clone(), 3, 1))
        );
        // a3_unscanned has pagecount 0 — contributes no range at all, so global page 9 (right after
        // a2's own last page) resolves straight through to a4, not to a3 at some invalid local page.
        assert_eq!(
            groupings_repo
                .resolve_global_page(&archives_repo, &grouping.archives, 9)
                .await
                .unwrap(),
            Some((a4.clone(), 1, 3))
        );
        assert_eq!(
            groupings_repo
                .resolve_global_page(&archives_repo, &grouping.archives, 12)
                .await
                .unwrap(),
            Some((a4.clone(), 4, 3))
        );
        // Out of range on both ends: page 0 and past the Tankoubon's total (12).
        assert_eq!(
            groupings_repo
                .resolve_global_page(&archives_repo, &grouping.archives, 0)
                .await
                .unwrap(),
            None
        );
        assert_eq!(
            groupings_repo
                .resolve_global_page(&archives_repo, &grouping.archives, 13)
                .await
                .unwrap(),
            None
        );

        // Inverse: a2's own local page 3 is global page 8 in this Tankoubon, at member index 1.
        let reverse = groupings_repo
            .resolve_local_page(&archives_repo, &a2, 3)
            .await
            .unwrap();
        assert_eq!(reverse, vec![(tankid.clone(), 8, 1)]);

        // An archive not a member of any Tankoubon resolves to no entries at all, not an error.
        let not_a_member = ArchiveId("5".repeat(40));
        archives_repo
            .create_or_replace(&minimal_archive(&not_a_member, 1))
            .await
            .unwrap();
        assert!(groupings_repo
            .resolve_local_page(&archives_repo, &not_a_member, 1)
            .await
            .unwrap()
            .is_empty());

        // issue #67: an archive that's a member of two different Tankoubons resolves to one entry
        // per membership, not just the first.
        let tankid2 = TankId("TANK_1700000020".to_string());
        let grouping2 = Grouping {
            tankid: tankid2.clone(),
            name: "Series 2".to_string(),
            summary: String::new(),
            tags: String::new(),
            progress: 0,
            lastreadtime: None,
            archives: vec![a2.clone()],
            thumbnail_manual: false,
            thumbnail_source_archive: None,
            thumbnail_source_page: None,
            chapter_names: Default::default(),
            created_at: None,
            updated_at: None,
        };
        groupings_repo.create_or_replace(&grouping2).await.unwrap();
        let mut both = groupings_repo
            .resolve_local_page(&archives_repo, &a2, 1)
            .await
            .unwrap();
        both.sort_by(|a, b| a.0.as_str().cmp(b.0.as_str()));
        assert_eq!(both, vec![(tankid.clone(), 6, 1), (tankid2.clone(), 1, 0)]);

        groupings_repo.delete(&tankid).await.unwrap();
        groupings_repo.delete(&tankid2).await.unwrap();
        archives_repo.delete(&a1).await.unwrap();
        archives_repo.delete(&a2).await.unwrap();
        archives_repo.delete(&a3_unscanned).await.unwrap();
        archives_repo.delete(&a4).await.unwrap();
        archives_repo.delete(&not_a_member).await.unwrap();
    }

    /// 033: a `tags` value this version cannot read (LANraragi's comma string written by
    /// something else) is shown as none and never silently replaced by an edit.
    #[tokio::test]
    async fn a_tag_value_this_version_cannot_read_is_never_overwritten() {
        let Some(pool) = test_pool().await else {
            eprintln!("skipping: LANRURUGI_TEST_REDIS_URL not set");
            return;
        };
        let repo = ArchiveRepository::new(pool.clone());
        let id = ArchiveId("0335".repeat(10));
        let mut conn = pool.get().await.unwrap();
        let _: () = conn
            .hset_multiple(
                id.as_str(),
                &[("title", "T"), ("file", "/nowhere"), ("tags", "a,b")],
            )
            .await
            .unwrap();

        let read = repo.get(&id).await.unwrap().unwrap();
        assert_eq!(read.tags.iter().count(), 0);

        let edit = repo
            .update(&id, |a| {
                a.tags = lanrurugi_core::entities::TagList::parse("c")
            })
            .await;
        assert!(
            matches!(edit, Err(RepositoryError::UnreadableTags(_))),
            "{edit:?}"
        );
        // Any edit would also write the `date_added` the unreadable list lacks: refused as well,
        // until the field is fixed.
        assert!(matches!(
            repo.update(&id, |a| a.title = "T2".to_string()).await,
            Err(RepositoryError::UnreadableTags(_))
        ));
        let raw: String = conn.hget(id.as_str(), "tags").await.unwrap();
        assert_eq!(raw, "a,b");
        assert!(matches!(
            repo.create_or_replace(&read).await,
            Err(RepositoryError::UnreadableTags(_))
        ));

        let _: () = conn.del(id.as_str()).await.unwrap();
    }
}
