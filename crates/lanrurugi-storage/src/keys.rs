//! Redis key names shared across crates. The `LRR_` ones keep the names they had under LANraragi,
//! but they are this program's own data now (constitution 2.0.0): a LANraragi library comes in only
//! through its exported backup, never by pointing at its Redis.
//! Each was previously a locally-duplicated `const`/bare string literal in several call sites
//! across `lanrurugi-api`/`lanrurugi-scanner`/`lanrurugi-search`; centralized here so the name
//! only needs to change in one place.

/// Legacy's global settings hash (`~/LANraragi/lib/LANraragi/Model/Config.pm::get_redis_conf`).
pub const CONFIG_KEY: &str = "LRR_CONFIG";

/// Maps a destination on-disk path to the archive ID that owns it — used to detect a
/// still-being-written file during ingestion (`~/LANraragi/lib/LANraragi/Shinobu.pm`'s own
/// filemap hash of the same name).
pub const FILEMAP_KEY: &str = "LRR_FILEMAP";

/// Running total of pages read across the whole library (`Controller/Api/Archive.pm`'s own
/// `incr("LRR_TOTALPAGESTAT")`), surfaced verbatim on `GET /info`.
pub const TOTAL_PAGES_STAT_KEY: &str = "LRR_TOTALPAGESTAT";

/// LANrurugi-only, so prefixed `LANRURUGI_` like every key added since.
/// Journal hash for `archives.rs::rename_archive`'s in-flight intent: `archive_id -> "old_path\n
/// new_path"`, written *before* the on-disk `fs::rename` and cleared only after the archive
/// record itself is durably saved with the new path — so a crash between those two steps leaves
/// an entry here that `main.rs::repair_zombie_archives` (or a rename-specific startup sweep) can
/// use to finish/verify the rename precisely, rather than guessing from `archive.name` alone
/// (which is itself part of what may not have been saved yet).
pub const PENDING_RENAME_KEY: &str = "LANRURUGI_PENDING_RENAME";

/// Set (archive DB) of ids that are catalogued but not published yet (spec 025): every search
/// and read endpoint hides them until the ingest's metadata plugins have returned. A set rather
/// than a key per archive so a search reads it with one `SMEMBERS` instead of scanning the
/// keyspace; there is no TTL — startup clears whatever a crash left behind.
pub const PENDING_VISIBILITY_SET: &str = "LANRURUGI_PENDING_VISIBILITY";

/// Prefix of the per-archive marker keys the first attempt wrote (into the config DB, where
/// nothing read them). Only the startup sweep still uses it, to delete leftovers.
pub const LEGACY_PENDING_VISIBILITY_PREFIX: &str = "LANRURUGI_PENDING_VISIBILITY:";

/// One dropped folder of local uploads (`upload_folders`), a hash that expires on its own.
pub fn upload_folder_key(id: &str) -> String {
    format!("LANRURUGI_UPLOAD_FOLDER:{id}")
}

/// One account's display preferences hash, in the config DB (`owner` is `admin` today).
pub fn user_preferences_key(owner: &str) -> String {
    format!("LANRURUGI_USER_PREFS_{owner}")
}

/// A plugin's own settings hash (`customargs`, `enabled`, `priority`), in the config DB.
pub fn plugin_settings_key(namespace: &str) -> String {
    format!("LRR_PLUGIN_{}", namespace.to_uppercase())
}

/// Additive, LANrurugi-only. Reverse index (a Redis Set) from one archive ID to every static
/// category it's currently a member of — `SET_<id>` members are the *forward* direction (a
/// category's own `archives` field), and until this index existed, answering "which categories is
/// this one archive in" (`GET /archives/{id}/categories`) meant `CategoryRepository::list_all()`
/// scanning and linearly `.contains()`-checking every category in the library (issue #67).
/// Maintained by `CategoryRepository::create_or_replace`/`delete` themselves (diffed against the previous
/// membership on every save, so a caller updating a category's `archives` field never has to
/// remember to touch this index separately) — dynamic categories (a `search` predicate, no
/// `archives` list of their own) are never indexed here, matching `get_archive_categories`'s own
/// existing `!c.is_dynamic()` filter.
pub fn archive_categories_key(archive_id: &str) -> String {
    format!("LANRURUGI_ARCHIVE_CATEGORIES_{archive_id}")
}

/// Additive, LANrurugi-only. Same reverse-index reasoning as [`archive_categories_key`], but for
/// Tankoubon (`TANK_*`) membership — maintained by `GroupingRepository::create_or_replace`/`delete`.
/// Prefix of [`archive_tankoubons_key`], for listing every entry.
pub const ARCHIVE_TANKOUBONS_PREFIX: &str = "LANRURUGI_ARCHIVE_TANKOUBONS_";

pub fn archive_tankoubons_key(archive_id: &str) -> String {
    format!("{ARCHIVE_TANKOUBONS_PREFIX}{archive_id}")
}

/// Additive, LANrurugi-only. Per-day page-read counter, one key per UTC calendar day
/// (`LANRURUGI_READ_DAILY:2026-10-14` → pages read that day), written alongside legacy's
/// cumulative [`TOTAL_PAGES_STAT_KEY`] in `archives.rs::update_progress`.
///
/// Legacy has no time dimension on reading at all — the only per-archive timestamp is
/// `lastreadtime`, which retains just the *most recent* read, so a day-by-day history cannot be
/// reconstructed from it. Dated keys (rather than one hash) keep retention trivial: each key
/// expires on its own, with no sweep code to run and no unbounded hash to prune.
pub fn read_daily_key(date: &str) -> String {
    format!("LANRURUGI_READ_DAILY:{date}")
}

/// Additive, LANrurugi-only. The first `YYYY-MM-DD` the per-day counter was ever written for —
/// `SETNX`-ed once by `archives.rs::update_progress`, with no TTL of its own so it outlives the
/// per-day keys it describes. Without it the stats page can only say "the counter has data as far
/// back as the window I happened to read", which is exactly the wrong answer once the page lets a
/// reader pick that window themselves.
pub const READ_DAILY_SINCE_KEY: &str = "LANRURUGI_READ_DAILY_SINCE";

/// Additive, LANrurugi-only. Per-feature, per-UTC-day model usage counters (a hash of request,
/// elapsed, token and failure-class counts), written by `lanrurugi_llm::usage::record` for every
/// model call. Dated keys for the same reason as [`read_daily_key`]: retention is each key's TTL.
pub fn llm_usage_daily_key(feature: &str, date: &str) -> String {
    format!("LANRURUGI_LLM_USAGE:{feature}:{date}")
}

/// 40 days: a week window stays fully answerable with margin, and the family never grows unbounded.
pub const LLM_USAGE_DAILY_TTL_SECS: i64 = 40 * 24 * 60 * 60;

/// Additive, LANrurugi-only. One plugin-wizard generation's record of what the model was shown
/// (a list of attempts, `specs/014-ai-harness-hardening/contracts/generation-record.md`).
pub fn generation_record_key(id: &lanrurugi_core::ids::GenerationId) -> String {
    format!("LANRURUGI_GENERATION_RECORD:{id}")
}

/// 30 days: long enough to answer a real bug report, short enough not to become an audit log.
pub const GENERATION_RECORD_TTL_SECS: i64 = 30 * 24 * 60 * 60;

/// Additive, LANrurugi-only. A cached grouping review (`specs/016-tankoubon-grouping-harness`),
/// keyed by suggestion, reviewer-prompt version and a hash of the members' titles and tags, so an
/// edit or a prompt change simply misses the cache.
pub fn grouping_review_key(
    id: &lanrurugi_core::ids::GroupSuggestionId,
    prompt_version: &str,
    content_hash: &str,
) -> String {
    format!("LANRURUGI_GROUPING_REVIEW:{id}:{prompt_version}:{content_hash}")
}

/// 30 days: re-opening the modal reuses reviews, and a stale review ages out on its own.
pub const GROUPING_REVIEW_TTL_SECS: i64 = 30 * 24 * 60 * 60;

/// Additive, LANrurugi-only. The last time a suggestion was shown: members, pair evidence, the
/// settings that produced it and its review.
pub fn grouping_suggestion_key(id: &lanrurugi_core::ids::GroupSuggestionId) -> String {
    format!("LANRURUGI_GROUPING_SUGGESTION:{id}")
}

/// 90 days: long enough to explain a label recorded against it.
pub const GROUPING_SUGGESTION_TTL_SECS: i64 = 90 * 24 * 60 * 60;

/// Additive, LANrurugi-only. Pair labels from the user's grouping decisions (a hash, field
/// `<id_a>|<id_b>` sorted). No TTL: they are the evaluation's ground truth; the user deletes them.
pub const GROUPING_LABELS_KEY: &str = "LANRURUGI_GROUPING_LABELS";

/// Additive, LANrurugi-only. Members the reviewer rejected that the user kept (a hash, field
/// `<suggestion_id>|<archive_id>`). No TTL, like the labels.
pub const GROUPING_DISAGREEMENTS_KEY: &str = "LANRURUGI_GROUPING_REVIEWER_DISAGREEMENTS";

/// Additive, LANrurugi-only. Why an archive's thumbnail can never be generated (a hash, field
/// `"{archive_id}:{page}"` → `reason|size|mtime` of the file at the time it failed).
///
/// Consulted before any on-demand generation, so a structurally broken file (corrupt/truncated/
/// encrypted container, undecodable page) is opened once instead of on every page load. The stored
/// file fingerprint is what keeps "never" from becoming "even after the file is fixed": a file
/// whose size/mtime changed no longer matches its entry and is retried (see
/// `lanrurugi_api::thumbnail_failures`). No TTL — the fingerprint is the invalidation.
pub const THUMBNAIL_BLACKLIST_KEY: &str = "LANRURUGI_THUMBNAIL_BLACKLIST";

/// Additive, LANrurugi-only. Short-lived "this generation just failed, don't immediately retry"
/// memory for *transient* thumbnail failures (worker restart, I/O, encoder OOM) — one key per
/// `(archive, page)`, value the error text, expiring on its own.
pub fn thumbnail_retry_key(archive_id: &str, page: u32) -> String {
    format!("LANRURUGI_THUMBNAIL_RETRY:{archive_id}:{page}")
}

/// Additive, LANrurugi-only. Natural sizes of an archive's first pages, as measured for the
/// infinite-scroll resume (`GET /archives/{id}/page-dimensions`), with the file's size and mtime
/// they were read at. Measuring means opening the archive; the sizes only change with the file.
pub fn page_dimensions_key(archive_id: &str) -> String {
    format!("LANRURUGI_PAGE_DIMENSIONS:{archive_id}")
}

/// 30 days, refreshed on every measurement: the fingerprint is what invalidates an entry, the
/// expiry only cleans up after archives that are gone.
pub const PAGE_DIMENSIONS_TTL_SECS: u64 = 30 * 24 * 60 * 60;

/// 10 minutes: long enough that a page load's worth of thumbnails does not retry a file that is
/// currently unreadable, short enough that a worker that came back is picked up on the next visit.
pub const THUMBNAIL_RETRY_TTL_SECS: i64 = 10 * 60;

/// Additive, LANrurugi-only. One reader-recommendation LLM rerank, keyed by anchor, limit, prompt
/// version and the reading-progress digest: the ordered archive ids the model picked.
///
/// The rerank is a synchronous DeepSeek call (observed 6–64 s); the candidate shortlist itself is
/// already cached by `lanrurugi_storage::recommend_cache`, so without this every panel open paid
/// the model call again for the same answer. A hit is re-validated against the live candidate list,
/// so an id that has since been deleted simply falls through to a fresh call.
pub fn recommend_rerank_key(
    archive_id: &str,
    limit: usize,
    prompt_version: &str,
    progress_digest: &str,
) -> String {
    format!("LANRURUGI_RECOMMEND_RERANK:{archive_id}:{limit}:{prompt_version}:{progress_digest}")
}

/// 6 hours: a library that does not change reuses one answer all day, while any new archive makes
/// the re-validation drop it (the model's answer is only as fresh as the shortlist it saw).
pub const RECOMMEND_RERANK_TTL_SECS: i64 = 6 * 60 * 60;

/// How long one [`read_daily_key`] survives — long enough for a "past year" reading-history chart,
/// short enough that the key family never grows without bound.
pub const READ_DAILY_TTL_SECS: i64 = 400 * 24 * 60 * 60;

/// Additive, LANrurugi-only. How many progress updates each archive has ever received — i.e. how
/// many page turns that archive has been part of while it was the archive being read. Legacy's
/// `progress` field only ever holds the *current* page, so "which works do I come back to?" (a
/// real preference signal, distinct from progress percentage and from recency) has no other
/// source.
///
/// A hash rather than one key per archive: it is only ever read as a whole for the stats page, and
/// a single `HGETALL` is one round trip regardless of library size. Bounded by archive count, so
/// nothing needs to prune it.
pub const READ_FREQ_STAT_KEY: &str = "LANRURUGI_READ_FREQ";

/// Additive, LANrurugi-only, archive DB. Replaced archive id → JSON array of the newest ids it
/// became (`archive_successors`), so a link to an old revision follows the work.
pub const ARCHIVE_SUCCESSORS_KEY: &str = "LANRURUGI_ARCHIVE_SUCCESSORS";

/// Additive, LANrurugi-only, archive DB. Reverse of [`ARCHIVE_SUCCESSORS_KEY`]: id → every older
/// id that now leads to it.
pub const ARCHIVE_PREDECESSORS_KEY: &str = "LANRURUGI_ARCHIVE_PREDECESSORS";

/// Archive DB: set once replacements the activity log recorded before [`ARCHIVE_SUCCESSORS_KEY`]
/// existed have been copied into it.
pub const ARCHIVE_SUCCESSORS_BACKFILL_MARKER_KEY: &str = "LANRURUGI_ARCHIVE_SUCCESSORS_BACKFILL";

/// Additive, LANrurugi-only. One archive's own copy of its gallery's revision chain
/// (`specs/007`-era issue #107's `version_history`), as JSON `[{source, posted_at}]`.
///
/// Stored rather than re-fetched because discovering a chain costs one API call *per hop* on
/// E-Hentai (climb to the tip, then walk back to the root), and every sibling revision of the same
/// work would otherwise pay that walk again. With it stored, "is this candidate an older revision of
/// something the library already holds?" is answerable from Redis alone — no requests at all.
///
/// A chain belongs to the *family*, so each member carries its own copy; a lookup that finds the
/// work in any stored chain sees it. A snapshot goes stale as new children appear, which is harmless:
/// the child is itself downloaded once (paying the walk), stored, and supersedes the older copy.
pub fn archive_version_history_key(archive_id: &str) -> String {
    format!("LANRURUGI_ARCHIVE_VERSION_HISTORY_{archive_id}")
}

/// Additive, LANrurugi-only. Reverse of [`archive_version_history_key`]: every source that appears
/// in a stored revision chain (normalised by `repository::revision_source_key`) → the archive ids
/// whose chain lists it, comma-separated. Lets a source lookup find an archive holding *another*
/// revision of the same work. Rebuilt from the chains on every start, so it can never drift for long.
pub const REVISION_SOURCES_KEY: &str = "LANRURUGI_REVISION_SOURCES";

// Sharing (specs/017-archive-sharing data-model.md). Additive, LANrurugi-only.

/// One share's hash.
pub fn share_key(id: &lanrurugi_core::ids::ShareId) -> String {
    format!("LANRURUGI_SHARE:{id}")
}

/// Zset of every share id, scored by creation time.
pub const SHARES_INDEX_KEY: &str = "LANRURUGI_SHARES";

/// `access_hash` (hex) → share id, for O(1) code lookup.
pub fn share_by_code_key(code_hash: &str) -> String {
    format!("LANRURUGI_SHARE_BY_CODE:{code_hash}")
}

/// Set of share ids that reference one archive or tankoubon.
pub fn share_item_refs_key(item_id: &str) -> String {
    format!("LANRURUGI_SHARE_ITEM_REFS:{item_id}")
}

/// Set of distinct addresses seen by a share with `ip_first_n`.
pub fn share_ips_key(id: &lanrurugi_core::ids::ShareId) -> String {
    format!("LANRURUGI_SHARE_IPS:{id}")
}

/// One recipient claim's hash (24 h sliding TTL).
pub fn share_claim_key(id: &lanrurugi_core::ids::ClaimId) -> String {
    format!("LANRURUGI_SHARE_CLAIM:{id}")
}

/// A share's claim history zset; members are JSON and outlive the claim hashes.
pub fn share_claims_index_key(id: &lanrurugi_core::ids::ShareId) -> String {
    format!("LANRURUGI_SHARE_CLAIMS:{id}")
}

pub const SHARE_CLAIM_TTL_SECS: i64 = 24 * 60 * 60;

/// A browser recipient's token, keyed by the SHA-256 of the token (12 h sliding TTL).
pub fn share_rtoken_key(token_sha256_hex: &str) -> String {
    format!("LANRURUGI_SHARE_RTOKEN:{token_sha256_hex}")
}

pub const SHARE_RTOKEN_TTL_SECS: i64 = 12 * 60 * 60;

/// Helper endpoint ids of one share, scored by last heartbeat.
pub fn share_helpers_key(id: &lanrurugi_core::ids::ShareId) -> String {
    format!("LANRURUGI_SHARE_HELPERS:{id}")
}

/// Where each helper of one share can be dialled and which archives it holds (JSON per endpoint).
pub fn share_helper_info_key(id: &lanrurugi_core::ids::ShareId) -> String {
    format!("LANRURUGI_SHARE_HELPER_INFO:{id}")
}

/// Endpoint ids that made an import claim on one share; only they may register as helpers.
pub fn share_importers_key(id: &lanrurugi_core::ids::ShareId) -> String {
    format!("LANRURUGI_SHARE_IMPORTERS:{id}")
}

/// An archive's BLAKE3 fingerprint record.
pub fn share_blob_key(archive_id: &str) -> String {
    format!("LANRURUGI_SHARE_BLOB:{archive_id}")
}

/// Zset of archive ids awaiting fingerprinting, scored by enqueue time.
pub const SHARE_PREPARE_KEY: &str = "LANRURUGI_SHARE_PREPARE";

/// This instance's iroh secret key.
pub const SHARE_NODE_SECRET_KEY: &str = "LANRURUGI_SHARE_NODE_SECRET";

/// The node's short public name (`lanrurugi_share_proto::node_code::NodeCode`). Kept next to the
/// secret, and retired by the same rotate action: a code that no longer matches the identity would
/// resolve to a record nobody publishes.
pub const SHARE_NODE_CODE_KEY: &str = "LANRURUGI_SHARE_NODE_CODE";

/// One import of another instance's share (receiving side).
pub fn share_import_key(id: &lanrurugi_core::ids::ShareImportId) -> String {
    format!("LANRURUGI_SHARE_IMPORT:{id}")
}

/// Zset of import ids, scored by creation time.
pub const SHARE_IMPORTS_INDEX_KEY: &str = "LANRURUGI_SHARE_IMPORTS";

/// A knock packet stored by this instance's rendezvous role (2 h TTL).
pub fn share_rdv_key(lookup_pubkey_hex: &str) -> String {
    format!("LANRURUGI_SHARE_RDV:{lookup_pubkey_hex}")
}

pub const SHARE_RDV_TTL_SECS: i64 = 2 * 60 * 60;

/// Additive, LANrurugi-only (`specs/019-recycle-bin-safety-password`). Hash on the **archive**
/// logical DB: archive id -> JSON `RecycleEntry`. The payload bytes live on disk under
/// `lanrurugi_storage::recycle::RECYCLE_DIR_NAME`.
pub const RECYCLE_BIN_KEY: &str = "LANRURUGI_RECYCLE_BIN";

/// Additive, LANrurugi-only. Hash on the **archive** logical DB: tank id -> JSON `RecycleTank`.
/// A recycled Tankoubon keeps its member archives as ordinary [`RECYCLE_BIN_KEY`] entries and this
/// record is what makes them show up as one unit in the bin until the whole tank is restored or
/// purged.
pub const RECYCLE_TANKS_KEY: &str = "LANRURUGI_RECYCLE_TANKS";

/// Additive, LANrurugi-only (`specs/028-deletion-safety-net`). Hash on the **archive** logical DB
/// (same DB as the archive records): archive id -> JSON journal entry. Holds at most 20,000
/// entries, oldest evicted first, so a clean that drops 100k records cannot fill Redis. Retention
/// itself is configurable (`deletion_journal_days`).
pub const DELETION_JOURNAL_KEY: &str = "LANRURUGI_DELETION_JOURNAL";

/// Additive, LANrurugi-only (`specs/028-deletion-safety-net`). Hash on the **config** logical DB
/// (next to the settings it is driven by): `last_daily_at` / `last_weekly_at` as RFC 3339 UTC
/// strings. Remembering the last slot served is what keeps a restart from duplicating a snapshot
/// and a missed slot from being skipped forever — the scheduler compares it against the most recent
/// scheduled instant rather than against "today".
pub const SNAPSHOT_SCHEDULE_KEY: &str = "LANRURUGI_SNAPSHOT_SCHEDULE";

/// Additive, LANrurugi-only (`specs/028-deletion-safety-net`). Set on the **config** logical DB
/// whose members are snapshot file names the user pinned: retention never evicts a pinned snapshot,
/// whatever its tier's keep count says. Members are cleaned up whenever the snapshot file is
/// deleted, so the set cannot outlive what it points at.
pub const SNAPSHOT_PINS_KEY: &str = "LANRURUGI_SNAPSHOT_PINS";

/// Additive, LANrurugi-only (`specs/028-deletion-safety-net`). Hash on the **config** logical DB:
/// snapshot file name -> free-text note ("why this snapshot exists"). Kept in Redis rather than in
/// the snapshot so a note costs the backup nothing and a restore never has to understand it; a
/// replaced RDB loses its notes, which is accepted. Fields are dropped together with their file.
pub const BACKUP_NOTES_KEY: &str = "LANRURUGI_BACKUP_NOTES";

/// Records restored from the journal whose file is still missing (#specs/028, FR-004). The startup
/// zombie repair deletes any record whose `file` is gone, which would undo exactly the restore that
/// is meant to survive until the file comes back; this set exempts them for the journal's retention
/// window. Field: archive id, value: restore timestamp in ms.
pub const RESTORED_MISSING_KEY: &str = "LANRURUGI_RESTORED_MISSING";

/// `LRR_CONFIG` field holding the safety password's bcrypt hash (absent = not configured). Excluded
/// from the generic settings GET/PUT like legacy's own `password` field.
pub const SAFETY_PASSWORD_HASH_FIELD: &str = "safety_password_hash";
/// `LRR_CONFIG` field recording when the safety password was last set (display only).
pub const SAFETY_PASSWORD_SET_AT_FIELD: &str = "safety_password_set_at";

/// Prefix for the per-login-family failed-verification counter (string, TTL 300 s).
pub const SAFETY_FAIL_KEY_PREFIX: &str = "LANRURUGI_SAFETY_FAIL:";
/// Prefix for the per-login-family lock marker (string, TTL 300 s, value = unlock unix seconds).
pub const SAFETY_LOCK_KEY_PREFIX: &str = "LANRURUGI_SAFETY_LOCK:";

/// One archive's reading statistics by reader identity and page, all time (035). No TTL: bounded
/// by its page count and the per-archive guest cap.
pub fn read_stat_key(archive_id: &str) -> String {
    format!("LANRURUGI_READSTAT:{archive_id}")
}

/// The same for one day (`YYYY-MM-DD` in the configured timezone); expires on its own.
pub fn read_stat_day_key(archive_id: &str, date: &str) -> String {
    format!("LANRURUGI_READSTAT:{archive_id}:{date}")
}

/// Archive DB: the order the category bar shows categories in, as category ids (a list). Ones not
/// in it follow, pinned first and then by name.
pub const CATEGORY_ORDER_KEY: &str = "LANRURUGI_CATEGORY_ORDER";

/// Config DB: one account's recent searches, newest first (a list).
pub fn search_history_key(owner: &str) -> String {
    format!("LANRURUGI_SEARCH_HISTORY_{owner}")
}

/// Every account's [`search_history_key`].
pub const SEARCH_HISTORY_PATTERN: &str = "LANRURUGI_SEARCH_HISTORY_*";

/// Config DB: set once stored searches stopped using a comma to separate terms (a comma is term
/// text now, only an `origin:` list reads it).
pub const SEARCH_COMMAS_MARKER_KEY: &str = "LANRURUGI_SEARCH_COMMAS_V1";

/// Config DB: set once every existing archive's origin has been backfilled (035).
pub const ORIGIN_BACKFILL_MARKER_KEY: &str = "LANRURUGI_ORIGIN_BACKFILL_035";

/// Config DB: user-registered permanent tags with no archive association. Hash: field is the
/// full `namespace:value` tag, value is a serialized `ManualTag`. No TTL; archive deletion never
/// touches this key.
pub const MANUAL_TAGS_KEY: &str = "LANRURUGI_MANUAL_TAGS";
