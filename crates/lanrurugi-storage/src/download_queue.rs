//! Redis persistence for the Upload page's download queue
//! (`specs/001-lanrurugi-full-rewrite`'s Upload-page-redesign addendum) — a purely additive
//! Redis namespace, no legacy key shape touched, so a queued/in-progress download stays visible
//! across a page refresh or a second browser tab (both poll `GET /download_queue`) even though
//! the actual download itself already runs as shared server-side state
//! (`lanrurugi_core::jobs::JobRegistry`) independent of any one client's connection.
//!
//! Structural template: [`crate::plugin_options`] (same `thiserror` error enum shape, same `Pool`
//! field, same test-gated-on-`LANRURUGI_TEST_REDIS_URL` convention) — the one addition is
//! `LANRURUGI_DOWNLOAD_QUEUE_IDS`, a Redis Set of live item IDs, needed since (unlike
//! `plugin_options`, which enumerates via the plugin directory itself) nothing else provides an
//! external list of queue-item IDs.

use std::collections::HashMap;

use deadpool_redis::redis::AsyncCommands;
use deadpool_redis::Pool;
use serde::{Deserialize, Serialize};
use thiserror::Error;

#[derive(Debug, Error)]
pub enum DownloadQueueStorageError {
    #[error("Redis error: {0}")]
    Redis(#[from] deadpool_redis::redis::RedisError),
    #[error("failed to get a pooled Redis connection: {0}")]
    Pool(#[from] deadpool_redis::PoolError),
    #[error("malformed JSON in Redis key {0:?}: {1}")]
    Json(String, #[source] serde_json::Error),
}

type Result<T> = std::result::Result<T, DownloadQueueStorageError>;

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum DownloadQueueState {
    Queued,
    Starting,
    /// Dispatched to `download_manager::stream::download_one`, but blocked acquiring a
    /// per-domain concurrency permit (`DownloadManager::acquire`) — a real, distinct phase from
    /// `Downloading` (no bytes are moving yet, and may not for a while if the domain's
    /// `max_concurrent` slots are all held by other in-flight downloads). Previously
    /// indistinguishable from `Downloading` in the UI: the item was marked `Downloading` before
    /// `acquire` even ran (`plugins.rs`'s `start_download`), so a download stuck waiting on a busy
    /// domain looked identical to one actually transferring bytes, with a progress bar showing no
    /// movement and no indication why. Treated the same as `Starting`/`Downloading` by
    /// `is_in_flight` (a real background task holds this item) but *not* by `is_startable` — this
    /// is a live in-progress phase, not a resumable rest state; `Stop` targets it via the same
    /// `CancellationToken` as any other in-flight state, now actually observed while blocked on
    /// the semaphore (see `DownloadManager::acquire`'s own docs).
    Waiting,
    Downloading,
    Done,
    Error,
    /// A user-requested Stop interrupted this item's in-flight download (`download_queue::stop_one`).
    /// Deliberately its own state rather than reverting straight to `Queued` — the same reasoning
    /// that motivated showing a "已取消"/"Cancelled" label on the row at all also means that signal
    /// needs to survive a page refresh, not just live in transient frontend mutation state. Treated
    /// as a startable state everywhere `Queued`/`Error` already are (see `start_one`'s guard).
    Cancelled,
    /// A user-requested Pause interrupted this item's in-flight download, keeping its partial
    /// `.part` file for a later resume (issue #88). Distinct from [`Self::Cancelled`] only in what
    /// the user asked for and how the row reads; both are startable, and the next start goes
    /// through the same `Range`/`If-Range` resume path as a retry after any other interruption.
    Paused,
    /// The plugin's reported `version_history` places this download *earlier* in its series than an
    /// archive already in the library, and the effective `relative_older_policy` is
    /// `warn_then_conflict_menu` — so the item is parked here, before any bytes transfer, until the
    /// user explicitly confirms or abandons it (issue #107).
    ///
    /// Distinct from the filename-collision conflict (`pending_filename_conflict`, issue #77),
    /// which happens *after* a download and asks "overwrite or rename?" — this one happens *before*
    /// and asks "you already have a newer version, still want this?". A single item can hit both,
    /// in that order.
    ///
    /// Not in-flight (no background task holds it) and not startable by the ordinary Start button —
    /// resuming goes through `.../confirm-older`, which is what carries the user's decision.
    AwaitingRevisionConfirmation,
    /// 039: the plugin returned choices (`pending_selection`) and nothing is chosen automatically.
    /// At rest and not startable; it continues through `POST .../selection`.
    AwaitingSelection,
    /// 039: the head of a hand-off group, once its items are queued; display only.
    HandedOff,
}

/// What produced this queue item — a download (the original, only kind this queue ever held) or
/// a local file upload (`PUT /archives/upload`), which now goes through this same persisted
/// state machine so an uploaded file's outcome (and any filename conflict it hits) survives a
/// page refresh exactly like a download's does, instead of living only in frontend memory.
/// `#[serde(default)]` makes every record written before this field existed deserialize as
/// `Download` — the only kind that could have produced them.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum QueueItemOrigin {
    #[default]
    Download,
    LocalUpload,
    /// 017: one import of another instance's share; `share_import_id` names it.
    ShareImport,
}

/// Set on a `DownloadQueueItem` when its most recent ingest attempt was blocked by a `Filename`
/// collision — a different, already-cataloged archive owns the resolved filename, but the
/// downloaded *content* is genuinely new (not the same as `QueueError::DuplicateArchive`'s
/// `ContentHash` case, which is unconditionally rejected and never reaches this state at all: the
/// two `DuplicateReasonKind`s are not symmetric in what's actually safe to allow — see that type's
/// own docs). The downloaded bytes are staged at `temp_path` (not catalogued, not deleted)
/// awaiting the user's explicit choice — `POST /download_queue/{id}/overwrite` or
/// `.../rename` — rather than being silently auto-renamed or immediately discarded. Cleared (and
/// `temp_path` deleted) either when the user resolves it, or by the periodic stale-temp-file sweep
/// in `main.rs` after 24 hours if left unresolved.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct PendingFilenameConflict {
    /// Absolute path to the staged file inside `temp_dir`, named `temp_{crc32}_{filename}` — the
    /// content-derived crc32 prefix (rather than e.g. a numeric `(1)`/`(2)` suffix) makes a second
    /// collision against a stale unresolved temp file's own name astronomically unlikely, and
    /// lets the periodic sweep recognize its own files by a stable `temp_*` glob regardless of
    /// what the original filename was.
    pub temp_path: String,
    /// The filename that was originally intended and that collided — the basename portion of
    /// `temp_path`'s own name, without the `temp_{crc32}_` prefix. Surfaced to the frontend as the
    /// `{filename}` template variable in the rename UI (without its extension — see `{ext}`).
    pub original_filename: String,
    /// The archive ID that already owns `original_filename` — what `.../overwrite` replaces, and
    /// what the frontend links to so the user can inspect it before deciding.
    pub existing_id: String,
    /// Lowercase hex CRC32 of the staged content — the same value embedded in `temp_path`'s own
    /// name, surfaced separately as the `{crc}` template variable so the frontend doesn't need to
    /// parse it back out of the path.
    pub crc32: String,
    /// Unix milliseconds when these bytes were staged. Purely so the UI can say when the staged
    /// copy expires (`PENDING_RENAME_MAX_AGE`, after which the sweep deletes it and the row becomes
    /// `DuplicateFilenameCleaned`) — an unresolved conflict with no visible deadline reads as one
    /// that will wait forever. `#[serde(default)]`: records written before this existed simply
    /// render no deadline.
    #[serde(default)]
    pub staged_at: i64,
}

/// A downloaded file that outlived its failed cataloguing attempt — see
/// [`DownloadQueueItem::staged`].
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct StagedDownload {
    pub path: String,
    pub filename: String,
    /// The fingerprint taken when the bytes arrived (027 FR-011): a retry compares against this,
    /// not against whatever the file holds by then.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub blake3: Option<String>,
}

/// Where an offered recycle-bin record stands on its queue row.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum RecycleMatchState {
    Offered,
    Restored,
    Dismissed,
}

/// A recycle-bin record of the same file found at catalogue time, and what folding it in brings.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct RecycleMatch {
    pub archive_id: String,
    pub state: RecycleMatchState,
    pub summary: crate::recycle::RecycleMergeSummary,
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct DownloadQueueItem {
    pub id: String,
    /// `#[serde(default)]` for the same backward-compatibility reason as `origin` itself — a
    /// record written before this field existed has no `origin` key in its stored JSON at all.
    #[serde(default)]
    pub origin: QueueItemOrigin,
    /// Which subscription started this download, when one did (FR-022).
    ///
    /// A separate field rather than another `origin` variant: a subscription-started download is a
    /// download in every other respect, and splitting the variant would fork every match on `origin`
    /// for a distinction none of them care about. `#[serde(default)]` for the same
    /// backward-compatibility reason as `origin` — records written before this existed have no such key.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub subscription_id: Option<String>,
    /// 017: the share import this item runs, for `origin == ShareImport`.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub share_import_id: Option<String>,
    /// For a download: the source URL. For a local upload: the uploaded file's own filename —
    /// there is no real URL, but every other piece of this state machine (the completed-item
    /// title fallback, the filename-conflict `source:` tag, `resolve_conflict`'s dedup) already
    /// keys off `url`, so a local upload reuses the same field rather than growing a parallel
    /// "url or filename" special case through every one of those call sites.
    pub url: String,
    /// Resolved once, at add-to-queue time (which download plugin's `url_pattern` matched this URL)
    /// and fixed from then on — not re-resolved at start time, so what the user saw when adding is
    /// what actually runs even if plugin configuration changes in between. The Upload page resolves
    /// it client-side; a subscription enqueues server-side and gets the same resolution from
    /// `lanrurugi_api::plugins::resolve_download_plugin_for_url` (its own `source` is the
    /// *discovery* plugin, which is not what performs the download).
    /// For a local upload: the fixed placeholder `"local_upload"` (never a real plugin
    /// namespace) — used only as this item's grouping key on the Upload page, never looked up
    /// via `PluginPool::plugin_info`.
    pub plugin_namespace: String,
    /// The uploaded/downloaded file's size in bytes, once known — persisted here (not read back
    /// out of a `JobRegistry` job, which is in-process-only and lost on restart) so a completed
    /// item's size survives a page refresh/server restart. Set once, at creation, for a local
    /// upload (the size is already known from the multipart body before ingest even starts); a
    /// download instead reports its size live via `job_id`'s linked `JobStatus.total_bytes`
    /// (this field stays `None` for a download — see the frontend's own size-display fallback).
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub file_size: Option<u64>,
    /// The transfer-window average rate (bytes/second) this download's job measured, persisted when
    /// the item completes — a `JobRegistry` job lives only in process memory, so without this a
    /// completed row could not report its rate after a server restart. Absent for items completed
    /// before this field existed, and for non-download origins.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub average_bytes_per_sec: Option<u64>,
    /// The job's own phase timeline, persisted when the item completes for the same reason as the
    /// rate above: the registry is in-process only, and without this a finished row loses the
    /// queue/transfer/ingest split (and reports an elapsed time that counts the waiting).
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub phases: Vec<lanrurugi_core::jobs::JobPhase>,
    /// Whether the server actually serving this download honours `Range`/`If-Range`, learned from a
    /// real resume attempt and read back at the next start (`download_manager::resume_support`).
    /// `None` means no attempt has been observed yet; a pattern-wide record can answer it earlier.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub resume_support: Option<bool>,
    pub category: Option<String>,
    /// Tags the subscription wants merged onto the archive once this download is catalogued. Empty
    /// for all non-subscription queue origins.
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub metadata_tags: Vec<String>,
    pub auto_fetch_metadata: bool,
    pub overwrite_on_duplicate: bool,
    pub state: DownloadQueueState,
    /// Set once `start` has launched the actual background download —
    /// `lanrurugi_core::jobs::JobRegistry` job ID, used by the frontend to look up live
    /// `downloaded_bytes`/`total_bytes` progress via the existing `GET /jobs` polling.
    pub job_id: Option<String>,
    /// Archive IDs a successful managed download produced (set alongside the transition to
    /// `Done`), persisted here — not just in the linked job's own result — because
    /// `JobRegistry` is purely in-process memory and is lost on every server restart, while this
    /// queue item is meant to survive one (it's stored in Redis). The frontend reads this field
    /// first for the completed-item "click title to open archive" link, falling back to the
    /// (possibly already-gone) job result only for an item finished earlier in the same process
    /// lifetime whose queue record predates this field.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub archive_ids: Option<Vec<String>>,
    /// Set by a "Fetch metadata" preview action (no archive download) — shown in place of the raw
    /// URL once known.
    pub title: Option<String>,
    /// The metadata plugin's full `execMetadata` response (`{tags, title, summary}` — see
    /// `POST /plugins/use`'s `data` field), stashed verbatim alongside `title` by the same
    /// "Fetch metadata" preview action. Kept as
    /// untyped JSON rather than a fixed struct because every metadata plugin's `tags` string uses
    /// its own namespace vocabulary (E-Hentai's `artist:`/`uploader:`/`category:`/`timestamp:`
    /// don't necessarily mean anything to, say, a Pixiv-derived plugin) — the frontend renders
    /// whatever keys/tags actually came back rather than the host assuming a shared schema.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub metadata_preview: Option<serde_json::Value>,
    /// Millisecond timestamp of the last `metadata_preview` write — checked at catalog time to
    /// decide whether the cached result is still fresh (10-min TTL) or needs a fresh plugin call.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub metadata_preview_at: Option<i64>,
    /// The metadata plugin that produced `metadata_preview`, recorded so cataloguing can skip
    /// *that one* plugin and run every other enabled one (spec 029 FR-005). Absent means the
    /// preview came from nothing at all — an older server, a failed fetch, or auto-fetch turned
    /// off — and the full chain must run; "preview exists" is never a substitute for this.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub metadata_preview_namespace: Option<String>,
    /// Structured, translatable failure detail (`lanrurugi_core::queue_error::QueueError`) — no
    /// free-text message; the frontend maps `.kind` to an i18n key and renders its own fields
    /// into it. See that type's own docs for why no raw Rust `Display` string is stored here.
    pub error: Option<lanrurugi_core::queue_error::QueueError>,
    /// See [`PendingFilenameConflict`]'s own docs. Independent of `error` (which is set alongside
    /// it, `QueueError::DuplicateFilename`, for the generic error-rendering path) so the frontend
    /// can specifically detect "this needs a resolve action" rather than a plain retry.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub pending_filename_conflict: Option<PendingFilenameConflict>,
    /// Set alongside [`DownloadQueueState::AwaitingRevisionConfirmation`] — which already-catalogued
    /// archive this download is an older revision of, so the row can name (and link to) it rather
    /// than just saying "something newer exists" (issue #107).
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub pending_revision_confirmation: Option<PendingRevisionConfirmation>,
    /// The user answered "download it anyway" to a
    /// [`DownloadQueueState::AwaitingRevisionConfirmation`] prompt. Persisted rather than passed
    /// through the restart call so the answer survives a server restart, and so the decision lives
    /// with the item it belongs to. Cleared whenever the item starts from a genuinely fresh state,
    /// so a later re-run of the same URL asks again instead of silently inheriting a stale yes.
    #[serde(default)]
    pub revision_confirmed: bool,
    /// The user asked for this URL again even though the source registry says it already produced
    /// an archive (`QueueError::SourceAlreadyImported`). Bypasses that guard, and keeps the row out
    /// of "clear completed" so a forced re-download is not wiped by a routine cleanup.
    #[serde(default)]
    pub forced: bool,
    /// The downloaded file kept when cataloguing failed (`QueueError::IngestFailed`): the row's
    /// retry can then re-ingest these bytes instead of downloading them a second time. Cleared on
    /// a successful retry, and the file is removed when the item is deleted.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub staged: Option<StagedDownload>,
    /// The download plugin's own revision chain for this work, as `(source, posted_at)` pairs —
    /// carried from the download call to whichever ingestion path catalogues it (the ordinary one, or
    /// the filename-conflict resolution that happens later) and stored onto the resulting archive
    /// there. A loose tuple rather than the plugin protocol's own type because this crate sits below
    /// it; the two shapes are the same two strings.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub version_history: Option<Vec<(String, String)>>,
    /// When this item's download actually began and when it reached a terminal state (epoch ms).
    ///
    /// Persisted, unlike the job registry's own copies of the same instants, because a finished
    /// job is dropped when the process restarts: without these a row that finished before the last
    /// restart could never say how long it took or how fast it averaged. `started_at` is stamped
    /// again on every (re)start, so a retry reports its own attempt rather than the sum of both.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub started_at: Option<i64>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub finished_at: Option<i64>,
    /// True exactly while this item's bytes are moving: set when its transfer permit is acquired,
    /// cleared when the transfer loop hands the file to ingest. [`DownloadQueueState::Downloading`]
    /// covers more than that (bundling and cataloguing a finished file can take minutes), so a
    /// count of "transferring now" has to read this rather than the state — counting `Downloading`
    /// alone showed more items than the configured per-domain limit even while that limit held.
    #[serde(default)]
    pub transferring: bool,
    /// Which queue this row is waiting in, while its state is [`DownloadQueueState::Waiting`].
    ///
    /// Two different waits share that state: the plugin's own job slot (the queue line), and a free
    /// transfer permit on the domain being fetched from. They are ordered the same way (the row's
    /// position) but a client cannot tell them apart from `state` alone, and a rank shown across
    /// both misleads — a row can be first in one and behind others in the other (issue #518).
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub waiting_on: Option<QueueWaitPhase>,
    /// The recycle bin still held this same file's record when it was catalogued: a download
    /// folds it in by itself, an upload offers it on the row.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub recycle_match: Option<RecycleMatch>,
    pub created_at: i64,
    /// Place in its plugin's line, lowest first: the list shows rows in this order and waiting
    /// downloads take a free slot in it. Kept in a sorted set of its own rather than on the record, so moving
    /// a row never rewrites (and can never clobber) the record a running download is updating;
    /// `created_at` until the row is first moved.
    #[serde(default, skip_deserializing)]
    pub position: f64,
    /// The dropped folder a local upload came from, and its place in it (path order) — what keeps
    /// a folder's rows together and lets the server make its tankoubon (`upload_folders`).
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub upload_folder: Option<UploadFolderRef>,
    /// 039: the plugin's choices, kept as given while the item is `AwaitingSelection`. Opaque here
    /// (`lanrurugi_plugin::protocol::HandoffOptions`, a crate this one sits below).
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub pending_selection: Option<serde_json::Value>,
    /// 039: set on an item another download plugin handed off.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub handoff: Option<HandoffChild>,
}

/// 039: where a handed-off item came from and the files it is made of.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct HandoffChild {
    pub parent_id: String,
    /// The `source:` the archive gets: the page it was handed off from, `#`, the item key.
    pub source: String,
    pub item_key: String,
    pub label: String,
    pub source_id: String,
    pub parts: Vec<HandoffChildPart>,
    /// Never sent to a browser; [`DownloadQueueItem::for_client`] replaces it with `has_password`.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub password: Option<String>,
    /// Further usable sources, best first, to switch to once every mirror of a part has failed.
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub fallback_sources: Vec<String>,
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct HandoffChildPart {
    pub url: String,
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub mirrors: Vec<String>,
    #[serde(default)]
    pub mirror_index: u32,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub size: Option<u64>,
    /// The part's bytes as they landed, kept so a retry downloads only the parts still missing.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub staged: Option<StagedDownload>,
}

impl HandoffChildPart {
    /// The link currently in use: the original, then each mirror in turn.
    pub fn current_url(&self) -> &str {
        match self.mirror_index {
            0 => &self.url,
            i => self
                .mirrors
                .get(i as usize - 1)
                .map(String::as_str)
                .unwrap_or(&self.url),
        }
    }

    /// Moves to the next mirror; `false` once every link has been tried.
    pub fn next_mirror(&mut self) -> bool {
        if (self.mirror_index as usize) < self.mirrors.len() {
            self.mirror_index += 1;
            true
        } else {
            false
        }
    }
}

impl DownloadQueueItem {
    /// The item as a browser may see it: the archive password becomes `has_password`, and the
    /// choices stay behind their own endpoint.
    pub fn for_client(&self) -> serde_json::Value {
        let mut value = serde_json::to_value(self).unwrap_or(serde_json::Value::Null);
        if let Some(handoff) = value.get_mut("handoff").and_then(|h| h.as_object_mut()) {
            let has_password = handoff.remove("password").is_some();
            handoff.insert("has_password".into(), serde_json::Value::Bool(has_password));
            if let Some(parts) = handoff.get_mut("parts").and_then(|p| p.as_array_mut()) {
                for part in parts.iter_mut().filter_map(|p| p.as_object_mut()) {
                    let done = part.remove("staged").is_some();
                    part.insert("done".into(), serde_json::Value::Bool(done));
                }
            }
        }
        if let Some(object) = value.as_object_mut()
            && let Some(options) = object.remove("pending_selection")
        {
            let title = options.get("title").cloned().unwrap_or_default();
            let items = options
                .get("items")
                .and_then(|i| i.as_array())
                .map_or(0, Vec::len);
            object.insert(
                "selection_summary".into(),
                serde_json::json!({ "title": title, "items": items }),
            );
        }
        value
    }
}

/// Which wait a [`DownloadQueueState::Waiting`] row is in. See [`DownloadQueueItem::waiting_on`].
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize, Default)]
#[serde(rename_all = "snake_case")]
pub enum QueueWaitPhase {
    /// Waiting for the plugin's own job slot, in queue order.
    #[default]
    Slot,
    /// Waiting for a free transfer permit on the domain it is fetching from.
    Site,
}

/// A local upload's place in a dropped folder.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct UploadFolderRef {
    pub id: String,
    pub index: u32,
}

/// Why a queue item is parked in [`DownloadQueueState::AwaitingRevisionConfirmation`] — see that
/// state's own docs.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct PendingRevisionConfirmation {
    /// The in-library archive that the plugin's `version_history` says is a *newer* revision than
    /// this download.
    pub newer_archive_id: String,
    /// How many revisions separate the two, per that same reported history (1 = directly adjacent).
    /// Shown so "you already have the very next revision" reads differently from "you already have
    /// one five revisions ahead".
    pub hops: u32,
}

/// What [`DownloadQueueRepository::add`] needs to construct a new item — every field a caller
/// (download's `add_to_queue`, local upload's `upload_archive`) actually chooses; every other
/// `DownloadQueueItem` field either has one universal starting value (`archive_ids`/`title`/
/// `metadata_preview`/`error`/`pending_filename_conflict` all start `None`) or is assigned by
/// `add` itself (`id`/`created_at`).
pub struct NewQueueItem {
    pub origin: QueueItemOrigin,
    /// Set when a subscription started this download, so the archive it produces can be traced back
    /// to the rule responsible (FR-022).
    pub subscription_id: Option<String>,
    /// See [`DownloadQueueItem::url`]'s own docs — a download's source URL, or a local upload's
    /// filename.
    pub url: String,
    /// See [`DownloadQueueItem::plugin_namespace`]'s own docs — a download's real plugin
    /// namespace, or the local-upload placeholder `"local_upload"`.
    pub plugin_namespace: String,
    /// Already known at creation time for a local upload (the multipart body's byte length);
    /// `None` for a download, which instead reports size live through its linked job.
    pub file_size: Option<u64>,
    pub category: Option<String>,
    pub metadata_tags: Vec<String>,
    pub auto_fetch_metadata: bool,
    pub overwrite_on_duplicate: bool,
    /// A download starts `Queued` (waiting for the user to press Start/for `start_all`). A local
    /// upload's bytes are already fully in hand by the time this is called — its own `add` call
    /// site sets this straight to whatever the synchronous ingest attempt that follows actually
    /// produces (`Done`/`Error`), so it never passes through `Queued` at all.
    pub state: DownloadQueueState,
}

fn item_key(id: &str) -> String {
    format!("LANRURUGI_DOWNLOAD_QUEUE_ITEM_{id}")
}

const IDS_KEY: &str = "LANRURUGI_DOWNLOAD_QUEUE_IDS";

/// Sorted set: item id → position, only for rows that were moved (see
/// [`DownloadQueueItem::position`]).
const ORDER_KEY: &str = "LANRURUGI_DOWNLOAD_QUEUE_ORDER";

fn with_position(mut item: DownloadQueueItem, score: Option<f64>) -> DownloadQueueItem {
    item.position = score.unwrap_or(item.created_at as f64);
    item
}

#[derive(Clone)]
pub struct DownloadQueueRepository {
    pool: Pool,
}

impl DownloadQueueRepository {
    pub fn new(pool: Pool) -> Self {
        Self { pool }
    }

    /// Assigns a fresh ID and persists the new item, returning it. A struct parameter (not a
    /// growing list of positional `bool`/`Option<String>` args a caller could pass in the wrong
    /// order) since a download's add and a local upload's add now both need to fill in different
    /// subsets of fields (a download's `Queued` start; a local upload's already-known
    /// `file_size` and `LocalUpload` origin) — see [`NewQueueItem`]'s own field docs for what
    /// each caller is expected to supply.
    pub async fn add(&self, new_item: NewQueueItem) -> Result<DownloadQueueItem> {
        let item = Self::new_item(new_item);
        self.save(&item).await?;
        Ok(item)
    }

    /// Adds several items in one round trip, in the order given. For a batch the user answered at
    /// once (approving subscription works): one `add` each would make the batch's latency grow with
    /// its size, and the queue would fill in visibly one row at a time.
    pub async fn add_many(&self, new_items: Vec<NewQueueItem>) -> Result<Vec<DownloadQueueItem>> {
        let items: Vec<DownloadQueueItem> = new_items.into_iter().map(Self::new_item).collect();
        if items.is_empty() {
            return Ok(items);
        }
        let mut pipe = deadpool_redis::redis::pipe();
        pipe.atomic();
        for item in &items {
            let key = item_key(&item.id);
            let raw = serde_json::to_string(item)
                .map_err(|e| DownloadQueueStorageError::Json(key.clone(), e))?;
            pipe.set(key, raw).ignore();
        }
        pipe.sadd(
            IDS_KEY,
            items.iter().map(|i| i.id.as_str()).collect::<Vec<_>>(),
        )
        .ignore();
        let mut conn = self.pool.get().await?;
        let _: () = pipe.query_async(&mut conn).await?;
        Ok(items)
    }

    fn new_item(new_item: NewQueueItem) -> DownloadQueueItem {
        let created_at = std::time::SystemTime::now()
            .duration_since(std::time::UNIX_EPOCH)
            .map(|d| d.as_millis() as i64)
            .unwrap_or(0);
        DownloadQueueItem {
            id: uuid::Uuid::new_v4().to_string(),
            origin: new_item.origin,
            subscription_id: new_item.subscription_id,
            share_import_id: None,
            url: new_item.url,
            plugin_namespace: new_item.plugin_namespace,
            file_size: new_item.file_size,
            average_bytes_per_sec: None,
            phases: Vec::new(),
            resume_support: None,
            category: new_item.category,
            metadata_tags: new_item.metadata_tags,
            auto_fetch_metadata: new_item.auto_fetch_metadata,
            overwrite_on_duplicate: new_item.overwrite_on_duplicate,
            state: new_item.state,
            job_id: None,
            archive_ids: None,
            title: None,
            metadata_preview: None,
            metadata_preview_at: None,
            metadata_preview_namespace: None,
            error: None,
            pending_filename_conflict: None,
            pending_revision_confirmation: None,
            revision_confirmed: false,
            forced: false,
            staged: None,
            version_history: None,
            started_at: None,
            finished_at: None,
            transferring: false,
            waiting_on: None,
            recycle_match: None,
            created_at,
            position: created_at as f64,
            upload_folder: None,
            pending_selection: None,
            handoff: None,
        }
    }

    /// Deletes every finished entry that finished before `cutoff_ms`, returning how many went.
    ///
    /// The retention sweep the subscription scheduler runs (see `Settings::download_queue_retention_
    /// days`). Only `Done`/`Cancelled` rows are candidates: one is in flight, and a failed row is a
    /// retry the user may still want. `finished_at` is what decides — falling back to `created_at` for
    /// rows that predate it being stamped — so a long download is judged by when it *ended*.
    pub async fn prune_finished_before(&self, cutoff_ms: i64) -> Result<usize> {
        let candidates = self.list_all().await?;
        let ids = finished_before(candidates, cutoff_ms);
        for id in &ids {
            self.delete(id).await?;
        }
        Ok(ids.len())
    }

    /// Creates or fully overwrites one item's stored record and registers its ID in the live-IDs
    /// set (a no-op if already present).
    async fn save(&self, item: &DownloadQueueItem) -> Result<()> {
        let mut conn = self.pool.get().await?;
        let key = item_key(&item.id);
        let raw = serde_json::to_string(item)
            .map_err(|e| DownloadQueueStorageError::Json(key.clone(), e))?;
        let _: () = conn.set(&key, raw).await?;
        let _: () = conn.sadd(IDS_KEY, &item.id).await?;
        Ok(())
    }

    pub async fn get(&self, id: &str) -> Result<Option<DownloadQueueItem>> {
        let mut conn = self.pool.get().await?;
        let key = item_key(id);
        let raw: Option<String> = conn.get(&key).await?;
        let Some(raw) = raw else { return Ok(None) };
        let item: DownloadQueueItem =
            serde_json::from_str(&raw).map_err(|e| DownloadQueueStorageError::Json(key, e))?;
        let score: Option<f64> = conn.zscore(ORDER_KEY, id).await?;
        Ok(Some(with_position(item, score)))
    }

    pub async fn list_all(&self) -> Result<Vec<DownloadQueueItem>> {
        let mut conn = self.pool.get().await?;
        let ids: Vec<String> = conn.smembers(IDS_KEY).await?;
        let mut items: Vec<DownloadQueueItem> = Vec::with_capacity(ids.len());
        // One MGET per chunk rather than a GET per item: every start checks the whole queue for a
        // running duplicate, so approving a batch of subscription works used to cost
        // (batch × queue length) round trips and fed the list back to the user one row at a time.
        let keys: Vec<String> = ids.iter().map(|id| item_key(id)).collect();
        let moved: Vec<(String, f64)> = conn.zrange_withscores(ORDER_KEY, 0, -1).await?;
        let moved: HashMap<String, f64> = moved.into_iter().collect();
        for chunk in keys.chunks(500) {
            let values: Vec<Option<String>> = conn.mget(chunk).await?;
            for (key, raw) in chunk.iter().zip(values) {
                let Some(raw) = raw else { continue };
                let item: DownloadQueueItem = serde_json::from_str(&raw)
                    .map_err(|e| DownloadQueueStorageError::Json(key.clone(), e))?;
                let score = moved.get(&item.id).copied();
                items.push(with_position(item, score));
            }
        }
        items.sort_by(queue_order);
        Ok(items)
    }

    /// One-shot backfill: existing items with a missing / stale `created_at` (from before the
    /// millisecond-timestamp migration) get the current time written back to Redis.
    pub async fn backfill_created_at(&self) -> Result<usize> {
        let mut conn = self.pool.get().await?;
        let ids: Vec<String> = conn.smembers(IDS_KEY).await?;
        let now = std::time::SystemTime::now()
            .duration_since(std::time::UNIX_EPOCH)
            .map(|d| d.as_millis() as i64)
            .unwrap_or(0);
        let mut count = 0;
        for id in &ids {
            let key = item_key(id);
            let raw: Option<String> = conn.get(&key).await?;
            if let Some(raw) = raw
                && let Ok(mut item) = serde_json::from_str::<DownloadQueueItem>(&raw)
                && (item.created_at == 0 || item.created_at < 1_000_000_000_000)
            {
                item.created_at = now;
                let raw = serde_json::to_string(&item)
                    .map_err(|e| DownloadQueueStorageError::Json(key.clone(), e))?;
                let _: () = conn.set(&key, raw).await?;
                count += 1;
            }
        }
        Ok(count)
    }

    /// Full-replace update — the caller is expected to have already merged any partial change
    /// into a freshly-`get`'d item (mirrors `PluginOptionsRepository::save`'s own contract; the
    /// partial-update ergonomics live at the HTTP-handler layer, same as `PUT /plugins/options`).
    pub async fn update(&self, item: &DownloadQueueItem) -> Result<()> {
        self.save(item).await
    }

    /// Idempotent — deleting an item that doesn't exist is a no-op, not an error.
    pub async fn delete(&self, id: &str) -> Result<()> {
        let mut conn = self.pool.get().await?;
        let _: () = conn.del(item_key(id)).await?;
        let _: () = conn.srem(IDS_KEY, id).await?;
        let _: () = conn.zrem(ORDER_KEY, id).await?;
        Ok(())
    }

    /// Writes new positions for moved rows (see [`DownloadQueueItem::position`]).
    pub async fn set_positions(&self, positions: &[(String, f64)]) -> Result<()> {
        if positions.is_empty() {
            return Ok(());
        }
        let members: Vec<(f64, &str)> = positions.iter().map(|(id, p)| (*p, id.as_str())).collect();
        let mut conn = self.pool.get().await?;
        let _: () = conn.zadd_multiple(ORDER_KEY, &members).await?;
        Ok(())
    }

    pub async fn delete_many(&self, ids: &[String]) -> Result<()> {
        for id in ids {
            self.delete(id).await?;
        }
        Ok(())
    }
}

/// The queue's display and service order: position, then age, then id so ties stay stable.
pub fn queue_order(a: &DownloadQueueItem, b: &DownloadQueueItem) -> std::cmp::Ordering {
    a.position
        .total_cmp(&b.position)
        .then(a.created_at.cmp(&b.created_at))
        .then_with(|| a.id.cmp(&b.id))
}

/// The IDs [`DownloadQueueRepository::prune_finished_before`] should drop: finished rows that ended
/// before the cutoff. Pure, so the rule — which rows count as finished, and which timestamp decides —
/// is testable without Redis or a clock.
fn finished_before(items: Vec<DownloadQueueItem>, cutoff_ms: i64) -> Vec<String> {
    items
        .into_iter()
        .filter(|item| {
            matches!(
                item.state,
                DownloadQueueState::Done | DownloadQueueState::Cancelled
            ) && item.finished_at.unwrap_or(item.created_at) < cutoff_ms
        })
        .map(|item| item.id)
        .collect()
}

#[cfg(test)]
mod tests {
    use super::*;

    async fn test_pool() -> Option<Pool> {
        crate::test_support::test_pool().await
    }

    /// Retention: finished rows past the cutoff go, everything else stays.
    #[test]
    fn only_finished_rows_past_the_cutoff_are_swept() {
        let item = |id: &str, created_at: i64| DownloadQueueItem {
            id: id.to_string(),
            created_at,
            origin: QueueItemOrigin::Download,
            subscription_id: Some("sub".to_string()),
            share_import_id: None,
            url: "https://example.com/x".to_string(),
            plugin_namespace: "download/x".to_string(),
            file_size: None,
            average_bytes_per_sec: None,
            phases: Vec::new(),
            resume_support: None,
            category: None,
            metadata_tags: Vec::new(),
            auto_fetch_metadata: false,
            overwrite_on_duplicate: false,
            state: DownloadQueueState::Done,
            job_id: None,
            archive_ids: None,
            title: None,
            metadata_preview: None,
            metadata_preview_at: None,
            metadata_preview_namespace: None,
            error: None,
            pending_filename_conflict: None,
            pending_revision_confirmation: None,
            revision_confirmed: false,
            forced: false,
            staged: None,
            version_history: None,
            started_at: Some(created_at),
            finished_at: Some(created_at),
            transferring: false,
            waiting_on: None,
            recycle_match: None,
            position: created_at as f64,
            upload_folder: None,
            pending_selection: None,
            handoff: None,
        };

        let finished = |id: &str, at: i64| item(id, at);
        let running = |id: &str, at: i64| DownloadQueueItem {
            state: DownloadQueueState::Downloading,
            ..item(id, at)
        };

        // `item` stamps finished_at = created_at, so the cutoff is compared against that.
        assert!(
            finished_before(vec![finished("recent", 2_000)], 1_000).is_empty(),
            "anything that finished after the cutoff stays"
        );
        assert_eq!(
            finished_before(vec![finished("old", 500), finished("recent", 2_000)], 1_000),
            vec!["old".to_string()],
            "only the expired one goes"
        );
        assert!(
            finished_before(vec![running("in-flight", 500)], 1_000).is_empty(),
            "an in-flight row is never a candidate, however old it looks"
        );
        assert!(
            finished_before(
                vec![DownloadQueueItem {
                    state: DownloadQueueState::Error,
                    ..item("failed", 500)
                }],
                1_000
            )
            .is_empty(),
            "a failed row is a retry the user may still want"
        );
    }

    /// A completed row keeps the job's timeline on the item so the Upload page can still separate
    /// transfer time from queueing once the in-process registry has dropped the job.
    #[test]
    fn a_persisted_timeline_survives_a_round_trip_and_is_omitted_when_empty() {
        let mut item =
            DownloadQueueRepository::new_item(new_download("https://e/x", "download/ehentai"));
        item.phases = vec![
            lanrurugi_core::jobs::JobPhase {
                name: "queued".to_string(),
                started_at: 10,
                ended_at: Some(20),
            },
            lanrurugi_core::jobs::JobPhase {
                name: "transfer".to_string(),
                started_at: 20,
                ended_at: Some(30),
            },
        ];

        let encoded = serde_json::to_value(&item).unwrap();
        assert_eq!(encoded["phases"][1]["name"], "transfer");
        let decoded: DownloadQueueItem = serde_json::from_value(encoded).unwrap();
        assert_eq!(decoded.phases, item.phases);

        // Records written before this field existed (and items that never ran) must not gain a key.
        let plain = serde_json::to_value(DownloadQueueRepository::new_item(new_download(
            "https://e/y",
            "download/ehentai",
        )))
        .unwrap();
        assert!(plain.get("phases").is_none());
        let older: DownloadQueueItem = serde_json::from_value(plain).unwrap();
        assert!(older.phases.is_empty());
    }

    /// A `NewQueueItem` for a plain download, with only `url`/`plugin_namespace` varying by
    /// caller — every other field left at these tests' shared defaults, so a test only spells out
    /// the one or two fields it actually cares about.
    fn new_download(url: &str, plugin_namespace: &str) -> NewQueueItem {
        NewQueueItem {
            origin: QueueItemOrigin::Download,
            subscription_id: None,
            url: url.to_string(),
            plugin_namespace: plugin_namespace.to_string(),
            file_size: None,
            category: None,
            metadata_tags: Vec::new(),
            auto_fetch_metadata: false,
            overwrite_on_duplicate: false,
            state: DownloadQueueState::Queued,
        }
    }

    #[tokio::test]
    async fn round_trips_an_item_and_lists_deletes_it() {
        let Some(pool) = test_pool().await else {
            eprintln!("skipping: LANRURUGI_TEST_REDIS_URL not set");
            return;
        };
        let repo = DownloadQueueRepository::new(pool);

        let item = repo
            .add(new_download(
                "https://example.com/art/1",
                "download/ehentai",
            ))
            .await
            .unwrap();
        assert_eq!(item.state, DownloadQueueState::Queued);

        let fetched = repo.get(&item.id).await.unwrap().unwrap();
        assert_eq!(fetched, item);

        let all = repo.list_all().await.unwrap();
        assert!(all.iter().any(|i| i.id == item.id));

        let mut updated = fetched;
        updated.state = DownloadQueueState::Downloading;
        updated.job_id = Some("job-123".to_string());
        repo.update(&updated).await.unwrap();
        let refetched = repo.get(&item.id).await.unwrap().unwrap();
        assert_eq!(refetched.state, DownloadQueueState::Downloading);
        assert_eq!(refetched.job_id.as_deref(), Some("job-123"));

        // `archive_ids` must survive a round-trip through Redis — this is the field the
        // completed-item reader link now reads instead of the ephemeral `JobRegistry` result,
        // specifically so it still resolves after a server restart.
        let mut done = refetched;
        done.state = DownloadQueueState::Done;
        done.archive_ids = Some(vec!["abc123".to_string()]);
        repo.update(&done).await.unwrap();
        let refetched_done = repo.get(&item.id).await.unwrap().unwrap();
        assert_eq!(refetched_done.archive_ids, Some(vec!["abc123".to_string()]));

        repo.delete(&item.id).await.unwrap();
        assert_eq!(repo.get(&item.id).await.unwrap(), None);
        let all_after = repo.list_all().await.unwrap();
        assert!(!all_after.iter().any(|i| i.id == item.id));

        // Idempotent: deleting an already-absent item is a no-op.
        repo.delete(&item.id).await.unwrap();
    }

    /// A batch lands in one write, in the order given, and reads back through the batched listing.
    #[tokio::test]
    async fn adds_a_batch_and_lists_it() {
        let Some(pool) = test_pool().await else {
            eprintln!("skipping: LANRURUGI_TEST_REDIS_URL not set");
            return;
        };
        let repo = DownloadQueueRepository::new(pool);

        assert!(repo.add_many(Vec::new()).await.unwrap().is_empty());

        let urls: Vec<String> = (0..3)
            .map(|i| format!("https://example.com/batch/{i}"))
            .collect();
        let added = repo
            .add_many(
                urls.iter()
                    .map(|u| new_download(u, "download/ehentai"))
                    .collect(),
            )
            .await
            .unwrap();
        assert_eq!(
            added.iter().map(|i| i.url.as_str()).collect::<Vec<_>>(),
            urls.iter().map(String::as_str).collect::<Vec<_>>()
        );

        let all = repo.list_all().await.unwrap();
        for item in &added {
            assert_eq!(all.iter().find(|i| i.id == item.id), Some(item));
        }

        repo.delete_many(&added.iter().map(|i| i.id.clone()).collect::<Vec<_>>())
            .await
            .unwrap();
    }

    #[tokio::test]
    async fn local_upload_origin_and_file_size_round_trip() {
        let Some(pool) = test_pool().await else {
            eprintln!("skipping: LANRURUGI_TEST_REDIS_URL not set");
            return;
        };
        let repo = DownloadQueueRepository::new(pool);

        // A local upload's `add` call, unlike a download's, already knows its outcome and size
        // up front — no intermediate `Queued`/`Downloading` stop, straight to `Done`.
        let item = repo
            .add(NewQueueItem {
                origin: QueueItemOrigin::LocalUpload,
                subscription_id: None,
                url: "manga volume 1.zip".to_string(),
                plugin_namespace: "local_upload".to_string(),
                file_size: Some(123_456),
                category: None,
                metadata_tags: Vec::new(),
                auto_fetch_metadata: false,
                overwrite_on_duplicate: false,
                state: DownloadQueueState::Done,
            })
            .await
            .unwrap();
        assert_eq!(item.origin, QueueItemOrigin::LocalUpload);
        assert_eq!(item.file_size, Some(123_456));
        assert_eq!(item.state, DownloadQueueState::Done);

        let fetched = repo.get(&item.id).await.unwrap().unwrap();
        assert_eq!(fetched.origin, QueueItemOrigin::LocalUpload);
        assert_eq!(fetched.file_size, Some(123_456));

        repo.delete(&item.id).await.unwrap();
    }

    /// A record serialized before `origin` existed has no `origin` key in its stored JSON at
    /// all — must deserialize as `Download` (`#[serde(default)]`), not fail or silently become
    /// `LocalUpload`, since every pre-existing queue item genuinely was a download.
    #[test]
    fn missing_origin_field_deserializes_as_download() {
        let json = r#"{
            "id": "abc",
            "url": "https://example.com",
            "plugin_namespace": "download/ehentai",
            "category": null,
            "auto_fetch_metadata": false,
            "overwrite_on_duplicate": false,
            "state": "queued",
            "job_id": null,
            "title": null,
            "error": null,
            "created_at": 0
        }"#;
        let item: DownloadQueueItem = serde_json::from_str(json).unwrap();
        assert_eq!(item.origin, QueueItemOrigin::Download);
        assert_eq!(item.file_size, None);
    }

    #[tokio::test]
    async fn delete_many_removes_every_given_id() {
        let Some(pool) = test_pool().await else {
            eprintln!("skipping: LANRURUGI_TEST_REDIS_URL not set");
            return;
        };
        let repo = DownloadQueueRepository::new(pool);

        let a = repo
            .add(new_download("https://a", "download/chaika"))
            .await
            .unwrap();
        let b = repo
            .add(new_download("https://b", "download/chaika"))
            .await
            .unwrap();

        repo.delete_many(&[a.id.clone(), b.id.clone()])
            .await
            .unwrap();
        assert_eq!(repo.get(&a.id).await.unwrap(), None);
        assert_eq!(repo.get(&b.id).await.unwrap(), None);
    }
}
