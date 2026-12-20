//! Redis persistence for the operator activity log (issue #87) — a real, structured, persisted
//! record of *who did what*, distinct from the existing `tracing`-based request log
//! (`lanrurugi_api::procedure::trace_request`), which only captures method/path/operator/allowed
//! at the auth-middleware layer and can't say what was actually changed, doesn't cover every
//! mutating endpoint, and has no query/filter/retention story of its own.
//!
//! Structural template: [`crate::api_tokens`] (same `thiserror` error enum shape, same `Pool`
//! field, same `LANRURUGI_TEST_REDIS_URL`-gated test convention, same real-Redis-`EXPIRE`
//! retention model instead of an application-level sweep) plus [`crate::compare_cache`]'s
//! insertion-order sorted set for the time-range query this module additionally needs.
//!
//! On the **`config`** logical DB, same placement as `api_tokens`/`download_queue`/
//! `compare_cache` — a new, purely additive namespace, not part of the legacy key surface.

use deadpool_redis::redis::AsyncCommands;
use deadpool_redis::Pool;
use serde::{Deserialize, Serialize};
use thiserror::Error;

use crate::device_info::DeviceInfo;

#[derive(Debug, Error)]
pub enum ActivityStorageError {
    #[error("Redis error: {0}")]
    Redis(#[from] deadpool_redis::redis::RedisError),
    #[error("failed to get a pooled Redis connection: {0}")]
    Pool(#[from] deadpool_redis::PoolError),
    #[error("malformed JSON in Redis key {0:?}: {1}")]
    Json(String, #[source] serde_json::Error),
    #[error("malformed cursor {0:?}")]
    Cursor(String),
    #[error("activity archive: {0}")]
    Archive(String),
}

type Result<T> = std::result::Result<T, ActivityStorageError>;

/// A namespaced string ("archive.delete", "settings.update", "scanner.ingest", ...) rather than a
/// closed `enum` — the activity log is an append-only, long-retained record; a new action type
/// added later must never fail to deserialize an already-stored older entry the way an `enum`
/// with an unrecognized variant would. The facets endpoint also hands these strings straight back
/// to the frontend as filter values, so there's no separate enum-to-display-name table to keep in
/// sync either.
pub type ActionType = String;

/// One constant per write site — keeps every call to [`ActivityRepository::append`] (via
/// `lanrurugi_api::activity::record_manual`/`record_automatic`) using an identical string instead
/// of a hand-typed literal that could drift by a typo between two call sites for "the same"
/// action.
pub mod action_types {
    pub const ARCHIVE_DELETE: &str = "archive.delete";
    pub const ARCHIVE_RENAME: &str = "archive.rename";
    pub const ARCHIVE_METADATA_UPDATE: &str = "archive.metadata_update";
    /// Duplicate pages were removed from an archive, rewriting it under a new content id.
    pub const ARCHIVE_DUPLICATE_PAGES_DELETE: &str = "archive.duplicate_pages_delete";
    /// A `PUT /archives/{id}/metadata` call whose only real effect was adding/changing/removing
    /// the `rating:` tag (title/summary unchanged, no other tag touched) — the Library page's
    /// right-click star widget's own write path (`useLibrary.ts::updateRating`). Split out from
    /// `ARCHIVE_METADATA_UPDATE` per direct feedback that a rating change reading as a generic
    /// "updated metadata"/tag-diff entry buried the fact that it was *just* a rating, not a real
    /// edit — see `archives.rs::update_archive_metadata`'s own detection logic.
    pub const ARCHIVE_RATING_UPDATE: &str = "archive.rating_update";
    /// Marked read, marked unread, or sent back to page 1 by hand (`after.state`: `read` /
    /// `unread` / `restart`; `before` holds the progress it replaced).
    pub const ARCHIVE_READ_STATE: &str = "archive.read_state";
    pub const ARCHIVE_PATCH_DELETE: &str = "archive.patch_delete";
    /// Pages from another copy were merged into an archive's `.patch.zip` (duplicate review).
    pub const ARCHIVE_PATCH_CREATE: &str = "archive.patch_create";
    /// An archive's `.patch.zip` can no longer be read: its pages are gone from the merged page
    /// list, the archive's own progress and chapter markers were shifted down, and `after` carries
    /// the patch's source archives (id, name, crc32, `source:` sites) — the zip's own
    /// `metadata.json` is exactly what broke, so this entry is the only surviving provenance.
    pub const ARCHIVE_PATCH_UNREADABLE: &str = "archive.patch_unreadable";
    pub const ARCHIVE_THUMB_REGEN: &str = "archive.thumb_regen";
    /// Quick-add preset wrote a chapter marker: a new marker at a page (`before` absent), or one
    /// already there replaced. Moving a unique code (`characters2`) from one page to another is
    /// this same action with both `before` and `after` pages — never a remove plus an add.
    pub const ARCHIVE_TOC_ADD: &str = "archive.toc_add";
    /// A chapter marker changed page, or was replaced by another marker at the same page.
    pub const ARCHIVE_TOC_UPDATE: &str = "archive.toc_update";
    /// A chapter marker was removed.
    pub const ARCHIVE_TOC_REMOVE: &str = "archive.toc_remove";
    pub const ARCHIVE_UPLOAD: &str = "archive.upload";
    /// 019 recycle bin: an archive was moved into the bin (the user-visible delete).
    pub const ARCHIVE_RECYCLE: &str = "archive.recycle";
    /// 019: an entry was restored from the bin back to the library.
    pub const ARCHIVE_RESTORE: &str = "archive.restore";
    /// 019: one entry was permanently deleted (individually or by the sweep's per-entry path).
    pub const ARCHIVE_PURGE: &str = "archive.purge";
    /// 019: the whole bin was emptied by the operator.
    pub const RECYCLE_EMPTY: &str = "recycle.empty";
    /// 019: the automatic retention/capacity sweep removed entries (System actor).
    pub const RECYCLE_SWEEP: &str = "recycle.sweep";
    /// 019: a whole Tankoubon (grouping + every member archive) was moved into the bin.
    pub const TANKOUBON_RECYCLE: &str = "tankoubon.recycle";
    /// 019: a recycled Tankoubon was restored with all its member archives.
    pub const TANKOUBON_RESTORE: &str = "tankoubon.restore";
    /// 019: a recycled Tankoubon was permanently deleted.
    pub const TANKOUBON_PURGE: &str = "tankoubon.purge";
    /// 019: the safety password was set/changed/reset. Never records the password itself.
    pub const SAFETY_PASSWORD_SET: &str = "safety_password.set";
    pub const SAFETY_PASSWORD_RESET: &str = "safety_password.reset";
    pub const SETTINGS_UPDATE: &str = "settings.update";
    pub const SETTINGS_PASSWORD_CHANGE: &str = "settings.password_change";
    pub const CATEGORY_CREATE: &str = "category.create";
    pub const CATEGORY_DELETE: &str = "category.delete";
    pub const TOKEN_CREATE: &str = "token.create";
    pub const TOKEN_REVOKE: &str = "token.revoke";
    pub const TOKEN_RENAME: &str = "token.rename";
    /// 017 sharing: a share was created, edited, had items added or removed, or was revoked.
    pub const SHARE_CREATE: &str = "share.create";
    pub const SHARE_UPDATE: &str = "share.update";
    pub const SHARE_ITEMS: &str = "share.items";
    pub const SHARE_REVOKE: &str = "share.revoke";
    pub const SHARE_SETTINGS_UPDATE: &str = "share.settings_update";
    /// 017 sharing: one import finished, here (receive) or on a peer (send). Written once per
    /// import, never per connection or piece — `after` carries the byte count, the route, the
    /// local interface and whether it is a tunnel, so "did it go through the VPN" is a recorded
    /// fact rather than an inference.
    pub const SHARE_SEND: &str = "share.send";
    pub const SHARE_RECEIVE: &str = "share.receive";
    pub const DOWNLOAD_QUEUE_ADD: &str = "download_queue.add";
    pub const DOWNLOAD_QUEUE_START: &str = "download_queue.start";
    /// One archive genuinely entering the library — the single, unified "入库" action every
    /// ingestion source funnels through, with `after.source` (`"download"` | `"upload"` |
    /// `"scanner"`) recording *how* it got there:
    ///
    /// - `"download"`: `lanrurugi_api::plugins::run_managed_downloads` catalogs a downloaded file
    ///   (written separately from [`DOWNLOAD_QUEUE_START`] because the two can genuinely disagree
    ///   — launching the download can succeed while cataloging fails; a multi-resource/bundled
    ///   download writes one per archive).
    /// - `"upload"`: the web UI's `PUT /archives/upload` catalogs a user-supplied file.
    /// - `"scanner"`: the file watcher / a full scan catalogs a file that appeared on disk, with no
    ///   HTTP request behind it (written with a `System` actor).
    ///
    /// Both success and failure are recorded; each source-specific path still keeps its own
    /// initiating action (`download_queue.start`, `archive.upload`) where that carries extra
    /// context, but this is the one type a user filters by to see everything that was ingested.
    pub const ARCHIVE_INGEST: &str = "archive.ingest";
    /// An [`ARCHIVE_INGEST`] whose new revision replaced older ones (`after.replaced`). Written as
    /// an ingest first and retyped once the replacement lands, so it can be filtered on its own;
    /// anything counting ingests counts both.
    pub const ARCHIVE_REPLACE: &str = "archive.replace";
    pub const DOWNLOAD_QUEUE_STOP: &str = "download_queue.stop";
    /// A transfer cancelled by Pause rather than by Stop (issue #88) — same cancellation mechanism,
    /// different resulting queue state (`paused`, resumable) and wording in the activity log.
    pub const DOWNLOAD_QUEUE_PAUSE: &str = "download_queue.pause";
    pub const DOWNLOAD_QUEUE_OVERWRITE: &str = "download_queue.overwrite";
    pub const DOWNLOAD_QUEUE_RENAME: &str = "download_queue.rename";
    pub const DOWNLOAD_QUEUE_COMPARE: &str = "download_queue.compare";
    pub const DOWNLOAD_QUEUE_BULK_START: &str = "download_queue.bulk_start";
    pub const DOWNLOAD_QUEUE_DELETE: &str = "download_queue.delete";
    pub const DOWNLOAD_QUEUE_CLEAR_COMPLETED: &str = "download_queue.clear_completed";
    pub const TANKOUBON_CREATE: &str = "tankoubon.create";
    pub const TANKOUBON_RENAME: &str = "tankoubon.rename";
    pub const TANKOUBON_DELETE: &str = "tankoubon.delete";
    pub const TANKOUBON_MEMBER_ADD: &str = "tankoubon.member_add";
    pub const TANKOUBON_MEMBER_REMOVE: &str = "tankoubon.member_remove";
    /// A Tankoubon member archive was replaced in place by a rewritten or newer archive.
    pub const TANKOUBON_MEMBER_REPLACE: &str = "tankoubon.member_replace";
    /// A Tankoubon member archive was split, and the split volumes took its place.
    pub const TANKOUBON_MEMBER_SPLIT: &str = "tankoubon.member_split";
    /// `PUT /tankoubons/{id}` (`tankoubons.rs::update_tankoubon`) — name/summary/tags/chapter
    /// names/member-list edits, the Tankoubon equivalent of `ARCHIVE_METADATA_UPDATE`. This
    /// endpoint recorded no activity at all until this constant existed — a real, pre-existing
    /// gap (not a design choice) confirmed while adding rating-only detection for it, matching
    /// `ARCHIVE_RATING_UPDATE`'s own split from `ARCHIVE_METADATA_UPDATE` below.
    pub const TANKOUBON_METADATA_UPDATE: &str = "tankoubon.metadata_update";
    /// A `PUT /tankoubons/{id}` call whose only real effect was the `rating:` tag — same detection
    /// shape as `ARCHIVE_RATING_UPDATE` (title/summary/chapter_names/archives all unchanged, at
    /// most one `rating:` tag added and one removed) — see
    /// `tankoubons.rs::update_tankoubon`'s own `non_rating_change` tracking, which already existed
    /// for an unrelated purpose (suppressing the `updated_at` sort-order bump for a rating-only
    /// change) before this activity split reused the same distinction.
    pub const TANKOUBON_RATING_UPDATE: &str = "tankoubon.rating_update";
    pub const DATABASE_DROP: &str = "database.drop";
    pub const DATABASE_RESTORE: &str = "database.restore";
    pub const DATABASE_CLEAR_NEW_FLAGS: &str = "database.clear_new_flags";
    pub const DATABASE_CLEAN: &str = "database.clean";
    pub const DATABASE_REBUILD_INDEX: &str = "database.rebuild_index";
    pub const DATABASE_BLAKE3_BACKFILL: &str = "database.blake3_backfill";
    pub const DATABASE_IMPORT_LEGACY: &str = "database.import_legacy";
    /// The 033 start-up upgrade converted LANraragi-era data (after its own snapshot).
    pub const DATABASE_UPGRADE: &str = "database.upgrade";
    /// 036: the old grouped-search set was backed up and removed; names what it had been hiding.
    pub const LIBRARY_UPGRADE_036: &str = "library.upgrade_036";
    /// 036: the start-up check found derived data out of step with the records and rewrote it.
    pub const LIBRARY_RECONCILE: &str = "library.reconcile";
    /// Manual: one batch-drawer missing-volume analysis (`specs/037-missing-volumes`), written once
    /// when it ends — finished, failed or stopped — with its searches, pages and per-series gaps in
    /// `after`, rather than a record per search or page.
    pub const LIBRARY_MISSING_VOLUMES: &str = "library.missing_volumes";
    /// specs/028: restoring/purging deletion-journal entries and managing automatic snapshots.
    /// Distinct from `DATABASE_RESTORE`/`ARCHIVE_RESTORE` because "one record came back from the
    /// journal" and "the whole library was rewritten from a snapshot" are very different events.
    pub const DELETION_RESTORE: &str = "deletion.restore";
    pub const DELETION_PURGE: &str = "deletion.purge";
    pub const DELETION_CLEAR: &str = "deletion.clear";
    pub const BACKUP_CREATE: &str = "backup.create";
    pub const BACKUP_RESTORE: &str = "backup.restore";
    pub const BACKUP_DELETE: &str = "backup.delete";
    pub const PLUGIN_EXECUTE: &str = "plugin.execute";
    pub const PLUGIN_UPLOAD: &str = "plugin.upload";
    pub const PLUGIN_PRIORITY_UPDATE: &str = "plugin.priority_update";
    pub const PLUGIN_URL_DOWNLOAD_TRIGGER: &str = "plugin.url_download_trigger";
    /// `POST /plugin-wizard/save` (`plugin_wizard::save`) — the AI plugin wizard's own terminal
    /// confirm-save, split out from `PLUGIN_UPLOAD` so it reads distinctly in the activity list
    /// (real user feedback, 2026-08-26: asked whether AI-generated/installed/edited plugins leave
    /// any activity trail at all — they did, but indistinguishably from a plain manual `.ts`
    /// upload). Covers both a fresh generate-and-save and an edit-an-existing-AI-plugin overwrite
    /// — `after.overwrite` (bool) tells the two apart; intermediate generate/regenerate/trial-run
    /// rounds inside the wizard are deliberately NOT recorded here, only the final save (same
    /// "only the real mutating action, not every intermediate step" convention as everywhere else
    /// in this module).
    pub const PLUGIN_WIZARD_SAVE: &str = "plugin_wizard.save";
    /// Manual/background split execution: one record per user-initiated split operation.
    pub const ARCHIVE_SPLIT_EXECUTE: &str = "archive.split_execute";
    /// One record per successfully created split ZIP archive.
    pub const ARCHIVE_SPLIT_ZIP_CREATED: &str = "archive.split_zip_created";
    /// Historical only: the scanner's own ingest record before it was folded into the unified
    /// [`ARCHIVE_INGEST`]. Nothing writes this anymore — kept as a named constant (and its
    /// frontend translation) purely so entries already stored under this action type keep
    /// rendering correctly.
    pub const SCANNER_INGEST: &str = "scanner.ingest";
    /// Automatic: metadata plugins ran without being tied to a manual upload/download that
    /// already has its own record — see `lanrurugi_api::activity`'s own docs on why this is only
    /// written for the scanner-triggered case, never for upload/download (those merge the
    /// summary into their own manual record's `after` field instead).
    pub const METADATA_PLUGIN_AUTORUN: &str = "metadata_plugin.autorun";
    /// Reserved for issue #55 (subscription-style auto-download), not implemented yet — the
    /// constant exists now so that feature's own write site can reuse this module's structure
    /// unchanged.
    pub const AUTO_DOWNLOAD: &str = "auto_download.fetch";
    /// Automatic: an archive's scheduled update found a newer revision and queued it.
    pub const AUTO_UPDATE_START: &str = "auto_update.start";
    /// Automatic: that queued download ended, `outcome` saying how.
    pub const AUTO_UPDATE_FINISH: &str = "auto_update.finish";
    /// Manual: an archive's automatic update was turned on or its schedule changed.
    pub const AUTO_UPDATE_SET: &str = "auto_update.set";
    /// Manual: an archive's automatic update was turned off.
    pub const AUTO_UPDATE_OFF: &str = "auto_update.off";
    pub const BOOKMARK_ADD: &str = "bookmark.add";
    pub const BOOKMARK_REMOVE: &str = "bookmark.remove";
    pub const BOOKMARK_RENAME: &str = "bookmark.rename";
    /// issue #97: a stamp add/delete that also added/removed a page's bookmark — one merged
    /// record for both halves of the linked action (not a separate stamp record plus a separate
    /// bookmark record), direction distinguished by `after.bookmark.action` (`"add"`/`"remove"`).
    /// Never written when the linkage didn't actually fire (setting off, page already in the
    /// target state, or other stamps remain on the page).
    pub const STAMP_BOOKMARK_SYNC: &str = "stamp.bookmark_sync";
    /// `POST /login` succeeding — the SPA session's own sign-in, not a legacy-mimicking API-token
    /// auth. Deliberately does NOT have a counterpart for a successful `POST /token/refresh`: a
    /// refresh happens silently every `access_token_lifetime_secs` (default 4h) for as long as a
    /// tab stays open, and on every 401 any protected endpoint returns — recording each one would
    /// bury genuinely actionable entries (deletes, settings changes, ...) under routine background
    /// noise. `SESSION_LOGIN`/`SESSION_LOGIN_FAILED`/`SESSION_LOGOUT` mark real session
    /// boundaries; only `RotateOutcome::ReuseDetected` on the refresh path is exceptional enough
    /// to warrant its own record (see `SESSION_REFRESH_REUSE_DETECTED`).
    pub const SESSION_LOGIN: &str = "session.login";
    /// A wrong password at `POST /login` — the one login-related event worth recording even though
    /// it isn't a mutation, since a run of these is a brute-force signal an operator would want to
    /// see in the activity log rather than only in the raw request log.
    pub const SESSION_LOGIN_FAILED: &str = "session.login_failed";
    pub const SESSION_LOGOUT: &str = "session.logout";
    /// `POST /token/refresh` detecting reuse of an already-rotated-out refresh token — the entire
    /// token family is burned in response (every session derived from that original login is force-
    /// logged-out). Unlike a routine successful refresh, this is a real security-relevant event an
    /// operator should see, not background noise.
    pub const SESSION_REFRESH_REUSE_DETECTED: &str = "session.refresh_reuse_detected";
    /// A routine, successful `POST /token/refresh` — deduplicated per `(actor_key, device
    /// fingerprint)` by the caller (`lanrurugi_api::login::refresh`) rather than written on every
    /// single rotation, so this doesn't reintroduce the "routine noise buries real events" problem
    /// `SESSION_LOGIN`'s own doc comment above describes; see that call site for the actual
    /// dedup/TTL mechanism.
    pub const SESSION_REFRESH: &str = "session.refresh";
    /// An administrator renamed one active login device in the Settings device list. Recorded so
    /// "who renamed this session?" is auditable even though the rename itself has no credential
    /// effect.
    pub const SESSION_DEVICE_RENAMED: &str = "session.device_renamed";
    /// An administrator revoked one active login device (or the device-limit eviction path did) —
    /// distinct from `SESSION_LOGOUT` (the current browser logging itself out) because the actor
    /// here is usually a different, still-logged-in admin session.
    pub const SESSION_DEVICE_REVOKED: &str = "session.device_revoked";
    /// A rotation whose device fingerprint (`DeviceInfo`, from the presented request's own
    /// `User-Agent`) disagrees with the one recorded on this family's original `session.login` —
    /// e.g. the family's refresh cookie is now being presented from a different browser/OS than it
    /// was issued to. Not proof of theft on its own (a real user's browser update, or switching
    /// devices while still logged in, produces the same signal) — recorded as a visible flag for an
    /// operator to notice, same posture as `SESSION_REFRESH_REUSE_DETECTED` but without burning the
    /// family (rotation still succeeds normally either way).
    pub const SESSION_DEVICE_CHANGED: &str = "session.device_changed";
    /// A `GuestVisitor`-authenticated request (007-guest-restricted-access) reaching a route it's
    /// allowed to — deduplicated per `(client_ip, device fingerprint)` by the caller
    /// (`lanrurugi_api::procedure::require_api_key`) over a short TTL window, since a guest's normal
    /// browsing (reader page-turns, prefetch, thumbnails) would otherwise write one entry per
    /// request; see that call site for the actual dedup mechanism.
    pub const GUEST_ACCESS: &str = "guest.access";

    // `specs/004-ocr-manga-translation` (FR-023, research.md §17): user-initiated changes to
    // Phase 2's own translation state, recorded through this same shared mechanism rather than a
    // parallel one, so they appear on the existing Activity page like every other mutable entity.
    /// A term auto-captured into a volume's Terminology Glossary on first translation (FR-007a).
    pub const TRANSLATION_GLOSSARY_CAPTURE: &str = "translation.glossary_capture";
    /// A user correcting a glossary entry's translation (FR-007d).
    pub const TRANSLATION_GLOSSARY_EDIT: &str = "translation.glossary_edit";
    /// A user deleting a single glossary entry (FR-007d).
    pub const TRANSLATION_GLOSSARY_DELETE: &str = "translation.glossary_delete";
    /// A volume's Volume Font Pattern reset back to unlocked (FR-010).
    pub const TRANSLATION_FONT_PATTERN_RESET: &str = "translation.font_pattern_reset";
    /// Backend and/or target-language selection changed (FR-002/003/004). The stored credential
    /// itself is never included in the recorded before/after (FR-006).
    pub const TRANSLATION_SETTINGS_UPDATE: &str = "translation.settings_update";
    /// One real LLM call that translated a page's text (issue #100) — the provider/token-usage/
    /// estimated-cost telemetry that record couldn't express. Written once per real provider call
    /// (never per page-view — a page whose translation was already persisted, or already fully
    /// cached in-memory, reuses that without ever reaching the LLM again, see
    /// `lanrurugi_translate::pipeline::translate_batch`'s own "everything already translated: no
    /// provider call at all" early return), so this is not routine per-request noise the way a
    /// naive "log every reader page view" would be — it fires exactly as often as a real,
    /// billable API call actually happens.
    pub const TRANSLATION_LLM_CALL: &str = "translation.llm_call";
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum ActorKind {
    Session,
    Token,
    /// scanner ingest / metadata-plugin autorun / (future) auto-download — the system itself,
    /// not any human-initiated request.
    System,
    /// No persistent identity behind this action — either `require_api_key` never inserted an
    /// `AuthContext` at all, or it inserted `AuthMethod::GuestVisitor`
    /// (007-guest-restricted-access), which carries no identity of its own either. Distinct from
    /// `Session`/`Token` so the activity feed doesn't misrepresent a no-identity action as an
    /// authenticated one — in practice this action still shouldn't be reachable at all (every
    /// route either of those two callers can reach is GET-only/read-only), but this variant exists
    /// so recording one is a defensive no-op, not a panic.
    Anonymous,
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct Actor {
    pub kind: ActorKind,
    /// `Token`: the token's own record id. `System`: a fixed subsystem tag ("scanner" /
    /// "metadata_plugin"). `Session`/`Anonymous`: always `None` (this project has no
    /// multi-user session identity to distinguish further).
    #[serde(default)]
    pub id: Option<String>,
    /// Snapshotted at write time, not resolved live on read — a `Token`'s human-readable name is
    /// copied in here so a since-revoked token's history stays legible (looking it up by `id`
    /// again later would just come back empty). `System` actors get a fixed display label
    /// ("Scanner (File Watcher)", "Metadata Plugin (auto)").
    #[serde(default)]
    pub display_name: Option<String>,
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct ActivityTarget {
    /// The affected object's id (archive id, token id, category id, tankoubon id, plugin
    /// namespace, download-queue item id, ...). `None` for database-wide operations
    /// (drop/clean/rebuild-index) that have no single target.
    #[serde(default)]
    pub id: Option<String>,
    /// Human-readable label, snapshotted at write time for the same reason `Actor::display_name`
    /// is — the target itself may be renamed or deleted later without invalidating this record's
    /// own readability.
    #[serde(default)]
    pub label: Option<String>,
    /// "archive" | "token" | "category" | "tankoubon" | "plugin" | "download_queue_item" |
    /// "database" | "settings" — drives which icon/link the frontend renders.
    #[serde(default)]
    pub kind: Option<String>,
}

/// The causal chain for an automatic entry that was itself triggered by another event —
/// currently only `metadata_plugin.autorun`, pointing back at the `scanner.ingest` entry that
/// triggered it. Stores a short description alongside the (best-effort) `source_entry_id` rather
/// than embedding the whole parent record: the parent may have already aged out under retention,
/// and the description alone still reads sensibly on its own.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct CausedBy {
    /// "scanner_ingest" — the only value currently produced; more may be added (e.g.
    /// "auto_download" for issue #55) without needing a schema migration since this is a plain
    /// string, not an enum.
    pub reason: String,
    #[serde(default)]
    pub source_entry_id: Option<String>,
    pub description: String,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum AutoOrManual {
    Manual,
    Automatic,
}

/// Whether the recorded action actually completed — every write site historically only ever
/// called `record_manual`/`record_automatic` from its own success path, so a failed action (a 500,
/// a validation rejection, a partial-failure branch) left no trace in the activity log at all
/// despite being exactly the kind of event an operator audit trail exists to surface. Each write
/// site was individually reviewed to add a `Failure` record on its own real failure branches (not
/// mechanically bolted onto every `Err` in the file — several early-return validation failures,
/// e.g. "unknown settings field", intentionally still don't get their own entry, since those are
/// rejected before anything resembling the named action was attempted at all).
///
/// `#[serde(tag = "status")]` (an internally-tagged enum, not the default externally-tagged
/// `{"failure": {"reason": "..."}}` shape) so the JSON stays flat and easy for the frontend to
/// branch on with a single `outcome.status` string, matching how `AutoOrManual`/`ActorKind` above
/// are already flat string enums the frontend switches on directly.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(tag = "status", rename_all = "snake_case")]
pub enum Outcome {
    Success,
    /// `reason` is a short, human-readable failure summary (an error's `Display` output, or a
    /// validation-rejection message) — same "safe to show, not necessarily exhaustive" contract as
    /// `JobStatus::error` (`lanrurugi_core::jobs`), not a full error chain/backtrace.
    Failure {
        reason: String,
    },
}

impl Default for Outcome {
    /// Every `ActivityEntry` persisted before this field existed was, definitionally, a recorded
    /// success (see this enum's own docs on why failures were never recorded at all until now) —
    /// `#[serde(default)]` on `ActivityEntry::outcome` deserializes an old stored record's missing
    /// field to this, which is the historically accurate value, not an arbitrary placeholder.
    fn default() -> Self {
        Self::Success
    }
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct ActivityEntry {
    pub id: String,
    /// Unix seconds — always identical to this entry's own score in every sorted-set index it's
    /// a member of (see this module's own key-design docs); the two are derived from the same
    /// `now` value at write time and never diverge.
    pub timestamp: i64,
    pub actor: Actor,
    pub auto_or_manual: AutoOrManual,
    pub action_type: ActionType,
    pub target: ActivityTarget,
    #[serde(default)]
    pub outcome: Outcome,
    /// Display/diagnostic only — same disclaimer as `ApiTokenRecord::last_used_ip`: derived from
    /// `X-Forwarded-For`'s first hop or the raw peer address, spoofable from an untrusted network
    /// position with no trusted-proxy allowlist configured. `None` for `System`-actor entries
    /// (there's no HTTP request to derive an IP from).
    #[serde(default)]
    pub client_ip: Option<String>,
    /// Parsed from this request's own `User-Agent` header (`lanrurugi_api::device_info::parse`) —
    /// `None` for `System`-actor entries (no HTTP request behind them) and for any entry written
    /// before this field existed (`#[serde(default)]`), never backfilled retroactively.
    #[serde(default)]
    pub device_info: Option<DeviceInfo>,
    /// Human-readable login-device label for `Session`-actor entries only (custom device name when
    /// one is set, otherwise the auto-generated `DeviceInfo::display_name`). Deliberately absent
    /// for token/guest/system/anonymous actors — an API token has no browser/device identity in
    /// this sense, and showing a misleading device label next to token operations would be worse
    /// than showing nothing. `None` for entries written before this field existed.
    #[serde(default)]
    pub device_name: Option<String>,
    /// Populated only for "update"-shaped actions (settings.update, archive.metadata_update,
    /// token.rename, ...) — a `serde_json::Value` rather than a per-action-type Rust type because
    /// the shape genuinely differs per `action_type` and nothing ever filters a query by the
    /// *contents* of this field, only the frontend's own display code branches on `action_type`
    /// to interpret it.
    #[serde(default)]
    pub before: Option<serde_json::Value>,
    #[serde(default)]
    pub after: Option<serde_json::Value>,
    /// Only present for `auto_or_manual = Automatic` entries with a real upstream trigger (i.e.
    /// `metadata_plugin.autorun`, not `scanner.ingest` itself — nothing triggered the scanner
    /// ingesting a file besides the file appearing on disk).
    #[serde(default)]
    pub caused_by: Option<CausedBy>,
}

/// What one retention sweep archived and removed.
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq)]
pub struct RetentionSweep {
    pub archived: u64,
    pub pruned: u64,
}

/// Appends `entries` to one `activity-YYYY-MM.jsonl.gz` per UTC month, creating the directory on
/// first use. Blocking IO, called through `spawn_blocking`.
fn append_archive(dir: &std::path::Path, entries: &[(i64, String)]) -> std::io::Result<()> {
    use std::io::Write as _;
    if entries.is_empty() {
        return Ok(());
    }
    std::fs::create_dir_all(dir)?;
    let mut by_month: std::collections::BTreeMap<String, Vec<&str>> =
        std::collections::BTreeMap::new();
    for (timestamp, stored) in entries {
        let month = jiff::Timestamp::from_second(*timestamp)
            .map(|at| at.strftime("%Y-%m").to_string())
            .unwrap_or_else(|_| "unknown".to_string());
        by_month.entry(month).or_default().push(stored.as_str());
    }
    for (month, lines) in by_month {
        let path = dir.join(format!("activity-{month}.jsonl.gz"));
        let file = std::fs::OpenOptions::new()
            .create(true)
            .append(true)
            .open(&path)?;
        let mut encoder = flate2::write::GzEncoder::new(file, flate2::Compression::default());
        for line in lines {
            encoder.write_all(line.as_bytes())?;
            encoder.write_all(b"\n")?;
        }
        encoder.finish()?;
    }
    Ok(())
}

fn entry_key(id: &str) -> String {
    format!("LANRURUGI_ACTIVITY_{id}")
}

/// Global time index — every entry is a member, scored by `timestamp`. The base scan source for
/// an unfiltered (or time-range-only) query.
const ORDER_KEY: &str = "LANRURUGI_ACTIVITY_ORDER";

fn by_actor_key(actor_key: &str) -> String {
    format!("LANRURUGI_ACTIVITY_BY_ACTOR_{actor_key}")
}

fn by_action_type_key(action_type: &str) -> String {
    format!("LANRURUGI_ACTIVITY_BY_ACTION_{action_type}")
}

/// `outcome_key` is the fixed string `"success"`/`"failure"` (`Outcome`'s own `#[serde(tag =
/// "status")]` discriminant) — unlike actor/action_type, there are only ever exactly these two
/// values, so this index needs no `KNOWN_*` candidate-discovery set the way `KNOWN_ACTORS_KEY`/
/// `KNOWN_ACTION_TYPES_KEY` provide for those (the frontend's outcome filter can hardcode both
/// options rather than asking `facets()` what values exist).
fn by_outcome_key(outcome_key: &str) -> String {
    format!("LANRURUGI_ACTIVITY_BY_OUTCOME_{outcome_key}")
}

/// Per-resource index: one sorted set per `(kind, id)` a record targets, so the stats modal can
/// ask for "everything that happened to this archive/tankoubon" without scanning the whole log.
pub fn target_index_key(kind: &str, id: &str) -> String {
    format!("LANRURUGI_ACTIVITY_BY_TARGET_{kind}_{id}")
}

fn outcome_index_key(outcome: &Outcome) -> &'static str {
    match outcome {
        Outcome::Success => "success",
        Outcome::Failure { .. } => "failure",
    }
}

/// Every actor key that has ever appeared — the facets endpoint's candidate source (further
/// filtered down to only non-empty indexes at read time, see [`ActivityRepository::facets`]).
/// Never itself pruned; a stale entry here costs one cheap `ZCARD` per facets call, which is
/// negligible next to maintaining a second parallel cleanup path.
const KNOWN_ACTORS_KEY: &str = "LANRURUGI_ACTIVITY_KNOWN_ACTORS";
const KNOWN_ACTION_TYPES_KEY: &str = "LANRURUGI_ACTIVITY_KNOWN_ACTION_TYPES";

/// Single Redis value (a plain integer string, not JSON) holding the configured retention window
/// in seconds. Absent means "no window chosen here"; see [`RETENTION_CONFIGURED_KEY`] for why
/// that is not the same as "keep forever".
const RETENTION_SECS_KEY: &str = "LANRURUGI_ACTIVITY_RETENTION_SECS";

/// Set whenever an admin saves the retention setting, including "keep forever" (which stores no
/// [`RETENTION_SECS_KEY`]). Without it an untouched install and a deliberate "forever" are both
/// simply "key absent", and the sweep has no way to tell the default window from no window at
/// all — it used to apply the 30-day default to both, which silently archived and deleted records
/// an admin had asked to keep.
const RETENTION_CONFIGURED_KEY: &str = "LANRURUGI_ACTIVITY_RETENTION_CONFIGURED";

/// When the retention sweep last ran. Lets [`ActivityRepository::sweep_if_due`] skip the walk on
/// a restart storm instead of re-scanning the index on every boot.
const SWEPT_AT_KEY: &str = "LANRURUGI_ACTIVITY_SWEPT_AT";

/// How often a long-running `serve` re-runs the sweep: daily is finer than any retention option
/// (the shortest is a week), and a restart inside the same day is free.
pub const SWEEP_INTERVAL_SECS: i64 = 24 * 60 * 60;

/// `actor_key` mirrors `AuthContext::trace_label()`'s own format ("session" / "token:<id>"), with
/// a "system:<subsystem>" prefix added for the two kinds that format doesn't otherwise produce.
fn actor_index_key(actor: &Actor) -> String {
    match actor.kind {
        ActorKind::Session => "session".to_string(),
        ActorKind::Token => format!("token:{}", actor.id.as_deref().unwrap_or("")),
        ActorKind::System => format!("system:{}", actor.id.as_deref().unwrap_or("")),
        ActorKind::Anonymous => "anonymous".to_string(),
    }
}

#[derive(Debug, Clone, Default)]
pub struct ActivityFilter {
    pub start_ts: Option<i64>,
    pub end_ts: Option<i64>,
    /// Same format as [`actor_index_key`] — "session" | "token:<id>" | "system:<subsystem>" |
    /// "anonymous". Multiple values are OR'd together (any matching actor), same as
    /// `action_types` below — mirrors the frontend's own multi-select chip filter (issue #87's
    /// `Combobox` in `multiple` mode), not an AND-of-actors query (which would be vacuous: a
    /// single entry only ever has exactly one actor, so "actor A AND actor B" could never match
    /// anything).
    pub actor_keys: Vec<String>,
    /// OR'd together — same reasoning as `actor_keys` above (a single entry has exactly one
    /// `action_type`, so this can only ever be a "match any of" filter, never "match all of").
    pub action_types: Vec<String>,
    /// "success" | "failure" ([`outcome_index_key`]'s own format) — same OR-multiple/AND-across-
    /// dimensions treatment as `actor_keys`/`action_types`. In practice the frontend only ever
    /// offers exactly these two checkboxes, so this is almost always `[]` (no filter), `["success"]`,
    /// `["failure"]`, or both (equivalent to no filter, but a legal query all the same).
    pub outcome_keys: Vec<String>,
    /// Optional single resource target (from [`target_index_key`]) — every entry naming this
    /// `(kind, id)` matches.
    pub target_key: Option<String>,
}

#[derive(Debug, Clone)]
pub struct ActivityPage {
    pub entries: Vec<ActivityEntry>,
    pub next_cursor: Option<String>,
    pub total_estimate: Option<usize>,
}

#[derive(Debug, Clone, PartialEq)]
pub struct ActivityFacetValue {
    pub value: String,
    pub count: usize,
}

#[derive(Debug, Clone)]
pub struct ActivityFacets {
    pub action_types: Vec<ActivityFacetValue>,
    /// `value` here is the raw `actor_key` string ("session" / "token:<id>" / "system:<x>" /
    /// "anonymous") — the API layer resolves it into a structured `{kind, id, display_name}` by
    /// looking at one representative entry per key (see `lanrurugi_api::activity`'s facets
    /// handler), since the repository layer itself has no reason to know how to format a
    /// human-readable label.
    pub actors: Vec<ActivityFacetValue>,
}

/// The archive's month files, newest first (`activity-YYYY-MM.jsonl.gz`; an `unknown` month last).
fn archive_months(dir: &std::path::Path) -> Vec<String> {
    let Ok(read) = std::fs::read_dir(dir) else {
        return Vec::new();
    };
    let mut months: Vec<String> = read
        .flatten()
        .filter_map(|e| {
            let name = e.file_name().to_string_lossy().to_string();
            name.strip_prefix("activity-")?
                .strip_suffix(".jsonl.gz")
                .map(str::to_string)
        })
        .collect();
    months.sort_unstable_by(|a, b| {
        let unknown = |m: &str| !m.starts_with(|c: char| c.is_ascii_digit());
        unknown(a).cmp(&unknown(b)).then_with(|| b.cmp(a))
    });
    months
}

fn month_of(timestamp: i64) -> String {
    jiff::Timestamp::from_second(timestamp)
        .map(|at| at.strftime("%Y-%m").to_string())
        .unwrap_or_else(|_| "unknown".to_string())
}

fn archived_entry_matches(filter: &ActivityFilter, entry: &ActivityEntry) -> bool {
    filter.start_ts.is_none_or(|t| entry.timestamp >= t)
        && filter.end_ts.is_none_or(|t| entry.timestamp <= t)
        && (filter.actor_keys.is_empty()
            || filter.actor_keys.contains(&actor_index_key(&entry.actor)))
        && (filter.action_types.is_empty() || filter.action_types.contains(&entry.action_type))
        && (filter.outcome_keys.is_empty()
            || filter
                .outcome_keys
                .iter()
                .any(|k| k == outcome_index_key(&entry.outcome)))
        && filter.target_key.as_ref().is_none_or(|wanted| {
            match (entry.target.kind.as_deref(), entry.target.id.as_deref()) {
                (Some(kind), Some(id)) => &target_index_key(kind, id) == wanted,
                _ => false,
            }
        })
}

/// Calls `visit` with each archived entry `filter` matches and that sorts before `before`, month
/// by month from the newest month (entries within a month in file order), until it returns
/// `false`. Months outside the filter's time range or after the cursor are not opened.
fn for_each_archived(
    dir: &std::path::Path,
    filter: &ActivityFilter,
    before: Option<&(i64, String)>,
    mut visit: impl FnMut((&str, ActivityEntry)) -> bool,
) -> Result<()> {
    use std::io::BufRead as _;
    let newest = before
        .map(|(ts, _)| month_of(*ts))
        .or_else(|| filter.end_ts.map(month_of));
    let oldest = filter.start_ts.map(month_of);
    for month in archive_months(dir) {
        let dated = month.starts_with(|c: char| c.is_ascii_digit());
        if dated
            && (newest.as_ref().is_some_and(|n| &month > n)
                || oldest.as_ref().is_some_and(|o| &month < o))
        {
            continue;
        }
        let path = dir.join(format!("activity-{month}.jsonl.gz"));
        let file =
            std::fs::File::open(&path).map_err(|e| ActivityStorageError::Archive(e.to_string()))?;
        let reader = std::io::BufReader::new(flate2::read::MultiGzDecoder::new(file));
        for line in reader.lines() {
            let line = line.map_err(|e| ActivityStorageError::Archive(e.to_string()))?;
            let Ok(entry) = serde_json::from_str::<ActivityEntry>(&line) else {
                continue;
            };
            let older = before.is_none_or(|(ts, id)| (entry.timestamp, &entry.id) < (*ts, id));
            if older && archived_entry_matches(filter, &entry) && !visit((&month, entry)) {
                return Ok(());
            }
        }
    }
    Ok(())
}

/// Months hold only their own entries, so reading newest to oldest until a page is full gives the
/// page exactly; an entry archived twice (a sweep interrupted between append and delete) appears
/// once.
fn read_archived_page(
    dir: &std::path::Path,
    filter: &ActivityFilter,
    before: Option<(i64, String)>,
    limit: usize,
) -> Result<ActivityPage> {
    let limit = limit.max(1);
    let mut found: Vec<ActivityEntry> = Vec::new();
    let mut seen = std::collections::HashSet::new();
    let mut month_start = 0;
    let mut current: Option<String> = None;
    // Entries arrive month by month (newest month first); each month is sorted once it is complete.
    let finish_month = |found: &mut Vec<ActivityEntry>, start: usize| {
        found[start..].sort_unstable_by(|a, b| (b.timestamp, &b.id).cmp(&(a.timestamp, &a.id)));
    };
    let mut more_after_page = false;
    for_each_archived(dir, filter, before.as_ref(), |(month, entry)| {
        if current.as_deref() != Some(month) {
            if current.is_some() {
                finish_month(&mut found, month_start);
                if found.len() >= limit {
                    more_after_page = true;
                    return false;
                }
            }
            current = Some(month.to_string());
            month_start = found.len();
        }
        if seen.insert(entry.id.clone()) {
            found.push(entry);
        }
        true
    })?;
    finish_month(&mut found, month_start);
    let has_more = more_after_page || found.len() > limit;
    found.truncate(limit);
    let next_cursor = has_more
        .then(|| found.last().map(|e| encode_cursor(e.timestamp, &e.id)))
        .flatten();
    Ok(ActivityPage {
        entries: found,
        next_cursor,
        total_estimate: None,
    })
}

fn encode_cursor(timestamp: i64, id: &str) -> String {
    format!("{timestamp}_{id}")
}

fn decode_cursor(cursor: &str) -> Result<(i64, String)> {
    let (ts, id) = cursor
        .split_once('_')
        .ok_or_else(|| ActivityStorageError::Cursor(cursor.to_string()))?;
    let ts: i64 = ts
        .parse()
        .map_err(|_| ActivityStorageError::Cursor(cursor.to_string()))?;
    Ok((ts, id.to_string()))
}

#[derive(Clone)]
pub struct ActivityRepository {
    pool: Pool,
    /// Where the retention sweep archives expired entries; read back by [`Self::list_archived`].
    archive_dir: Option<std::path::PathBuf>,
}

impl ActivityRepository {
    pub fn new(pool: Pool) -> Self {
        Self {
            pool,
            archive_dir: None,
        }
    }

    pub fn with_archive_dir(mut self, dir: std::path::PathBuf) -> Self {
        self.archive_dir = Some(dir);
        self
    }

    /// Whether the archive holds any entry `filter` matches, so the list offers to load it only
    /// when there is something to show. Stops at the first match.
    pub async fn has_archived(&self, filter: &ActivityFilter) -> bool {
        let Some(dir) = self.archive_dir.clone() else {
            return false;
        };
        let filter = filter.clone();
        tokio::task::spawn_blocking(move || {
            let mut found = false;
            let _ = for_each_archived(&dir, &filter, None, |_| {
                found = true;
                false
            });
            found
        })
        .await
        .unwrap_or(false)
    }

    /// A page of archived entries, newest first, continuing from `cursor` (an earlier page's
    /// `next_cursor`). Filters like [`Self::list_page`]. Each month file is one gzip stream read
    /// whole, so a page costs reading the months it spans.
    pub async fn list_archived(
        &self,
        filter: &ActivityFilter,
        cursor: Option<&str>,
        limit: usize,
    ) -> Result<ActivityPage> {
        let Some(dir) = self.archive_dir.clone() else {
            return Ok(ActivityPage {
                entries: Vec::new(),
                next_cursor: None,
                total_estimate: None,
            });
        };
        let before = cursor.map(decode_cursor).transpose()?;
        let filter = filter.clone();
        tokio::task::spawn_blocking(move || read_archived_page(&dir, &filter, before, limit))
            .await
            .map_err(|e| ActivityStorageError::Archive(e.to_string()))?
    }

    pub async fn get(&self, id: &str) -> Result<Option<ActivityEntry>> {
        let mut conn = self.pool.get().await?;
        let key = entry_key(id);
        let raw: Option<String> = conn.get(&key).await?;
        match raw {
            None => Ok(None),
            Some(raw) => serde_json::from_str(&raw)
                .map(Some)
                .map_err(|e| ActivityStorageError::Json(key, e)),
        }
    }

    /// Reads the stored retention window — `None` means nothing has been stored, which is *not*
    /// by itself "keep forever"; use [`retention_window`](Self::retention_window) for the window
    /// actually enforced. Read fresh on every [`append`](Self::append) call rather than cached in
    /// memory: writes are far less frequent than an admin's occasional retention-setting change
    /// would need to propagate, so the extra `GET` costs nothing that matters.
    pub async fn retention_secs(&self) -> Result<Option<i64>> {
        let mut conn = self.pool.get().await?;
        let raw: Option<i64> = conn.get(RETENTION_SECS_KEY).await?;
        Ok(raw)
    }

    /// Whether an admin has saved the setting at all — including "keep forever", which stores no
    /// window. This is what the settings popover needs to tell a fresh install's default window
    /// apart from a deliberate "forever".
    pub async fn retention_configured(&self) -> Result<bool> {
        let mut conn = self.pool.get().await?;
        let window: Option<i64> = conn.get(RETENTION_SECS_KEY).await?;
        if window.is_some() {
            return Ok(true);
        }
        let marked: bool = conn.exists(RETENTION_CONFIGURED_KEY).await?;
        Ok(marked)
    }

    /// The window actually enforced — `None` keeps every record forever.
    ///
    /// A stored window wins; otherwise an admin's explicit "forever" wins; otherwise the install
    /// has never been configured and gets [`DEFAULT_RETENTION_SECS`].
    pub async fn retention_window(&self) -> Result<Option<i64>> {
        if let Some(secs) = self.retention_secs().await? {
            return Ok((secs > 0).then_some(secs));
        }
        if self.retention_configured().await? {
            return Ok(None);
        }
        Ok(Some(Self::DEFAULT_RETENTION_SECS))
    }

    /// Stores a window (`Some`) or an explicit "keep forever" (`None`). Both mark the setting as
    /// configured so a later sweep cannot mistake "forever" for "never touched".
    pub async fn set_retention_secs(&self, secs: Option<i64>) -> Result<()> {
        let mut conn = self.pool.get().await?;
        match secs {
            Some(secs) => {
                let _: () = conn.set(RETENTION_SECS_KEY, secs).await?;
            }
            None => {
                let _: () = conn.del(RETENTION_SECS_KEY).await?;
            }
        }
        let _: () = conn.set(RETENTION_CONFIGURED_KEY, 1).await?;
        Ok(())
    }

    /// How long a record stays when nothing has configured a window: long enough to answer
    /// "who did what lately", short enough that a home server's log does not grow forever
    /// (~1,000 records/day at 1.5 KB each is 500 MB/year).
    pub const DEFAULT_RETENTION_SECS: i64 = 30 * 24 * 60 * 60;

    /// Deletes every record older than the configured window (default
    /// [`DEFAULT_RETENTION_SECS`]), including its index members. [`append`](Self::append)'s TTL
    /// only reaches the primary key — the shared zsets cannot expire a single member — so without
    /// this sweep every index would keep pointing at expired records, which `list_page` then has
    /// to skip one by one. Batched so one call never blocks Redis for long.
    pub async fn prune_expired(&self) -> Result<u64> {
        let Some(secs) = self.retention_window().await? else {
            return Ok(0);
        };
        let cutoff = lanrurugi_core::clock::now_secs() as i64 - secs;
        let mut total = 0u64;
        loop {
            let mut conn = self.pool.get().await?;
            let ids: Vec<String> = conn
                .zrangebyscore_limit(ORDER_KEY, "-inf", cutoff, 0, 500)
                .await?;
            if ids.is_empty() {
                break;
            }
            total += delete_records(&mut conn, &ids).await?;
        }
        Ok(total)
    }

    /// Prunes expired entries, first appending them to a gzipped JSONL archive under
    /// `archive_dir` (one file per UTC month, `activity-YYYY-MM.jsonl.gz`). Gzip members
    /// concatenate, so a later sweep appends rather than rewriting the month's file, and
    /// `MultiGzDecoder` reads the result as one stream. Archiving failure aborts the sweep before
    /// anything is deleted: the in-memory copy may be expendable, the only copy is not.
    pub async fn sweep_expired(
        &self,
        archive_dir: Option<&std::path::Path>,
    ) -> Result<RetentionSweep> {
        let Some(secs) = self.retention_window().await? else {
            return Ok(RetentionSweep::default());
        };
        let cutoff = lanrurugi_core::clock::now_secs() as i64 - secs;
        let mut sweep = RetentionSweep::default();
        loop {
            let mut conn = self.pool.get().await?;
            let ids: Vec<String> = conn
                .zrangebyscore_limit(ORDER_KEY, "-inf", cutoff, 0, 500)
                .await?;
            if ids.is_empty() {
                break;
            }
            if let Some(dir) = archive_dir {
                let keys: Vec<String> = ids.iter().map(|id| entry_key(id)).collect();
                let raw: Vec<Option<String>> = conn.mget(keys).await?;
                let entries: Vec<(i64, String)> = raw
                    .into_iter()
                    .flatten()
                    .filter_map(|stored| {
                        let entry: ActivityEntry = serde_json::from_str(&stored).ok()?;
                        Some((entry.timestamp, stored))
                    })
                    .collect();
                let dir = dir.to_path_buf();
                let count = entries.len() as u64;
                tokio::task::spawn_blocking(move || append_archive(&dir, &entries))
                    .await
                    .map_err(|e| ActivityStorageError::Archive(e.to_string()))?
                    .map_err(|e| ActivityStorageError::Archive(e.to_string()))?;
                sweep.archived += count;
            }
            sweep.pruned += delete_records(&mut conn, &ids).await?;
        }
        Ok(sweep)
    }

    /// [`sweep_expired`](Self::sweep_expired), but at most once per `interval_secs`.
    ///
    /// `serve` calls this at boot and again from a periodic tick; without the gate a supervisor
    /// that restarts the process would re-walk the whole index on every start for no benefit.
    /// `Ok(None)` means "not due yet".
    pub async fn sweep_if_due(
        &self,
        archive_dir: Option<&std::path::Path>,
        interval_secs: i64,
    ) -> Result<Option<RetentionSweep>> {
        if let Some(last) = self.swept_at().await? {
            let now = lanrurugi_core::clock::now_secs() as i64;
            if now.saturating_sub(last) < interval_secs {
                return Ok(None);
            }
        }
        let sweep = self.sweep_expired(archive_dir).await?;
        self.mark_swept().await?;
        Ok(Some(sweep))
    }

    /// When the last sweep finished — `None` when this install has never run one.
    pub async fn swept_at(&self) -> Result<Option<i64>> {
        let mut conn = self.pool.get().await?;
        let raw: Option<i64> = conn.get(SWEPT_AT_KEY).await?;
        Ok(raw)
    }

    async fn mark_swept(&self) -> Result<()> {
        let mut conn = self.pool.get().await?;
        let _: () = conn
            .set(SWEPT_AT_KEY, lanrurugi_core::clock::now_secs() as i64)
            .await?;
        Ok(())
    }

    /// Drops the per-file records a bulk library scan used to write: one `archive.ingest` per
    /// catalogued file (`after.source == "scanner"`) and the `metadata_plugin.autorun` record that
    /// linked back to it. On a 12k library that pair was ~22k of ~36k records. Uploads and
    /// downloads write their own ingest record with the real path/source, so no arrival is lost.
    /// Runs once (marker), because scanning every record is not free.
    pub async fn drop_scanner_ingest_noise(&self) -> Result<u64> {
        const DONE: &str = "LANRURUGI_ACTIVITY_SCANNER_CLEANED";
        {
            let mut conn = self.pool.get().await?;
            let done: bool = conn.exists(DONE).await?;
            if done {
                return Ok(0);
            }
        }

        // One walk collects both kinds; which autorun records go is decided after it, since SCAN's
        // order is arbitrary and an autorun record often comes before the ingest it names.
        let mut scanner_ids: std::collections::HashSet<String> = std::collections::HashSet::new();
        let mut doomed: Vec<String> = Vec::new();
        let mut autoruns: Vec<(String, String)> = Vec::new();
        let mut cursor = "0".to_string();
        loop {
            let mut conn = self.pool.get().await?;
            let (next, keys): (String, Vec<String>) = deadpool_redis::redis::cmd("SCAN")
                .arg(&cursor)
                .arg("MATCH")
                .arg("LANRURUGI_ACTIVITY_*")
                .arg("COUNT")
                .arg(500)
                .query_async(&mut *conn)
                .await?;
            cursor = next;
            let record_keys: Vec<&String> = keys
                .iter()
                .filter(|k| {
                    !k.starts_with("LANRURUGI_ACTIVITY_BY_")
                        && !k.starts_with("LANRURUGI_ACTIVITY_KNOWN")
                        // A `list_page` query's short-lived zsets: `MGET` on one is a WRONGTYPE
                        // error, not a missing record.
                        && !k.starts_with("LANRURUGI_ACTIVITY_TMP_")
                        && k.as_str() != ORDER_KEY
                        && k.as_str() != RETENTION_SECS_KEY
                        && k.as_str() != RETENTION_CONFIGURED_KEY
                        && k.as_str() != SWEPT_AT_KEY
                        && k.as_str() != DONE
                })
                .collect();
            if record_keys.is_empty() {
                if cursor == "0" {
                    break;
                }
                continue;
            }
            let owned: Vec<String> = record_keys.iter().map(|k| (*k).clone()).collect();
            let raws: Vec<Option<String>> = conn.mget(&owned).await?;
            for raw in raws.into_iter().flatten() {
                let Ok(entry) = serde_json::from_str::<ActivityEntry>(&raw) else {
                    continue;
                };
                match entry.action_type.as_str() {
                    action_types::ARCHIVE_INGEST
                        if entry
                            .after
                            .as_ref()
                            .and_then(|a| a.get("source"))
                            .and_then(|v| v.as_str())
                            == Some("scanner") =>
                    {
                        scanner_ids.insert(entry.id.clone());
                        doomed.push(entry.id);
                    }
                    action_types::METADATA_PLUGIN_AUTORUN => {
                        if let Some(source) = entry
                            .caused_by
                            .as_ref()
                            .and_then(|caused| caused.source_entry_id.clone())
                        {
                            autoruns.push((entry.id, source));
                        }
                    }
                    _ => {}
                }
            }
            if cursor == "0" {
                break;
            }
        }
        doomed.extend(
            autoruns
                .into_iter()
                .filter(|(_, source)| scanner_ids.contains(source))
                .map(|(id, _)| id),
        );
        if doomed.is_empty() {
            let mut conn = self.pool.get().await?;
            let _: () = conn.set(DONE, lanrurugi_core::clock::now_secs()).await?;
            return Ok(0);
        }

        let mut removed = 0u64;
        for chunk in doomed.chunks(500) {
            let mut conn = self.pool.get().await?;
            removed += delete_records(&mut conn, chunk).await?;
        }
        let mut conn = self.pool.get().await?;
        let _: () = conn.set(DONE, lanrurugi_core::clock::now_secs()).await?;
        Ok(removed)
    }

    /// Writes `entry` plus every index it participates in. `ttl_secs` (from
    /// [`retention_secs`](Self::retention_secs), read by the caller) applies **only** to the
    /// primary record key — `ORDER_KEY`/`by_actor_key`/`by_action_type_key` are long-lived
    /// structures shared by every entry, not this one entry's own key, so Redis's `EXPIRE` (which
    /// has no notion of "expire just this one member of a set") can't be pointed at them; a
    /// member whose primary record has since expired is instead pruned lazily the next time a
    /// query encounters it (see [`list_page`](Self::list_page)).
    pub async fn append(&self, entry: &ActivityEntry, ttl_secs: Option<i64>) -> Result<()> {
        let mut conn = self.pool.get().await?;
        let key = entry_key(&entry.id);
        let raw =
            serde_json::to_string(entry).map_err(|e| ActivityStorageError::Json(key.clone(), e))?;
        let actor_key = actor_index_key(&entry.actor);

        let _: () = conn.set(&key, raw).await?;
        let _: () = conn.zadd(ORDER_KEY, &entry.id, entry.timestamp).await?;
        let _: () = conn
            .zadd(by_actor_key(&actor_key), &entry.id, entry.timestamp)
            .await?;
        let _: () = conn.sadd(KNOWN_ACTORS_KEY, &actor_key).await?;
        let _: () = conn
            .zadd(
                by_action_type_key(&entry.action_type),
                &entry.id,
                entry.timestamp,
            )
            .await?;
        let _: () = conn
            .sadd(KNOWN_ACTION_TYPES_KEY, &entry.action_type)
            .await?;
        let _: () = conn
            .zadd(
                by_outcome_key(outcome_index_key(&entry.outcome)),
                &entry.id,
                entry.timestamp,
            )
            .await?;
        if let (Some(kind), Some(id)) = (entry.target.kind.as_deref(), entry.target.id.as_deref()) {
            let _: () = conn
                .zadd(target_index_key(kind, id), &entry.id, entry.timestamp)
                .await?;
        }

        if let Some(secs) = ttl_secs {
            let ttl = secs.max(1);
            let _: () = conn.expire(&key, ttl).await?;
        }
        Ok(())
    }

    /// Cursor-paginated, newest-first. `cursor: None` starts from the newest entry; `Some(cursor)`
    /// continues strictly before it (exclusive), so the boundary entry from the previous page is
    /// never repeated. `limit` is expected to already be clamped by the caller (API layer).
    ///
    /// Combines up to four filter dimensions:
    /// - time range alone (or no filter at all) → scans `ORDER_KEY` directly.
    /// - `actor_keys`/`action_types`/`outcome_keys`, each alone (one or more values) → a single
    ///   value scans its own `by_*_key(...)` directly; multiple values within the *same* dimension
    ///   are OR'd via a short-lived `ZUNIONSTORE`'d temp key (30s TTL, self-reaping) first, since a
    ///   single entry only ever has one actor/one action_type/one outcome (see
    ///   [`ActivityFilter::actor_keys`]'s own docs on why this is "any of", never "all of", within
    ///   one dimension).
    /// - two or more dimensions together → whichever direct/`ZUNIONSTORE`'d key each active
    ///   dimension resolved to are `ZINTERSTORE`'d pairwise into a further temp key (also 30s TTL)
    ///   as the final scan source, since every input carries the same score (this entry's own
    ///   timestamp) for any member it shares — `ZINTERSTORE`'s default SUM aggregation multiplies
    ///   the score by however many dimensions matched, but preserves relative order, so the same
    ///   `ZREVRANGEBYSCORE` pagination logic below still works unmodified against it regardless of
    ///   how many dimensions were combined.
    pub async fn list_page(
        &self,
        filter: &ActivityFilter,
        cursor: Option<&str>,
        limit: isize,
    ) -> Result<ActivityPage> {
        let mut conn = self.pool.get().await?;

        fn new_temp_key() -> String {
            format!("LANRURUGI_ACTIVITY_TMP_{}", uuid::Uuid::new_v4())
        }

        let mut temp_keys: Vec<String> = Vec::new();

        // Resolves one filter dimension's `Vec<String>` of OR'd values (e.g. `actor_keys`) into a
        // single Redis key to intersect against the others — `None` when the dimension carries no
        // filter at all (every entry passes), a direct `by_*_key` lookup for exactly one value, or
        // a fresh `ZUNIONSTORE`'d temp key when the caller selected more than one value within this
        // dimension.
        async fn resolve_dimension(
            conn: &mut deadpool_redis::Connection,
            values: &[String],
            key_fn: impl Fn(&str) -> String,
            temp_keys: &mut Vec<String>,
        ) -> Result<Option<String>> {
            match values {
                [] => Ok(None),
                [single] => Ok(Some(key_fn(single))),
                many => {
                    let tmp = new_temp_key();
                    let source_keys: Vec<String> = many.iter().map(|v| key_fn(v)).collect();
                    let _: () = conn.zunionstore(&tmp, &source_keys).await?;
                    let _: () = conn.expire(&tmp, 30).await?;
                    temp_keys.push(tmp.clone());
                    Ok(Some(tmp))
                }
            }
        }

        let actor_side =
            resolve_dimension(&mut conn, &filter.actor_keys, by_actor_key, &mut temp_keys).await?;
        let action_type_side = resolve_dimension(
            &mut conn,
            &filter.action_types,
            by_action_type_key,
            &mut temp_keys,
        )
        .await?;
        let outcome_side = resolve_dimension(
            &mut conn,
            &filter.outcome_keys,
            by_outcome_key,
            &mut temp_keys,
        )
        .await?;
        let target_side = filter.target_key.clone();

        let active_dimensions: Vec<String> =
            [actor_side, action_type_side, outcome_side, target_side]
                .into_iter()
                .flatten()
                .collect();

        let base_key = match active_dimensions.as_slice() {
            [] => ORDER_KEY.to_string(),
            [single] => single.clone(),
            many => {
                let tmp = new_temp_key();
                let _: () = conn.zinterstore(&tmp, many).await?;
                let _: () = conn.expire(&tmp, 30).await?;
                temp_keys.push(tmp.clone());
                tmp
            }
        };

        let max_score = filter.end_ts.unwrap_or(i64::MAX);
        let min_score = filter.start_ts.unwrap_or(i64::MIN);

        let max_bound = match cursor {
            None => max_score.to_string(),
            Some(c) => {
                let (ts, _id) = decode_cursor(c)?;
                // Exclusive upper bound — the cursor's own entry (already shown on the previous
                // page) must not reappear.
                format!("({ts}")
            }
        };

        // Over-fetch by one to know whether a next page exists without a second round-trip.
        let raw: Vec<(String, i64)> = conn
            .zrevrangebyscore_limit_withscores(&base_key, max_bound, min_score, 0, limit + 1)
            .await?;

        // Read before the temp keys are torn down below — `base_key` itself may *be* one of them
        // (whenever more than one filter dimension is active, see `active_dimensions` above), so
        // `ZCARD`ing it after `DEL` would always read back 0 regardless of how many entries
        // actually matched (a real bug this fixed: confirmed live, `total_estimate` silently came
        // back `0` for any multi-dimension or multi-value-within-one-dimension query despite
        // `entries` itself being correctly populated).
        let total_estimate: usize = conn.zcard(&base_key).await.unwrap_or(0);

        for tmp in &temp_keys {
            let _: () = conn.del(tmp).await?;
        }

        let has_more = raw.len() as isize > limit;
        let page_ids = &raw[..raw.len().min(limit as usize)];

        // One `MGET` for the whole page instead of one `GET` per entry: the page is 30 records,
        // and over the network those 30 round-trips — not the index walk — were its dominant
        // cost.
        let keys: Vec<String> = page_ids.iter().map(|(id, _score)| entry_key(id)).collect();
        let mut entries = Vec::with_capacity(page_ids.len());
        let mut dangling: Vec<String> = Vec::new();
        if !keys.is_empty() {
            let raws: Vec<Option<String>> = conn.mget(&keys).await?;
            for ((id, _score), raw) in page_ids.iter().zip(raws) {
                match raw {
                    // The primary record has expired since this id was indexed — lazily prune it
                    // rather than surfacing a hole in the page. Doesn't count against `limit`;
                    // the caller only ever sees real entries.
                    None => dangling.push(id.clone()),
                    Some(stored) => match serde_json::from_str::<ActivityEntry>(&stored) {
                        Ok(entry) => entries.push(entry),
                        Err(_) => dangling.push(id.clone()),
                    },
                }
            }
        }
        for id in &dangling {
            self.prune_dangling_index_entry(id).await?;
        }

        let next_cursor = if has_more {
            entries.last().map(|e| encode_cursor(e.timestamp, &e.id))
        } else {
            None
        };

        Ok(ActivityPage {
            entries,
            next_cursor,
            total_estimate: Some(total_estimate),
        })
    }

    /// Removes `id` from every long-lived index it might still be a member of — called when a
    /// query discovers the primary record itself has already expired. Cheap best-effort: doesn't
    /// know which actor/action_type indexes actually contain `id` without the (now-gone) record
    /// to read them from, so it removes from `ORDER_KEY` unconditionally and leaves the
    /// actor/action_type sorted sets to the same lazy pruning the next time a query over *that*
    /// specific index happens to walk past this id.
    async fn prune_dangling_index_entry(&self, id: &str) -> Result<()> {
        let mut conn = self.pool.get().await?;
        let _: () = conn.zrem(ORDER_KEY, id).await?;
        Ok(())
    }

    /// Re-derives `by_outcome_key`'s two sorted sets (`"success"`/`"failure"`) from every entry
    /// still tracked in `ORDER_KEY` — needed because `outcome` didn't always exist on
    /// `ActivityEntry`: every entry written before this field shipped was never indexed by outcome
    /// at all (`append` only ever adds a new entry to this index at write time, never retroactively
    /// re-indexes an old one), so filtering by outcome on an instance with pre-existing activity
    /// history silently returned nothing for either "success" or "failure" until this ran once
    /// (confirmed live: an instance with real history returned zero entries for `outcome=success`
    /// despite `GET /activity` with no filter at all showing plenty of success entries). Safe to
    /// run repeatedly — each `ZADD` on an already-indexed entry is a harmless no-op — and cheap on
    /// an already-backfilled instance. Called unconditionally on every `serve` boot
    /// (`lanrurugi-server/src/main.rs`), same "run it every startup" pattern as
    /// `lanrurugi_storage::rebuild::backfill_reverse_indexes`.
    pub async fn backfill_outcome_index(&self) -> Result<usize> {
        let mut conn = self.pool.get().await?;
        let ids: Vec<String> = conn.zrange(ORDER_KEY, 0, -1).await?;
        let mut backfilled = 0usize;
        for id in ids {
            let Some(entry) = self.get(&id).await? else {
                continue;
            };
            let _: () = conn
                .zadd(
                    by_outcome_key(outcome_index_key(&entry.outcome)),
                    &entry.id,
                    entry.timestamp,
                )
                .await?;
            if let (Some(kind), Some(target_id)) =
                (entry.target.kind.as_deref(), entry.target.id.as_deref())
            {
                let _: () = conn
                    .zadd(
                        target_index_key(kind, target_id),
                        &entry.id,
                        entry.timestamp,
                    )
                    .await?;
            }
            backfilled += 1;
        }
        Ok(backfilled)
    }

    /// Every action type / actor key that has ever appeared, filtered down to only those with at
    /// least one entry still actually present (an expired-out action type/actor no longer offers
    /// itself as a filterable candidate — see this module's own docs on `KNOWN_ACTORS_KEY`).
    pub async fn facets(&self) -> Result<ActivityFacets> {
        let mut conn = self.pool.get().await?;
        let known_actors: Vec<String> = conn.smembers(KNOWN_ACTORS_KEY).await?;
        let known_action_types: Vec<String> = conn.smembers(KNOWN_ACTION_TYPES_KEY).await?;

        let mut actors = Vec::new();
        for actor in known_actors {
            let count: usize = conn.zcard(by_actor_key(&actor)).await?;
            if count > 0 {
                actors.push(ActivityFacetValue {
                    value: actor,
                    count,
                });
            }
        }

        let mut action_types = Vec::new();
        for action_type in known_action_types {
            let count: usize = conn.zcard(by_action_type_key(&action_type)).await?;
            if count > 0 {
                action_types.push(ActivityFacetValue {
                    value: action_type,
                    count,
                });
            }
        }

        Ok(ActivityFacets {
            action_types,
            actors,
        })
    }

    /// Removes the primary record and every index entry pointing at it. Idempotent — deleting an
    /// already-absent id is a no-op, matching [`crate::api_tokens::ApiTokenRepository::delete`]'s
    /// own convention.
    pub async fn delete(&self, id: &str) -> Result<Option<ActivityEntry>> {
        let Some(entry) = self.get(id).await? else {
            return Ok(None);
        };
        let mut conn = self.pool.get().await?;
        let actor_key = actor_index_key(&entry.actor);
        let _: () = conn.del(entry_key(id)).await?;
        let _: () = conn.zrem(ORDER_KEY, id).await?;
        let _: () = conn.zrem(by_actor_key(&actor_key), id).await?;
        let _: () = conn
            .zrem(by_action_type_key(&entry.action_type), id)
            .await?;
        let _: () = conn
            .zrem(by_outcome_key(outcome_index_key(&entry.outcome)), id)
            .await?;
        if let (Some(kind), Some(target_id)) =
            (entry.target.kind.as_deref(), entry.target.id.as_deref())
        {
            let _: () = conn.zrem(target_index_key(kind, target_id), id).await?;
        }
        Ok(Some(entry))
    }

    /// Moves an entry to another action type: drops it from the old type's index and writes it back
    /// under the new one. `false` when the entry is gone or already of that type.
    pub async fn retype(&self, id: &str, action_type: &str, ttl_secs: Option<i64>) -> Result<bool> {
        let Some(mut entry) = self.get(id).await? else {
            return Ok(false);
        };
        if entry.action_type == action_type {
            return Ok(false);
        }
        let mut conn = self.pool.get().await?;
        let _: () = conn
            .zrem(by_action_type_key(&entry.action_type), id)
            .await?;
        entry.action_type = action_type.to_string();
        self.append(&entry, ttl_secs).await?;
        Ok(true)
    }

    /// One-time retype of ingest entries recorded before [`action_types::ARCHIVE_REPLACE`] existed
    /// whose `after.replaced` lists the revisions they replaced. Guarded by a marker key, so later
    /// starts cost one `EXISTS`; returns how many were moved.
    pub async fn backfill_replace_type(&self, ttl_secs: Option<i64>) -> Result<usize> {
        const MARKER: &str = "LANRURUGI_ACTIVITY_REPLACE_TYPE_BACKFILLED";
        let mut conn = self.pool.get().await?;
        if conn.exists(MARKER).await? {
            return Ok(0);
        }
        let ids: Vec<String> = conn
            .zrange(by_action_type_key(action_types::ARCHIVE_INGEST), 0, -1)
            .await?;
        let mut moved = 0;
        for chunk in ids.chunks(500) {
            let keys: Vec<String> = chunk.iter().map(|id| entry_key(id)).collect();
            let raws: Vec<Option<String>> = deadpool_redis::redis::cmd("MGET")
                .arg(&keys)
                .query_async(&mut conn)
                .await?;
            for (id, raw) in chunk.iter().zip(raws) {
                let Some(entry) =
                    raw.and_then(|raw| serde_json::from_str::<ActivityEntry>(&raw).ok())
                else {
                    continue;
                };
                let replaced = entry
                    .after
                    .as_ref()
                    .and_then(|after| after.get("replaced"))
                    .and_then(|r| r.as_array())
                    .is_some_and(|r| !r.is_empty());
                if replaced
                    && self
                        .retype(id, action_types::ARCHIVE_REPLACE, ttl_secs)
                        .await?
                {
                    moved += 1;
                }
            }
        }
        let _: () = conn.set(MARKER, "1").await?;
        Ok(moved)
    }

    /// Every recorded replacement still in the log: the archive that replaced an older revision,
    /// and when.
    pub async fn replacement_targets(&self) -> Result<Vec<(String, i64)>> {
        let mut conn = self.pool.get().await?;
        let ids: Vec<String> = conn
            .zrange(by_action_type_key(action_types::ARCHIVE_REPLACE), 0, -1)
            .await?;
        let mut out = Vec::new();
        for chunk in ids.chunks(500) {
            let keys: Vec<String> = chunk.iter().map(|id| entry_key(id)).collect();
            let raws: Vec<Option<String>> = deadpool_redis::redis::cmd("MGET")
                .arg(&keys)
                .query_async(&mut conn)
                .await?;
            out.extend(raws.into_iter().filter_map(|raw| {
                let entry = serde_json::from_str::<ActivityEntry>(&raw?).ok()?;
                Some((entry.target.id?, entry.timestamp))
            }));
        }
        Ok(out)
    }

    /// Bulk delete — a plain loop over [`delete`](Self::delete). Not pipelined: activity-record
    /// deletion is a rare, Session-only, human-triggered action (see `require_session`'s own
    /// gating in the API layer), never a hot path, so the simplicity of reusing the single-delete
    /// method outweighs any pipelining benefit.
    pub async fn delete_many(&self, ids: &[String]) -> Result<u32> {
        let mut deleted = 0u32;
        for id in ids {
            if self.delete(id).await?.is_some() {
                deleted += 1;
            }
        }
        Ok(deleted)
    }
}

/// Removes `ids`' records and every index member that names them, in one atomic pipeline.
async fn delete_records(conn: &mut deadpool_redis::Connection, ids: &[String]) -> Result<u64> {
    let keys: Vec<String> = ids.iter().map(|id| entry_key(id)).collect();
    let raws: Vec<Option<String>> = conn.mget(&keys).await?;
    let mut pipe = deadpool_redis::redis::pipe();
    pipe.atomic();
    for (id, raw) in ids.iter().zip(raws) {
        pipe.zrem(ORDER_KEY, id).ignore();
        pipe.del(entry_key(id)).ignore();
        if let Some(raw) = raw
            && let Ok(entry) = serde_json::from_str::<ActivityEntry>(&raw)
        {
            pipe.zrem(by_actor_key(&actor_index_key(&entry.actor)), id)
                .ignore();
            pipe.zrem(by_action_type_key(&entry.action_type), id)
                .ignore();
            pipe.zrem(by_outcome_key(outcome_index_key(&entry.outcome)), id)
                .ignore();
            if let (Some(kind), Some(target_id)) =
                (entry.target.kind.as_deref(), entry.target.id.as_deref())
            {
                pipe.zrem(target_index_key(kind, target_id), id).ignore();
            }
        }
    }
    let _: () = pipe.query_async(conn).await?;
    Ok(ids.len() as u64)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn the_archive_appends_one_gzip_member_per_sweep() {
        use std::io::Read as _;
        let dir = tempfile::tempdir().unwrap();
        let at = 1_700_000_000; // 2023-11-14, UTC
        append_archive(dir.path(), &[(at, r#"{"id":"a"}"#.to_string())]).unwrap();
        append_archive(dir.path(), &[(at, r#"{"id":"b"}"#.to_string())]).unwrap();
        let path = dir.path().join("activity-2023-11.jsonl.gz");
        let mut text = String::new();
        flate2::read::MultiGzDecoder::new(std::fs::File::open(path).unwrap())
            .read_to_string(&mut text)
            .unwrap();
        assert_eq!(text, "{\"id\":\"a\"}\n{\"id\":\"b\"}\n");
    }

    /// Pages run newest first across month files, continue from the cursor without repeats, skip
    /// a record archived twice, and apply the same filters as the live list.
    #[test]
    fn archived_entries_page_newest_first_across_months() {
        let dir = tempfile::tempdir().unwrap();
        let nov = 1_700_000_000; // 2023-11-14
        let dec = 1_702_000_000; // 2023-12-08
        let line = |id: &str, at: i64, action: &str| {
            let entry = sample_entry(id, at, session_actor(), action);
            (at, serde_json::to_string(&entry).unwrap())
        };
        append_archive(
            dir.path(),
            &[
                line("n1", nov, "archive.ingest"),
                line("n2", nov + 1, "tag.update"),
            ],
        )
        .unwrap();
        append_archive(
            dir.path(),
            &[
                line("d1", dec, "archive.ingest"),
                line("d2", dec + 1, "archive.ingest"),
            ],
        )
        .unwrap();
        // The same record again, as an interrupted sweep would leave it.
        append_archive(dir.path(), &[line("d2", dec + 1, "archive.ingest")]).unwrap();

        let all = ActivityFilter::default();
        let first = read_archived_page(dir.path(), &all, None, 2).unwrap();
        let ids: Vec<&str> = first.entries.iter().map(|e| e.id.as_str()).collect();
        assert_eq!(ids, ["d2", "d1"]);
        let cursor = decode_cursor(first.next_cursor.as_deref().unwrap()).unwrap();
        let second = read_archived_page(dir.path(), &all, Some(cursor), 2).unwrap();
        let ids: Vec<&str> = second.entries.iter().map(|e| e.id.as_str()).collect();
        assert_eq!(ids, ["n2", "n1"]);
        assert!(second.next_cursor.is_none());

        let ingest = ActivityFilter {
            action_types: vec!["archive.ingest".to_string()],
            ..ActivityFilter::default()
        };
        let page = read_archived_page(dir.path(), &ingest, None, 10).unwrap();
        let ids: Vec<&str> = page.entries.iter().map(|e| e.id.as_str()).collect();
        assert_eq!(ids, ["d2", "d1", "n1"]);

        let november = ActivityFilter {
            end_ts: Some(nov + 100),
            ..ActivityFilter::default()
        };
        let page = read_archived_page(dir.path(), &november, None, 10).unwrap();
        assert_eq!(page.entries.len(), 2);
        let mut matched = 0;
        for_each_archived(dir.path(), &ingest, None, |_| {
            matched += 1;
            false
        })
        .unwrap();
        assert_eq!(matched, 1, "stops at the first match");
        let nothing = ActivityFilter {
            action_types: vec!["token.create".to_string()],
            ..ActivityFilter::default()
        };
        let mut any = false;
        for_each_archived(dir.path(), &nothing, None, |_| {
            any = true;
            false
        })
        .unwrap();
        assert!(!any);
        assert!(read_archived_page(&dir.path().join("none"), &all, None, 10)
            .unwrap()
            .entries
            .is_empty());
    }

    async fn test_pool() -> Option<Pool> {
        crate::test_support::test_pool().await
    }

    fn sample_entry(id: &str, timestamp: i64, actor: Actor, action_type: &str) -> ActivityEntry {
        ActivityEntry {
            id: id.to_string(),
            timestamp,
            actor,
            auto_or_manual: AutoOrManual::Manual,
            action_type: action_type.to_string(),
            target: ActivityTarget {
                id: Some("archive-1".to_string()),
                label: Some("Some Archive".to_string()),
                kind: Some("archive".to_string()),
            },
            outcome: Outcome::Success,
            client_ip: Some("127.0.0.1".to_string()),
            device_info: None,
            device_name: None,
            before: None,
            after: None,
            caused_by: None,
        }
    }

    fn session_actor() -> Actor {
        Actor {
            kind: ActorKind::Session,
            id: None,
            display_name: None,
        }
    }

    /// A fresh, real-time-derived base timestamp for each test run — real-world confirmed
    /// necessary: a previous version of these tests used small fixed literals (1_000, 2_000, ...)
    /// shared across every test function, which meant a *prior* failed run's own
    /// panicked-before-cleanup entries (still sitting in the shared `ORDER_KEY`/index sorted
    /// sets against the same test Redis instance every run reuses) collided on identical scores
    /// with a subsequent run's freshly-appended entries — `ZREVRANGEBYSCORE`'s tie-breaking on
    /// equal scores falls back to member (id) lexical order, not insertion order, so a collision
    /// silently produced a wrong-but-plausible-looking ordering instead of an obvious error.
    /// Deriving the base from the real clock makes every test run's own timestamps effectively
    /// unique regardless of what a previous failed run left behind, without needing a `FLUSHDB`
    /// between runs.
    ///
    /// **Seconds, not nanoseconds** — a real, live-caught bug: an earlier version of this
    /// function used `.as_nanos()`, which at today's wall-clock time is already past 1.7×10^18,
    /// well beyond `f64`'s exact-integer range (±2^53 ≈ 9×10^15 — Redis sorted-set scores are
    /// IEEE-754 doubles, per `ZADD`'s own docs). Every one of a test's own small same-base offsets
    /// (`base`, `base + 50`, `base + 100`, ...) silently rounded to the *same* representable
    /// double, so entries that should have had distinct, orderable scores all landed on one
    /// identical score instead — confirmed live via `ZRANGE ... WITHSCORES` showing three
    /// supposedly-different entries sharing the exact same score. `timestamp` is documented as
    /// Unix *seconds* everywhere else in this module (`ActivityEntry::timestamp`'s own doc
    /// comment) anyway, so `.as_secs()` is also the semantically correct unit here, not just the
    /// one that happens to avoid the precision cliff.
    fn test_time_base() -> i64 {
        std::time::SystemTime::now()
            .duration_since(std::time::UNIX_EPOCH)
            .expect("system clock is before UNIX_EPOCH")
            .as_secs() as i64
    }

    #[tokio::test]
    async fn retype_moves_an_entry_between_action_type_indexes() {
        let Some(pool) = test_pool().await else {
            eprintln!("skipping: LANRURUGI_TEST_REDIS_URL not set");
            return;
        };
        let repo = ActivityRepository::new(pool.clone());
        // Run-unique types: every test in this module shares one Redis.
        let unique = uuid::Uuid::new_v4().simple().to_string();
        let from = format!("test_from.{unique}");
        let to = format!("test_to.{unique}");
        let id = uuid::Uuid::new_v4().to_string();
        repo.append(
            &sample_entry(&id, test_time_base(), session_actor(), &from),
            None,
        )
        .await
        .unwrap();

        assert!(repo.retype(&id, &to, None).await.unwrap());
        assert_eq!(repo.get(&id).await.unwrap().unwrap().action_type, to);
        let mut conn = pool.get().await.unwrap();
        let old: usize = conn.zcard(by_action_type_key(&from)).await.unwrap();
        let new: usize = conn.zcard(by_action_type_key(&to)).await.unwrap();
        assert_eq!((old, new), (0, 1));
        // Already of that type: nothing to do.
        assert!(!repo.retype(&id, &to, None).await.unwrap());

        repo.delete(&id).await.unwrap();
    }

    #[tokio::test]
    async fn appends_and_gets_an_entry() {
        let Some(pool) = test_pool().await else {
            eprintln!("skipping: LANRURUGI_TEST_REDIS_URL not set");
            return;
        };
        let repo = ActivityRepository::new(pool);
        let id = uuid::Uuid::new_v4().to_string();
        let entry = sample_entry(
            &id,
            test_time_base(),
            session_actor(),
            action_types::ARCHIVE_DELETE,
        );

        repo.append(&entry, None).await.unwrap();
        let fetched = repo.get(&id).await.unwrap().unwrap();
        assert_eq!(fetched.action_type, action_types::ARCHIVE_DELETE);
        assert_eq!(fetched.target.label.as_deref(), Some("Some Archive"));

        repo.delete(&id).await.unwrap();
    }

    #[tokio::test]
    async fn list_page_returns_newest_first_and_paginates_via_cursor() {
        let Some(pool) = test_pool().await else {
            eprintln!("skipping: LANRURUGI_TEST_REDIS_URL not set");
            return;
        };
        let repo = ActivityRepository::new(pool);
        let base = test_time_base();
        // A test-run-unique action type (not `ActivityFilter::default()`'s unfiltered scan of the
        // *global* `ORDER_KEY`) — real-world confirmed necessary: `cargo test` runs test functions
        // concurrently by default, and every test in this module shares the same Redis instance
        // (`LANRURUGI_TEST_REDIS_URL`), so an unfiltered query here would non-deterministically
        // also see entries other *concurrently running* tests in this same file had already
        // appended to that same shared global index — `test_time_base()` alone only solves
        // collisions *across separate test runs*, not concurrent tests *within* one run scanning
        // the same unfiltered index. Filtering by a unique-per-run action type scans this test's
        // own dedicated `by_action_type_key` sorted set instead, which only this test ever writes
        // to.
        let action_type = format!("test.list_page.{}", uuid::Uuid::new_v4());
        let ids: Vec<String> = (0..5).map(|_| uuid::Uuid::new_v4().to_string()).collect();
        for (i, id) in ids.iter().enumerate() {
            let entry = sample_entry(id, base + i as i64, session_actor(), &action_type);
            repo.append(&entry, None).await.unwrap();
        }
        let filter = ActivityFilter {
            action_types: vec![action_type.clone()],
            ..Default::default()
        };

        let page1 = repo.list_page(&filter, None, 2).await.unwrap();
        assert_eq!(page1.entries.len(), 2);
        // Newest first: entries[4] then entries[3].
        assert_eq!(page1.entries[0].id, ids[4]);
        assert_eq!(page1.entries[1].id, ids[3]);
        assert!(page1.next_cursor.is_some());

        let page2 = repo
            .list_page(&filter, page1.next_cursor.as_deref(), 2)
            .await
            .unwrap();
        assert_eq!(page2.entries.len(), 2);
        assert_eq!(page2.entries[0].id, ids[2]);
        assert_eq!(page2.entries[1].id, ids[1]);
        // No id repeated across pages.
        assert_ne!(page1.entries[1].id, page2.entries[0].id);

        for id in &ids {
            repo.delete(id).await.unwrap();
        }
    }

    #[tokio::test]
    async fn filters_by_actor_and_action_type_combined() {
        let Some(pool) = test_pool().await else {
            eprintln!("skipping: LANRURUGI_TEST_REDIS_URL not set");
            return;
        };
        let repo = ActivityRepository::new(pool);
        let base = test_time_base();
        let token_actor = Actor {
            kind: ActorKind::Token,
            id: Some("tok-1".to_string()),
            display_name: Some("Mihon phone".to_string()),
        };

        let matching_id = uuid::Uuid::new_v4().to_string();
        repo.append(
            &sample_entry(
                &matching_id,
                base,
                token_actor.clone(),
                action_types::ARCHIVE_DELETE,
            ),
            None,
        )
        .await
        .unwrap();

        // Same actor, different action type — must NOT match the combined filter.
        let wrong_action_id = uuid::Uuid::new_v4().to_string();
        repo.append(
            &sample_entry(
                &wrong_action_id,
                base + 1,
                token_actor.clone(),
                action_types::ARCHIVE_RENAME,
            ),
            None,
        )
        .await
        .unwrap();

        // Same action type, different actor — must NOT match the combined filter.
        let wrong_actor_id = uuid::Uuid::new_v4().to_string();
        repo.append(
            &sample_entry(
                &wrong_actor_id,
                base + 2,
                session_actor(),
                action_types::ARCHIVE_DELETE,
            ),
            None,
        )
        .await
        .unwrap();

        let filter = ActivityFilter {
            actor_keys: vec!["token:tok-1".to_string()],
            action_types: vec![action_types::ARCHIVE_DELETE.to_string()],
            ..Default::default()
        };
        let page = repo.list_page(&filter, None, 10).await.unwrap();
        assert_eq!(page.entries.len(), 1);
        assert_eq!(page.entries[0].id, matching_id);

        repo.delete(&matching_id).await.unwrap();
        repo.delete(&wrong_action_id).await.unwrap();
        repo.delete(&wrong_actor_id).await.unwrap();
    }

    #[tokio::test]
    async fn filters_by_multiple_action_types_and_multiple_actors_ored_together() {
        let Some(pool) = test_pool().await else {
            eprintln!("skipping: LANRURUGI_TEST_REDIS_URL not set");
            return;
        };
        let repo = ActivityRepository::new(pool);
        let base = test_time_base();
        // Test-run-unique action types (same reasoning as the other list_page tests' own doc
        // comments — several tests share one Redis instance and run concurrently).
        let action_a = format!("test.multi.a.{}", uuid::Uuid::new_v4());
        let action_b = format!("test.multi.b.{}", uuid::Uuid::new_v4());
        let action_other = format!("test.multi.other.{}", uuid::Uuid::new_v4());
        let token_actor = Actor {
            kind: ActorKind::Token,
            id: Some(format!("tok-multi-{}", uuid::Uuid::new_v4())),
            display_name: Some("Mihon phone".to_string()),
        };

        let matches_action_a = uuid::Uuid::new_v4().to_string();
        repo.append(
            &sample_entry(&matches_action_a, base, session_actor(), &action_a),
            None,
        )
        .await
        .unwrap();
        let matches_action_b = uuid::Uuid::new_v4().to_string();
        repo.append(
            &sample_entry(&matches_action_b, base + 1, session_actor(), &action_b),
            None,
        )
        .await
        .unwrap();
        // Neither of the two requested action types — must not match.
        let matches_neither = uuid::Uuid::new_v4().to_string();
        repo.append(
            &sample_entry(&matches_neither, base + 2, session_actor(), &action_other),
            None,
        )
        .await
        .unwrap();

        // `action_types: [a, b]` alone (no actor filter) is an OR — both real entries appear,
        // the unrelated third one doesn't.
        let action_only_filter = ActivityFilter {
            action_types: vec![action_a.clone(), action_b.clone()],
            ..Default::default()
        };
        let page = repo.list_page(&action_only_filter, None, 10).await.unwrap();
        let ids: std::collections::HashSet<_> = page.entries.iter().map(|e| e.id.clone()).collect();
        assert_eq!(ids.len(), 2);
        assert!(ids.contains(&matches_action_a));
        assert!(ids.contains(&matches_action_b));
        assert!(!ids.contains(&matches_neither));

        // Combined with a multi-actor OR filter that only actually covers `session` (not the
        // token actor) — still returns both, since `actor_keys: [session, token:...]` is itself
        // an OR and both real entries were written by `session_actor()`.
        let combined_filter = ActivityFilter {
            action_types: vec![action_a.clone(), action_b.clone()],
            actor_keys: vec!["session".to_string(), actor_index_key(&token_actor)],
            ..Default::default()
        };
        let page2 = repo.list_page(&combined_filter, None, 10).await.unwrap();
        let ids2: std::collections::HashSet<_> =
            page2.entries.iter().map(|e| e.id.clone()).collect();
        assert_eq!(ids2.len(), 2);
        assert!(ids2.contains(&matches_action_a));
        assert!(ids2.contains(&matches_action_b));

        repo.delete(&matches_action_a).await.unwrap();
        repo.delete(&matches_action_b).await.unwrap();
        repo.delete(&matches_neither).await.unwrap();
    }

    #[tokio::test]
    async fn filters_by_time_range() {
        let Some(pool) = test_pool().await else {
            eprintln!("skipping: LANRURUGI_TEST_REDIS_URL not set");
            return;
        };
        let repo = ActivityRepository::new(pool);
        let base = test_time_base();
        // Test-run-unique action type — same concurrent-tests-share-one-Redis-instance reasoning
        // as `list_page_returns_newest_first_and_paginates_via_cursor`'s own doc comment: without
        // this, another test's own entries could coincidentally land inside this test's
        // `[start_ts, end_ts]` window (scanned via the shared global `ORDER_KEY` when no
        // action_type filter narrows it down) and inflate the expected count of 1.
        let action_type = format!("test.time_range.{}", uuid::Uuid::new_v4());
        let early_id = uuid::Uuid::new_v4().to_string();
        let in_range_id = uuid::Uuid::new_v4().to_string();
        let late_id = uuid::Uuid::new_v4().to_string();
        repo.append(
            &sample_entry(&early_id, base, session_actor(), &action_type),
            None,
        )
        .await
        .unwrap();
        repo.append(
            &sample_entry(&in_range_id, base + 50, session_actor(), &action_type),
            None,
        )
        .await
        .unwrap();
        repo.append(
            &sample_entry(&late_id, base + 100, session_actor(), &action_type),
            None,
        )
        .await
        .unwrap();

        let filter = ActivityFilter {
            start_ts: Some(base + 10),
            end_ts: Some(base + 90),
            action_types: vec![action_type],
            ..Default::default()
        };
        let page = repo.list_page(&filter, None, 10).await.unwrap();
        assert_eq!(page.entries.len(), 1);
        assert_eq!(page.entries[0].id, in_range_id);

        repo.delete(&early_id).await.unwrap();
        repo.delete(&in_range_id).await.unwrap();
        repo.delete(&late_id).await.unwrap();
    }

    #[tokio::test]
    async fn expiring_entry_carries_a_real_redis_ttl() {
        let Some(pool) = test_pool().await else {
            eprintln!("skipping: LANRURUGI_TEST_REDIS_URL not set");
            return;
        };
        let repo = ActivityRepository::new(pool.clone());
        let id = uuid::Uuid::new_v4().to_string();
        let entry = sample_entry(
            &id,
            test_time_base(),
            session_actor(),
            action_types::ARCHIVE_DELETE,
        );
        repo.append(&entry, Some(3_600)).await.unwrap();

        let mut conn = pool.get().await.unwrap();
        let ttl: i64 = deadpool_redis::redis::cmd("TTL")
            .arg(entry_key(&id))
            .query_async(&mut conn)
            .await
            .unwrap();
        assert!(ttl > 0 && ttl <= 3_600, "got {ttl}");

        repo.delete(&id).await.unwrap();
    }

    #[tokio::test]
    async fn permanent_entry_carries_no_ttl() {
        let Some(pool) = test_pool().await else {
            eprintln!("skipping: LANRURUGI_TEST_REDIS_URL not set");
            return;
        };
        let repo = ActivityRepository::new(pool.clone());
        let id = uuid::Uuid::new_v4().to_string();
        let entry = sample_entry(
            &id,
            test_time_base(),
            session_actor(),
            action_types::ARCHIVE_DELETE,
        );
        repo.append(&entry, None).await.unwrap();

        let mut conn = pool.get().await.unwrap();
        let ttl: i64 = deadpool_redis::redis::cmd("TTL")
            .arg(entry_key(&id))
            .query_async(&mut conn)
            .await
            .unwrap();
        assert_eq!(ttl, -1, "a permanent entry must carry no TTL at all");

        repo.delete(&id).await.unwrap();
    }

    #[tokio::test]
    async fn facets_omits_action_types_and_actors_with_no_remaining_entries() {
        let Some(pool) = test_pool().await else {
            eprintln!("skipping: LANRURUGI_TEST_REDIS_URL not set");
            return;
        };
        let repo = ActivityRepository::new(pool);
        let id = uuid::Uuid::new_v4().to_string();
        repo.append(
            &sample_entry(
                &id,
                test_time_base(),
                session_actor(),
                action_types::CATEGORY_CREATE,
            ),
            None,
        )
        .await
        .unwrap();

        let facets_before = repo.facets().await.unwrap();
        assert!(facets_before
            .action_types
            .iter()
            .any(|f| f.value == action_types::CATEGORY_CREATE));
        assert!(facets_before.actors.iter().any(|f| f.value == "session"));

        repo.delete(&id).await.unwrap();

        let facets_after = repo.facets().await.unwrap();
        assert!(
            !facets_after
                .action_types
                .iter()
                .any(|f| f.value == action_types::CATEGORY_CREATE && f.count > 0),
            "a fully-deleted action type must not still claim entries"
        );
    }

    #[tokio::test]
    async fn delete_removes_the_primary_record_and_every_index_entry() {
        let Some(pool) = test_pool().await else {
            eprintln!("skipping: LANRURUGI_TEST_REDIS_URL not set");
            return;
        };
        let repo = ActivityRepository::new(pool);
        let id = uuid::Uuid::new_v4().to_string();
        let entry = sample_entry(
            &id,
            test_time_base(),
            session_actor(),
            action_types::TOKEN_CREATE,
        );
        repo.append(&entry, None).await.unwrap();

        let deleted = repo.delete(&id).await.unwrap();
        assert!(deleted.is_some());
        assert_eq!(repo.get(&id).await.unwrap(), None);

        let page = repo
            .list_page(
                &ActivityFilter {
                    action_types: vec![action_types::TOKEN_CREATE.to_string()],
                    ..Default::default()
                },
                None,
                10,
            )
            .await
            .unwrap();
        assert!(
            !page.entries.iter().any(|e| e.id == id),
            "deleted entry must not still appear in its action-type index"
        );

        // Idempotent.
        assert_eq!(repo.delete(&id).await.unwrap(), None);
    }

    #[tokio::test]
    async fn retention_secs_round_trips_and_defaults_to_none() {
        let Some(pool) = test_pool().await else {
            eprintln!("skipping: LANRURUGI_TEST_REDIS_URL not set");
            return;
        };
        let lock = crate::test_support::RedisTestLock::acquire(&pool, "activity-retention").await;
        let repo = ActivityRepository::new(pool);

        repo.set_retention_secs(None).await.unwrap();
        assert_eq!(repo.retention_secs().await.unwrap(), None);

        repo.set_retention_secs(Some(86_400 * 30)).await.unwrap();
        assert_eq!(repo.retention_secs().await.unwrap(), Some(86_400 * 30));

        repo.set_retention_secs(None).await.unwrap();
        assert_eq!(repo.retention_secs().await.unwrap(), None);

        // Leave the shared Redis as we found it: `set_retention_secs(None)` now also marks the
        // setting as configured, which would change what other tests see.
        let mut conn = repo.pool.get().await.unwrap();
        let _: () = conn
            .del((RETENTION_SECS_KEY, RETENTION_CONFIGURED_KEY))
            .await
            .unwrap();
        lock.release().await;
    }

    #[tokio::test]
    async fn an_untouched_window_is_the_default_but_an_explicit_forever_is_forever() {
        let Some(pool) = test_pool().await else {
            eprintln!("skipping: LANRURUGI_TEST_REDIS_URL not set");
            return;
        };
        let lock = crate::test_support::RedisTestLock::acquire(&pool, "activity-retention").await;
        let repo = ActivityRepository::new(pool.clone());
        let mut conn = repo.pool.get().await.unwrap();
        let _: () = conn
            .del((RETENTION_SECS_KEY, RETENTION_CONFIGURED_KEY))
            .await
            .unwrap();

        assert!(!repo.retention_configured().await.unwrap());
        assert_eq!(
            repo.retention_window().await.unwrap(),
            Some(ActivityRepository::DEFAULT_RETENTION_SECS)
        );

        repo.set_retention_secs(None).await.unwrap();
        assert!(repo.retention_configured().await.unwrap());
        assert_eq!(repo.retention_window().await.unwrap(), None);

        repo.set_retention_secs(Some(7 * 86_400)).await.unwrap();
        assert_eq!(repo.retention_window().await.unwrap(), Some(7 * 86_400));

        // 0 (and anything negative) has always meant "no window", not "expire immediately".
        repo.set_retention_secs(Some(0)).await.unwrap();
        assert_eq!(repo.retention_window().await.unwrap(), None);

        let _: () = conn
            .del((RETENTION_SECS_KEY, RETENTION_CONFIGURED_KEY))
            .await
            .unwrap();
        lock.release().await;
    }

    #[tokio::test]
    async fn an_explicit_forever_window_is_not_swept_away() {
        let Some(pool) = test_pool().await else {
            eprintln!("skipping: LANRURUGI_TEST_REDIS_URL not set");
            return;
        };
        let lock = crate::test_support::RedisTestLock::acquire(&pool, "activity-retention").await;
        let repo = ActivityRepository::new(pool.clone());
        let old = lanrurugi_core::clock::now_secs() as i64 - 100 * 86_400;
        let entry = sample_entry(
            "activity-forever-old",
            old,
            session_actor(),
            "session.login",
        );
        // Saved as "keep forever": no stored window, but the configured marker is what stops the
        // sweep from applying the 30-day default to it.
        repo.set_retention_secs(None).await.unwrap();
        repo.append(&entry, None).await.unwrap();

        let sweep = repo.sweep_expired(None).await.unwrap();
        assert_eq!(sweep.pruned, 0, "a forever window must not delete anything");
        assert_eq!(sweep.archived, 0);
        assert!(repo.get(&entry.id).await.unwrap().is_some());

        let _ = repo.delete(&entry.id).await.unwrap();
        let mut conn = repo.pool.get().await.unwrap();
        let _: () = conn
            .del((RETENTION_SECS_KEY, RETENTION_CONFIGURED_KEY))
            .await
            .unwrap();
        lock.release().await;
    }

    #[tokio::test]
    async fn the_retention_sweep_runs_at_most_once_per_interval() {
        let Some(pool) = test_pool().await else {
            eprintln!("skipping: LANRURUGI_TEST_REDIS_URL not set");
            return;
        };
        let lock = crate::test_support::RedisTestLock::acquire(&pool, "activity-retention").await;
        let repo = ActivityRepository::new(pool.clone());
        // A window nothing can be older than, so the sweep walks the index without deleting
        // anything other tests may still be using.
        repo.set_retention_secs(Some(100 * 365 * 86_400))
            .await
            .unwrap();
        let mut conn = repo.pool.get().await.unwrap();
        let _: () = conn.del(SWEPT_AT_KEY).await.unwrap();

        assert!(repo.sweep_if_due(None, 3_600).await.unwrap().is_some());
        assert!(repo.sweep_if_due(None, 3_600).await.unwrap().is_none());

        let long_ago = lanrurugi_core::clock::now_secs() as i64 - 7_200;
        let _: () = conn.set(SWEPT_AT_KEY, long_ago).await.unwrap();
        assert!(repo.sweep_if_due(None, 3_600).await.unwrap().is_some());

        let _: () = conn
            .del((SWEPT_AT_KEY, RETENTION_SECS_KEY, RETENTION_CONFIGURED_KEY))
            .await
            .unwrap();
        lock.release().await;
    }

    #[tokio::test]
    async fn deleting_records_removes_the_record_and_every_index_member() {
        let Some(pool) = test_pool().await else {
            eprintln!("skipping: LANRURUGI_TEST_REDIS_URL not set");
            return;
        };
        let _lock =
            crate::test_support::RedisTestLock::acquire(&pool, "activity-delete-records").await;
        let repo = ActivityRepository::new(pool.clone());
        let now = lanrurugi_core::clock::now_secs() as i64;
        let doomed = sample_entry(
            "activity-doomed-delete",
            now,
            session_actor(),
            "session.login",
        );
        let kept = sample_entry(
            "activity-kept-delete",
            now,
            session_actor(),
            "session.login",
        );
        repo.append(&doomed, None).await.unwrap();
        repo.append(&kept, None).await.unwrap();

        let mut conn = pool.get().await.unwrap();
        assert_eq!(
            delete_records(&mut conn, std::slice::from_ref(&doomed.id))
                .await
                .unwrap(),
            1
        );
        assert!(repo.get(&doomed.id).await.unwrap().is_none());
        assert!(repo.get(&kept.id).await.unwrap().is_some());

        // The shared indexes must forget the deleted id too, or `list_page` keeps crawling a
        // dead member on every page.
        let score: Option<i64> = conn
            .zscore(by_action_type_key("session.login"), &doomed.id)
            .await
            .unwrap();
        assert_eq!(score, None);
        let kept_score: Option<i64> = conn
            .zscore(by_action_type_key("session.login"), &kept.id)
            .await
            .unwrap();
        assert_eq!(kept_score, Some(now));

        delete_records(&mut conn, std::slice::from_ref(&kept.id))
            .await
            .unwrap();
        _lock.release().await;
    }

    #[tokio::test]
    async fn the_scanner_noise_cleanup_drops_ingest_and_its_linked_autorun_only() {
        let Some(pool) = test_pool().await else {
            eprintln!("skipping: LANRURUGI_TEST_REDIS_URL not set");
            return;
        };
        let _lock =
            crate::test_support::RedisTestLock::acquire(&pool, "activity-scanner-cleanup").await;
        let repo = ActivityRepository::new(pool.clone());
        let now = lanrurugi_core::clock::now_secs() as i64;

        let mut scanned = sample_entry(
            "activity-scanned-noisy",
            now,
            session_actor(),
            action_types::ARCHIVE_INGEST,
        );
        scanned.after = Some(serde_json::json!({ "source": "scanner" }));
        let mut uploaded = sample_entry(
            "activity-uploaded-keep",
            now,
            session_actor(),
            action_types::ARCHIVE_INGEST,
        );
        uploaded.after = Some(serde_json::json!({ "source": "upload" }));
        let mut linked = sample_entry(
            "activity-autorun-noisy",
            now,
            session_actor(),
            action_types::METADATA_PLUGIN_AUTORUN,
        );
        linked.caused_by = Some(CausedBy {
            reason: "archive_ingest".to_string(),
            source_entry_id: Some(scanned.id.clone()),
            description: "Ran automatically after scanner ingestion".to_string(),
        });

        for entry in [&scanned, &uploaded, &linked] {
            repo.append(entry, None).await.unwrap();
        }
        let mut conn = pool.get().await.unwrap();
        let _: () = conn
            .del("LANRURUGI_ACTIVITY_SCANNER_CLEANED")
            .await
            .unwrap();
        drop(conn);

        let removed = repo.drop_scanner_ingest_noise().await.unwrap();
        assert!(
            removed >= 2,
            "both scanner records had to go, got {removed}"
        );
        assert!(repo.get(&scanned.id).await.unwrap().is_none());
        assert!(repo.get(&linked.id).await.unwrap().is_none());
        assert!(repo.get(&uploaded.id).await.unwrap().is_some());

        let mut conn = pool.get().await.unwrap();
        delete_records(&mut conn, std::slice::from_ref(&uploaded.id))
            .await
            .unwrap();
        let _: () = conn
            .del("LANRURUGI_ACTIVITY_SCANNER_CLEANED")
            .await
            .unwrap();
        _lock.release().await;
    }
}
