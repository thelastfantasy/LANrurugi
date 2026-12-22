//! `archives` endpoint group. Paths/response shapes verified against `~/LANraragi/tools/openapi.yaml`
//! and `Utils/Database.pm::build_json` (constitution Principle II — the existing contract must not
//! change).
//!
//! Two paths from `tasks.md`'s wording (`GET .../progress/{page}`, `GET .../toc`) don't actually
//! exist as GET in the legacy contract — verified: `/archives/{id}/progress/{page}` is PUT-only
//! (`update_progress`), and `/archives/{id}/toc` is PUT/DELETE-only (`add_toc`/`remove_toc`); ToC
//! content itself is already exposed via `/archives/{id}/metadata`'s `toc` field. This module
//! implements what the verified contract actually has rather than inventing new GET methods.

use std::sync::{Arc, OnceLock};
use std::time::{SystemTime, UNIX_EPOCH};

use axum::extract::{Path, Query, State};
use axum::http::{header, HeaderMap, StatusCode};
use axum::response::{IntoResponse, Response};
use axum::routing::{delete, get, put};
use axum::Router;
use deadpool_redis::redis::AsyncCommands;
use lanrurugi_core::entities::{Archive, TocEntry};
use lanrurugi_core::ids::{ArchiveId, TankId};
use serde::{Deserialize, Serialize};
use serde_json::json;
use sha1::{Digest, Sha1};

use crate::common::{coded_error, error, not_found, ok};
use crate::settings::{DEFAULT_READER_QUALITY, DEFAULT_SIZE_THRESHOLD};
use crate::state::FetchedPage;
use crate::AppState;
use lanrurugi_scanner::resize::EncodeFormat;
use lanrurugi_storage::id::ARCHIVE_ID_LEN;
use lanrurugi_storage::keys::{
    CONFIG_KEY, READ_DAILY_SINCE_KEY, READ_FREQ_STAT_KEY, TOTAL_PAGES_STAT_KEY,
};

const PLACEHOLDER_THUMBNAIL: &[u8] = include_bytes!("../assets/no_thumb.png");
/// Served by `fetch_page` in place of a page entry name listed in `Archive::corrupted_pages` (see
/// that field's own docs on how/where a page gets flagged) — an actual image, not a 1x1
/// placeholder like [`PLACEHOLDER_THUMBNAIL`], since this fills the reader's *entire page area*
/// and needs to visibly communicate "this page is broken" rather than render as blank space. SVG
/// (not a raster format) so it stays crisp at any page/viewport size without needing its own
/// resize handling.
const CORRUPTED_PAGE_PLACEHOLDER: &[u8] = include_bytes!("../assets/corrupted_page.svg");

/// A small global gate for speculative reader-page requests (`priority=prefetch`). It does not
/// replace `page_singleflight`'s own concurrency cap; it only reserves the majority of that
/// capacity for real on-screen pages, so a prefetch burst cannot occupy every page-read worker and
/// make the user's current page wait behind pages they have already paged past.
static LOW_PRIORITY_PAGE_SEMAPHORE: OnceLock<Arc<tokio::sync::Semaphore>> = OnceLock::new();

fn low_priority_page_semaphore() -> Arc<tokio::sync::Semaphore> {
    LOW_PRIORITY_PAGE_SEMAPHORE
        .get_or_init(|| Arc::new(tokio::sync::Semaphore::new(8)))
        .clone()
}

/// Bounded gate for animated-page conversions. Each one may hold hundreds of MB of decoded frame
/// buffers (`lanrurugi_scanner::animation` bounds a single conversion), and the reader requests the
/// tiny placeholder, the full page and its neighbours' prefetches practically simultaneously — that
/// burst is what pushed the server past its memory cgroup limit.
static ANIMATED_CONVERSION_SEMAPHORE: OnceLock<Arc<tokio::sync::Semaphore>> = OnceLock::new();

fn animated_conversion_semaphore() -> Arc<tokio::sync::Semaphore> {
    ANIMATED_CONVERSION_SEMAPHORE
        .get_or_init(|| Arc::new(tokio::sync::Semaphore::new(2)))
        .clone()
}

/// Computes whether an archive's "new" badge should be *shown*, applying `LRR_CONFIG`'s
/// `newbadgemode` setting (see `settings::STRING_FIELDS`'s `newbadgemode` doc): `until_opened`
/// shows it whenever the flag is set (legacy's own behavior); `until_finished` hides it once
/// `lastreadpage` reaches `pagecount`; a `Nd` window hides it once `date_added` (parsed from the
/// archive's own `date_added:<unix>` tag) is more than N days old, **or** once the archive is
/// finished (same `lastreadpage >= pagecount` threshold `until_finished` uses) — whichever comes
/// first. Without that second condition, an archive read to completion on day one of a `3d`
/// window kept showing 🆕 for the rest of the window while also silently dropping out of the
/// Library homepage's "On Deck" carousel (that carousel's own `hidecompleted` filter only looks
/// at progress, never at `isnew`) — same underlying flag, two independent display rules that used
/// to disagree about whether a finished archive was still "new". An archive without a
/// `date_added` tag is treated as still-new (conservative: the flag was set, there's just no
/// timestamp to age it against). Never mutates the stored flag — the mode decides *display*
/// only; explicit clearing (`DELETE /archives/{id}/isnew`) stays orthogonal, and
/// `lanrurugi_search::engine`'s `newonly` filter applies the same mode so the "New Archives"
/// button and the badges never disagree.
pub(crate) fn effective_isnew(a: &lanrurugi_core::entities::Archive, mode: &str) -> bool {
    if !a.isnew {
        return false;
    }
    match mode {
        "until_opened" => true,
        "until_finished" => a.furthest() < a.pagecount,
        _ => {
            if a.pagecount > 0 && a.furthest() >= a.pagecount {
                return false;
            }
            let Some(days) = mode.strip_suffix('d').and_then(|d| d.parse::<u64>().ok()) else {
                // Unknown mode — fall back to showing the badge rather than silently hiding it.
                return true;
            };
            let Some(added) = a.tags.as_string().split(',').find_map(|t| {
                t.trim()
                    .strip_prefix("date_added:")
                    .and_then(|v| v.parse::<u64>().ok())
            }) else {
                return true;
            };
            let now = std::time::SystemTime::now()
                .duration_since(std::time::UNIX_EPOCH)
                .map(|d| d.as_secs())
                .unwrap_or(0);
            now.saturating_sub(added) < days * 24 * 60 * 60
        }
    }
}

/// A legitimate archive ID is always a 40-character lowercase-hex SHA-1 digest
/// (`lanrurugi_storage::id::{legacy_id, size_aware_id}`) — anything else (in particular anything
/// containing `/`, `\`, or `.`) cannot be a real ID and must never be used to build a filesystem
/// path.
pub(crate) fn is_valid_archive_id(id: &str) -> bool {
    id.len() == ARCHIVE_ID_LEN && id.bytes().all(|b| b.is_ascii_hexdigit())
}

/// The same 40-hex id, rebuilt from its parsed bytes — `None` for anything that is not a real id.
///
/// Handlers that join an id into a filesystem path use this rather than validating the request
/// string and then using it: the value that reaches `Path::join` is constructed here from the
/// digits themselves, so it cannot carry a separator or `..` even if the validation above were
/// ever weakened. (`rust/path-injection` cannot see through a custom guard function, so using the
/// rebuilt value is also what makes that query see an untainted path instead of a false positive.)
fn canonical_archive_id(id: &str) -> Option<String> {
    if !is_valid_archive_id(id) {
        return None;
    }
    fn nibble(byte: u8) -> Option<u8> {
        match byte {
            b'0'..=b'9' => Some(byte - b'0'),
            b'a'..=b'f' => Some(byte - b'a' + 10),
            b'A'..=b'F' => Some(byte - b'A' + 10),
            _ => None,
        }
    }
    let raw = id.as_bytes();
    let mut bytes = [0u8; ARCHIVE_ID_LEN / 2];
    for (index, byte) in bytes.iter_mut().enumerate() {
        *byte = (nibble(raw[index * 2])? << 4) | nibble(raw[index * 2 + 1])?;
    }
    let mut canonical = String::with_capacity(ARCHIVE_ID_LEN);
    for byte in bytes {
        use std::fmt::Write as _;
        let _ = write!(canonical, "{byte:02x}");
    }
    Some(canonical)
}

#[derive(Debug, Serialize)]
pub struct ArchiveMetadataJson {
    pub arcid: String,
    pub title: String,
    pub filename: String,
    pub tags: String,
    pub summary: Option<String>,
    pub isnew: bool,
    pub extension: String,
    pub progress: u32,
    /// The furthest page ever reached (`Archive::furthest`): what the card's progress bar and the
    /// "mark as unread / read" choice go by, while `progress` is where reading resumes.
    pub furthest_page: u32,
    pub pagecount: u32,
    pub lastreadtime: u64,
    pub size: u64,
    pub toc: Vec<TocJson>,
    /// LANrurugi-only: whether an Archive split suggestion exists for this archive.
    #[serde(default)]
    pub has_split_suggestion: bool,
}

#[derive(Debug, Serialize)]
pub struct TocJson {
    pub name: String,
    pub page: u32,
}

impl From<&Archive> for ArchiveMetadataJson {
    fn from(a: &Archive) -> Self {
        Self {
            arcid: a.id.to_string(),
            title: a.title.clone(),
            filename: a.name.clone(),
            tags: a.tags.as_string(),
            summary: (!a.summary.is_empty()).then(|| a.summary.clone()),
            isnew: a.isnew,
            extension: a.extension(),
            progress: a.lastreadpage,
            furthest_page: a.furthest(),
            pagecount: a.pagecount,
            lastreadtime: a.lastreadtime,
            size: a.arcsize,
            has_split_suggestion: false,
            toc: a
                .toc
                .iter()
                .map(|t| TocJson {
                    name: t.name.clone(),
                    page: t.page,
                })
                .collect(),
        }
    }
}

/// By-value counterpart of the `&Archive` conversion above — for call sites where the caller's
/// own `Archive` isn't needed afterward (e.g. `list_archives` mapping a whole `Vec<Archive>` it
/// never reads again), this moves each field instead of deep-cloning it.
impl From<Archive> for ArchiveMetadataJson {
    fn from(a: Archive) -> Self {
        Self {
            arcid: a.id.to_string(),
            extension: a.extension(),
            isnew: a.isnew,
            progress: a.lastreadpage,
            furthest_page: a.furthest(),
            pagecount: a.pagecount,
            lastreadtime: a.lastreadtime,
            size: a.arcsize,
            has_split_suggestion: false,
            summary: (!a.summary.is_empty()).then_some(a.summary),
            title: a.title,
            filename: a.name,
            tags: a.tags.as_string(),
            toc: a
                .toc
                .into_iter()
                .map(|t| TocJson {
                    name: t.name,
                    page: t.page,
                })
                .collect(),
        }
    }
}

pub fn router() -> Router<AppState> {
    Router::new()
        .route(
            "/archives",
            get(list_archives).delete(batch_delete_archives),
        )
        .route("/archives/untagged", get(untagged_archives))
        // DELETE only. This used to also carry a `get(get_archive_deprecated)` — a verbatim copy of
        // `/archives/{id}/metadata`, kept solely so clients written against the legacy LANraragi
        // path kept working. Removed deliberately (2026-10-12): the search syntax, filtering and
        // response shapes have diverged far enough that path-level compatibility is no longer worth
        // maintaining, and nothing in this repository ever called it — the frontend fetches
        // `/archives/{id}/metadata` in all four places it needs an archive's metadata. A `GET` here
        // now returns 405, which is the honest answer: the path exists, that method does not.
        .route("/archives/{id}", delete(delete_archive))
        .route(
            "/archives/{id}/metadata",
            get(get_archive_metadata).put(update_archive_metadata),
        )
        .route("/archives/{id}/page", get(get_page))
        .route("/archives/{id}/files", get(get_files))
        .route("/archives/{id}/page-dimensions", get(get_page_dimensions))
        .route(
            "/archives/{id}/files/thumbnails",
            axum::routing::post(generate_page_thumbnails),
        )
        .route(
            "/archives/{id}/thumbnails",
            axum::routing::get(get_page_thumbnails),
        )
        .route(
            "/archives/{id}/thumbnail",
            get(get_archive_thumbnail).put(update_thumbnail),
        )
        .route("/archives/{id}/categories", get(get_archive_categories))
        .route("/archives/{id}/tankoubons", get(get_archive_tankoubons))
        .route(
            "/archives/{id}/toc",
            put(add_toc_entry).delete(remove_toc_entry),
        )
        .route("/archives/{id}/download", get(download_archive))
        .route("/archives/{id}/download-link", get(download_link))
        .route("/archives/{id}/patch", delete(delete_patch))
        .route(
            "/archives/{id}/isnew",
            put(set_new_flag).delete(clear_new_flag),
        )
        .route(
            "/archives/{id}/title-lock",
            put(lock_title).delete(unlock_title),
        )
        .route("/archives/{id}/progress/{page}", put(update_progress))
        .route("/archives/{id}/read-state", put(set_read_state))
        .route("/regen_thumbs", axum::routing::post(regen_thumbs))
}

/// `date_added:<unix_seconds>` lives inside the comma-separated `tags` string, not as its own
/// Redis hash field or `Archive` struct field — same extraction `lanrurugi_search::engine` already
/// does inline at its own two call sites (`newonly` mode's day-window check and `sortby=date_added`
/// itself), duplicated here rather than shared since neither call site takes an `&Archive` (both
/// work off raw Redis hash fields fetched separately). Missing/unparseable → `None`, sorted last
/// (see `list_archives`) rather than defaulting to `0`/`u64::MAX`, which would silently and
/// incorrectly claim to be either the oldest or newest archive in the library.
fn parse_date_added(tags: &str) -> Option<u64> {
    tags.split(',').find_map(|t| {
        t.trim()
            .strip_prefix("date_added:")
            .and_then(|v| v.parse().ok())
    })
}

async fn list_archives(State(state): State<AppState>) -> Response {
    match state.repos.archives.list_all().await {
        Ok(mut archives) => {
            let pending = crate::visibility::pending_ids(&state).await;
            archives.retain(|a| !pending.contains(a.id.as_str()));
            // Ingestion order, newest first — same `sortby=date_added&order=desc` semantics the
            // Library homepage's own default search already uses (`lanrurugi_search::engine`'s
            // `sort_ids`), including that function's own explicit rule that an archive missing
            // `date_added` entirely stays pinned at the very back regardless of sort direction
            // (that engine keeps unkeyed ids in a side list appended after reversing, specifically
            // to avoid flipping them to the *front* under a descending sort — see that function's
            // own comment). `Reverse(Option<u64>)` reproduces the same result from one `sort_by_key`
            // call: `None` sorts as greater than any `Some(_)` once reversed, so an archive with no
            // parseable `date_added` always lands last, and archives that do have one sort newest
            // first — this is the one page in the app that reads `GET /archives` directly rather
            // than going through `/search`'s own `sortby` param (issue #63's own follow-on), so it
            // has to reproduce that ordering itself rather than getting it for free.
            archives.sort_by_key(|a| std::cmp::Reverse(parse_date_added(&a.tags.as_string())));
            let json: Vec<ArchiveMetadataJson> = archives.into_iter().map(Into::into).collect();
            axum::Json(json).into_response()
        }
        Err(e) => error(
            StatusCode::INTERNAL_SERVER_ERROR,
            "get_all_archives",
            e.to_string(),
        ),
    }
}

async fn untagged_archives(State(state): State<AppState>) -> Response {
    match state.repos.archives.list_all().await {
        Ok(archives) => {
            let pending = crate::visibility::pending_ids(&state).await;
            let untagged: Vec<String> = archives
                .into_iter()
                .filter(|a| !pending.contains(a.id.as_str()))
                .filter(|a| !has_meaningful_tags(&a.tags.as_string()))
                .map(|a| a.id.into_string())
                .collect();
            axum::Json(untagged).into_response()
        }
        Err(e) => error(
            StatusCode::INTERNAL_SERVER_ERROR,
            "get_untagged_archives",
            e.to_string(),
        ),
    }
}

/// Legacy `update_indexes` treats artist:/parody:/series:/language:/event:/group:/date_added:/
/// timestamp:/source: tags as "basic" and NOT sufficient to count as tagged (verified:
/// `Utils/Database.pm`).
fn has_meaningful_tags(tags: &str) -> bool {
    tags.split(',').any(|t| {
        let t = t.trim().to_ascii_lowercase();
        if t.is_empty() {
            return false;
        }
        let is_basic = [
            "artist:",
            "parody:",
            "series:",
            "language:",
            "event:",
            "group:",
            "date_added:",
            "timestamp:",
            "source:",
        ]
        .iter()
        .any(|ns| t.starts_with(ns));
        !is_basic
    })
}

/// Read endpoints answer 404 both for an archive outside the guest's scope and for one whose
/// ingest has not finished yet (spec 025) — the same answer as for an id that does not exist.
pub(crate) async fn read_denied(
    state: &AppState,
    auth: Option<&crate::auth_context::AuthContext>,
    id: &lanrurugi_core::ids::ArchiveId,
) -> bool {
    guest_scope_denies(state, auth, id).await
        || crate::visibility::is_pending(state, id.as_str()).await
}

/// 007-guest-restricted-access: `true` when `auth` is a `GuestVisitor` whose scope excludes `id` —
/// i.e. this single-resource request should be denied. Uses the same
/// `search::guest_visible_archive_ids` union T043 computes for search results (both static
/// `archives` membership and dynamic `search`-predicate membership), not
/// `CategoryRepository::for_archive` alone — an archive belonging only to a *dynamic*
/// `visible_to_guest` category would otherwise surface in guest search results (T043) but 404 the
/// moment it's actually opened, a real, user-visible inconsistency between the two code paths that
/// this shared helper avoids by construction. A non-`GuestVisitor` caller (or no auth at all —
/// `require_api_key` never actually calls a handler with `auth: None` today, but this stays
/// permissive rather than assuming that invariant) is never denied here.
pub(crate) async fn guest_scope_denies(
    state: &AppState,
    auth: Option<&crate::auth_context::AuthContext>,
    id: &lanrurugi_core::ids::ArchiveId,
) -> bool {
    if !matches!(
        auth.map(|a| &a.method),
        Some(crate::auth_context::AuthMethod::GuestVisitor)
    ) {
        return false;
    }
    match crate::search::guest_readable_archive_ids(state).await {
        Ok(ids) => !ids.contains(id),
        // Fails closed: a Redis hiccup computing guest scope must not silently grant access.
        Err(_) => true,
    }
}

/// The metadata 404. For an archive that no longer exists, it also says where the work went (a
/// newer revision, a split's volumes), so the reader and editor can follow it instead of dead-ending.
/// An archive that exists but is hidden (guest scope, pending ingest) gets the plain answer.
async fn metadata_not_found(
    state: &AppState,
    auth: Option<&crate::auth_context::AuthContext>,
    id: &lanrurugi_core::ids::ArchiveId,
) -> Response {
    let message = format!("{id} does not exist.");
    let missing = matches!(state.repos.archives.get(id).await, Ok(None));
    let successor = if missing {
        crate::successors::resolve(state, auth, id).await
    } else {
        None
    };
    match successor {
        Some(successor) => (
            StatusCode::NOT_FOUND,
            axum::Json(serde_json::json!({
                "operation": "get_archive_metadata",
                "error": message,
                "success": 0,
                "successor": successor,
            })),
        )
            .into_response(),
        None => not_found("get_archive_metadata", message),
    }
}

/// Same `TANK_`-prefix resolution as `search::resolve_search_entry` — before this, a `TANK_` id
/// here always hit `state.repos.archives.get`, which never has a matching key, so a single
/// Tankoubon's own metadata could never be fetched by ID at all (only ever seen indirectly via a
/// search result already containing one). This is the same latent bug the search endpoints had,
/// just on a different endpoint.
async fn get_archive_metadata(
    State(state): State<AppState>,
    auth: Option<axum::extract::Extension<crate::auth_context::AuthContext>>,
    Path(id): Path<lanrurugi_core::ids::ArchiveId>,
) -> Response {
    if read_denied(&state, auth.as_deref(), &id).await {
        return metadata_not_found(&state, auth.as_deref(), &id).await;
    }
    match crate::search::resolve_search_entry(&state, id.as_str()).await {
        Some(mut json) => {
            // Which tags a person typed rather than a metadata plugin — the editor's "only
            // overwrite the plugin-added tags" and its clear action both need this. The record
            // stores the mark on each tag, while every other caller of this endpoint (and of the
            // search entry behind it) still expects `tags` as the comma string, so the marks come
            // back as this one extra field. A `TANK_` aggregate has no record of its own, so it
            // never carries the field.
            if !id.as_str().starts_with("TANK_")
                && let Some(map) = json.as_object_mut()
                && let Ok(Some(archive)) = state.repos.archives.get(&id).await
            {
                let mut names = archive.tags.manual_names();
                names.sort_unstable();
                map.insert(
                    "manual_tags".to_string(),
                    serde_json::Value::String(names.join(",")),
                );
            }
            axum::Json(json).into_response()
        }
        None => metadata_not_found(&state, auth.as_deref(), &id).await,
    }
}

/// An archive's hand-typed tags as they stand now, sorted and comma-joined — the `manual_tags`
/// field of the auto-plugin response, `""` when nothing is marked.
pub(crate) async fn current_manual_tags(state: &AppState, id: &str) -> String {
    match state
        .repos
        .archives
        .get(&lanrurugi_core::ids::ArchiveId(id.to_string()))
        .await
    {
        Ok(Some(archive)) => {
            let mut names = archive.tags.manual_names();
            names.sort_unstable();
            names.join(",")
        }
        Ok(None) => String::new(),
        Err(e) => {
            tracing::warn!(%id, error = %e, "failed to read the archive's manual tag marks");
            String::new()
        }
    }
}

/// Outcome of deleting one archive's DB record + best-effort on-disk/index/cache cleanup — shared
/// by the recycle path, the permanent purge used by non-user deletions, and the batch handler, so
/// none of them drift on what "delete an archive" actually does.
pub(crate) enum DeleteOneOutcome {
    NotFound,
    Deleted {
        filename: String,
        /// The record could not be copied into the deletion journal, so this delete cannot be
        /// undone from the UI. The delete itself still succeeded (`research.md` D9).
        journal_failed: bool,
    },
    Error(String),
}

/// What the purge tail does to the bytes. Recycling keeps the payload (moved into the bin) and the
/// thumbnails (the bin page needs them); every other caller removes both.
#[derive(Debug, Clone, Copy)]
pub(crate) struct PurgeOptions {
    pub remove_archive_file: bool,
    pub keep_thumbnails: bool,
    /// `true` when the archive is gone for good rather than moved into the bin, which decides
    /// whether its Tankoubon memberships are dropped or kept for a restore.
    pub permanent: bool,
    /// The recycle path writes its own `archive.recycle` entry, so the purge tail must not also
    /// log "deleted".
    pub record_activity: bool,
    /// What the deletion journal records as the origin (`specs/028`): `clean` / `single` /
    /// `superseded` / `split` / `other`.
    pub journal_source: &'static str,
}

impl PurgeOptions {
    /// An older revision retired by the newer one just downloaded. No activity entry of its own:
    /// the replacement is recorded on the new revision's ingest entry instead.
    pub(crate) const SUPERSEDED: Self = Self {
        remove_archive_file: true,
        keep_thumbnails: false,
        permanent: true,
        record_activity: false,
        journal_source: "superseded",
    };
    /// A user-initiated delete of one archive (the reader's own delete button), including the
    /// case where its file was already gone.
    pub(crate) const SINGLE: Self = Self {
        remove_archive_file: true,
        keep_thumbnails: false,
        permanent: true,
        record_activity: true,
        journal_source: "single",
    };
    /// Clean Database's own second pass.
    pub(crate) const CLEAN: Self = Self {
        remove_archive_file: true,
        keep_thumbnails: false,
        permanent: true,
        record_activity: true,
        journal_source: "clean",
    };
    /// Specs/019: the payload already moved into the bin, and its cover must survive there.
    pub(crate) const AFTER_RECYCLE: Self = Self {
        remove_archive_file: false,
        keep_thumbnails: true,
        permanent: false,
        record_activity: false,
        journal_source: "single",
    };
}

/// Drops the archive record and every id-keyed thing around it. The caller decides whether the
/// bytes go (see [`PurgeOptions`]); this never creates a bin entry.
pub(crate) async fn purge_one_archive(
    state: &AppState,
    id: &lanrurugi_core::ids::ArchiveId,
    auth: Option<&crate::auth_context::AuthContext>,
    options: PurgeOptions,
) -> DeleteOneOutcome {
    let archive = match state.repos.archives.get(id).await {
        Ok(Some(a)) => a,
        Ok(None) => return DeleteOneOutcome::NotFound,
        Err(e) => return DeleteOneOutcome::Error(e.to_string()),
    };
    // specs/028: copy the whole record into the deletion journal *before* the record is gone. A
    // failure never blocks the delete — it only means this particular one cannot be undone, which
    // the caller has to report.
    let journal =
        crate::deletions::journal_put_best_effort(state, &archive, options.journal_source).await;
    let journaled = matches!(journal, crate::deletions::JournalWrite::Recorded);
    let journal_failed = matches!(journal, crate::deletions::JournalWrite::Failed);
    // The library takes the record out of every derived set along with it.
    match state.lifecycle.delete_archive(id).await {
        Ok(_) => {
            // The only success-path log line this handler had before this was added — every other
            // outcome below is a best-effort cleanup failure (`warn!`) or silently discarded
            // (`let _ =`), so a normal, successful delete previously produced zero tracing output
            // at all, leaving no audit trail in `general.log` for what is a real, irreversible,
            // user-triggered destructive action (unlinks the archive's file from disk, not just a
            // DB record).
            tracing::info!(%id, "deleted archive");
            // A permanent delete takes the Tankoubon memberships with it; a recycle keeps them so
            // restoring from the bin puts the archive back where it was (see `tank_members`).
            if options.permanent {
                crate::tank_members::after_permanent_delete(state, &archive).await;
                // A recycle keeps both the patch file and this record, so restoring from the bin
                // still knows where the patch pages came from; a permanent delete ends both.
                crate::patch_provenance::forget(state, id.as_str()).await;
            }
            if options.record_activity {
                crate::activity::record_manual(
                    state,
                    auth,
                    lanrurugi_storage::activity::action_types::ARCHIVE_DELETE,
                    lanrurugi_storage::activity::ActivityTarget {
                        id: Some(id.to_string()),
                        label: Some(archive.name.clone()),
                        kind: Some("archive".to_string()),
                    },
                    lanrurugi_storage::activity::Outcome::Success,
                    None,
                    // `label` above is just the archive's display title — the on-disk path is the
                    // one piece of information a "was this really deleted, and from where" audit
                    // actually needs, and it's gone from `state.repos.archives` the moment this
                    // delete commits, so this is its only surviving record.
                    Some(json!({ "file": archive.file })),
                )
                .await;
            }
            if let Err(e) = state.recommend_cache.delete_for(id.as_str()).await {
                tracing::warn!(%id, error = %e, "failed to remove deleted archive from recommendation cache");
            }
            // The thumbnail failure memory is keyed by archive id, which is only the SHA-1 of the
            // file's first 512 KB — an id can come back attached to different bytes, so a leftover
            // entry would blacklist a re-imported archive that has nothing wrong with it.
            crate::thumbnail_failures::clear_archive(state, id.as_str()).await;
            // Issue #102 — three kinds of data that live OUTSIDE the archive record and so survive
            // its deletion. Each is best-effort for the same reason as the index cleanup above: the
            // record is already gone, and failing here must not turn a completed delete into an
            // error. Doing them here, in the one function both the manual delete and
            // `clean_database` call, is what keeps the two paths from drifting apart again.
            match state.repos.categories.remove_archive_from_all(id).await {
                Ok(changed) if changed > 0 => {
                    tracing::debug!(%id, categories = changed, "removed deleted archive from its categories");
                }
                Ok(_) => {}
                Err(e) => {
                    tracing::warn!(%id, error = %e, "failed to remove deleted archive from its categories");
                }
            }
            match state.bookmarks.remove_all_for_archive(id.as_str()).await {
                Ok(removed) if removed > 0 => {
                    tracing::debug!(%id, bookmarks = removed, "removed deleted archive's bookmarks");
                }
                Ok(_) => {}
                Err(e) => {
                    tracing::warn!(%id, error = %e, "failed to remove deleted archive's bookmarks");
                }
            }
            // `stamp_ids` was read off the record before it was deleted — a stamp's own
            // `STAMPS_*` hash is a separate key that the record's removal doesn't touch.
            if !archive.stamp_ids.is_empty()
                && let Err(e) = state.repos.stamps.delete_many_raw(&archive.stamp_ids).await
            {
                tracing::warn!(%id, error = %e, "failed to remove deleted archive's stamps");
            }
            // A completed download-queue entry references the archive(s) it produced via
            // `archive_ids` — deleting the archive without also deleting this entry left a
            // "successful download" row in the Upload page's queue pointing at an id that no
            // longer resolves to anything (confirmed live: reported as confusing, expected the
            // queue entry to go too). No reverse index from archive id to queue item exists (a
            // queue entry's `archive_ids` can hold more than one id for a multi-resource
            // download), so this scans the full queue — acceptable here since the queue is orders
            // of magnitude smaller than the archive library and this only runs once per delete,
            // not on any hot read path. Best-effort, same reasoning as the cleanups above.
            match state.download_queue.list_all().await {
                Ok(items) => {
                    let stale: Vec<String> = items
                        .into_iter()
                        .filter(|item| {
                            item.archive_ids
                                .as_ref()
                                .is_some_and(|ids| ids.iter().any(|a| a == id.as_str()))
                        })
                        .map(|item| item.id)
                        .collect();
                    if !stale.is_empty()
                        && let Err(e) = state.download_queue.delete_many(&stale).await
                    {
                        tracing::warn!(%id, error = %e, "failed to remove deleted archive's download-queue entries");
                    }
                }
                Err(e) => {
                    tracing::warn!(%id, error = %e, "failed to scan download queue for deleted archive's entries");
                }
            }
            // Real legacy's own `delete_archive` (`~/LANraragi/lib/LANraragi/Model/Archive.pm`)
            // unconditionally deletes the archive file, its cover thumbnail, and its per-page
            // thumbnail cache directory too — not an opt-in checkbox. This was missing entirely
            // here (confirmed via a real deleted archive whose ~97MB file and DB record's absence
            // still left the file sitting on disk indefinitely), silently accumulating orphaned
            // files on every delete. Best-effort (logged, not propagated) for the same reason as
            // the search-index cleanup above — the DB record is already gone either way.
            // `LRR_FILEMAP` maps this path to this id. Left behind after the record is gone, a
            // re-upload of the identical bytes to the identical path ingests as "Unchanged" — the
            // pipeline returns before writing a record, leaving the file on disk with nothing
            // pointing at it and every reader URL for it 404ing. Best-effort, like the rest of this
            // cleanup: the record is already gone either way.
            match state.redis.config.get().await {
                Ok(mut conn) => {
                    let _: Result<(), _> = conn
                        .hdel(lanrurugi_storage::keys::FILEMAP_KEY, &archive.file)
                        .await;
                }
                Err(e) => {
                    tracing::warn!(%id, error = %e, "could not drop the deleted archive's filemap entry")
                }
            }
            if options.remove_archive_file {
                if let Err(e) = tokio::fs::remove_file(&archive.file).await
                    && e.kind() != std::io::ErrorKind::NotFound
                {
                    tracing::warn!(%id, file = %archive.file, error = %e, "failed to remove deleted archive's file from disk");
                }
                // The sidecar snapshots this archive's own filename/title; with the bytes gone it
                // can never be read back for anything, and leaving it behind is exactly the
                // orphaned `<ab>/<id>.json` files a library accumulates (found live in `./ef/`).
                if let Err(e) =
                    lanrurugi_storage::sidecar::remove(&state.library.archive_dir, id.as_str())
                {
                    tracing::warn!(%id, error = %e, "failed to remove deleted archive's sidecar");
                }
            }
            // A sidecar `.patch.zip` (issue #77's own follow-on design) is associated purely by
            // filename convention (same directory, same stem) — leaving it behind after its
            // target archive is gone would either sit as a dangling orphan forever, or (worse)
            // get silently picked up by some future, differently-content archive that happens to
            // land on the same filename, splicing in pages that were never meant to apply to it.
            // Best-effort, same reasoning as every other cleanup here.
            if options.remove_archive_file {
                let patch_path =
                    lanrurugi_scanner::patch::patch_path_for(std::path::Path::new(&archive.file));
                if let Err(e) = tokio::fs::remove_file(&patch_path).await
                    && e.kind() != std::io::ErrorKind::NotFound
                {
                    tracing::warn!(%id, patch_path = %patch_path.display(), error = %e, "failed to remove deleted archive's patch file from disk");
                }
            }
            if !options.keep_thumbnails {
                let shard = &id[0..2.min(id.len())];
                for format in lanrurugi_scanner::thumbnail::ThumbFormat::ALL {
                    let thumb_path = state
                        .library
                        .thumb_dir
                        .join(shard)
                        .join(format!("{id}.{}", format.extension()));
                    let _ = tokio::fs::remove_file(&thumb_path).await;
                }
                let pages_dir = state.library.thumb_dir.join(shard).join(id.as_str());
                let _ = tokio::fs::remove_dir_all(&pages_dir).await;
                lanrurugi_scanner::fingerprints::FingerprintStore::new(&state.library.cache_dir)
                    .remove(id.as_str());
                crate::duplicate_pages::invalidate_cache(&state.library.cache_dir, id.as_str());
            }
            DeleteOneOutcome::Deleted {
                filename: archive.name,
                journal_failed,
            }
        }
        Err(e) => {
            // The record survived, so its journal entry is wrong: a later restore would find the
            // id already present. Best-effort drop, matching every other cleanup on a failure.
            if journaled
                && let Err(e) = crate::deletions::forget_journal_entry(state, id.as_str()).await
            {
                tracing::warn!(%id, error = %e, "could not drop a journal entry for a failed delete");
            }
            // The archive was found (a real target existed) but the actual DB delete failed —
            // a genuine attempted-and-failed deletion, not a pre-execution lookup miss.
            if options.record_activity {
                crate::activity::record_manual(
                    state,
                    auth,
                    lanrurugi_storage::activity::action_types::ARCHIVE_DELETE,
                    lanrurugi_storage::activity::ActivityTarget {
                        id: Some(id.to_string()),
                        label: Some(archive.name.clone()),
                        kind: Some("archive".to_string()),
                    },
                    lanrurugi_storage::activity::Outcome::Failure {
                        reason: e.to_string(),
                    },
                    None,
                    Some(json!({ "file": archive.file })),
                )
                .await;
            }
            DeleteOneOutcome::Error(e.to_string())
        }
    }
}

/// Refuses to delete a *healthy* archive that a Tankoubon still lists: taking it out silently
/// reshuffles that book's pages, so the user has to remove it from the book first. A damaged one
/// (the integrity scan recorded a finding, or its file is already gone) may go — that is exactly
/// what "delete the damaged archive" means.
pub(crate) async fn tank_member_delete_refusal(
    state: &AppState,
    id: &lanrurugi_core::ids::ArchiveId,
) -> Option<axum::response::Response> {
    let in_tank = match state.repos.groupings.for_archive(id).await {
        Ok(tanks) => !tanks.is_empty(),
        Err(e) => {
            // Advisory only: refusing every delete while Redis is unreachable would be worse than
            // letting this one tankoubon member go, which the user asked for explicitly.
            tracing::warn!(id = %id, error = %e, "could not check whether an archive belongs to a Tankoubon; allowing the delete");
            false
        }
    };
    if !in_tank {
        return None;
    }
    let file_missing = match state.repos.archives.get(id).await {
        Ok(Some(a)) => !std::path::Path::new(&a.file).is_file(),
        _ => false,
    };
    if file_missing
        || crate::integrity_scan::recorded_finding(state, id)
            .await
            .is_some()
    {
        return None;
    }
    Some(error(
        StatusCode::CONFLICT,
        "delete_archive",
        "This archive belongs to a Tankoubon. Remove it from the Tankoubon first, or delete it here after the integrity scan reports it as damaged.",
    ))
}

async fn delete_archive(
    State(state): State<AppState>,
    Path(id): Path<lanrurugi_core::ids::ArchiveId>,
    auth: Option<axum::extract::Extension<crate::auth_context::AuthContext>>,
) -> Response {
    if let Some(refusal) = tank_member_delete_refusal(&state, &id).await {
        return refusal;
    }
    match crate::recycle::recycle_archive(&state, &id, auth.as_ref().map(|e| &e.0)).await {
        DeleteOneOutcome::NotFound => not_found("delete_archive", format!("{id} does not exist.")),
        DeleteOneOutcome::Deleted {
            filename,
            journal_failed,
        } => axum::Json(json!({
            "operation": "delete_archive",
            "id": id,
            "filename": filename,
            "success": 1,
            "recycled": true,
            "journal_failed": journal_failed,
        }))
        .into_response(),
        DeleteOneOutcome::Error(e) => error(StatusCode::INTERNAL_SERVER_ERROR, "delete_archive", e),
    }
}

/// `DELETE /archives` (issue #63), body `{ids: [...]}` — same "plural resource, `DELETE` with a
/// JSON body carrying which ones" shape `activity.rs::bulk_delete_activity` (`DELETE /activity`)
/// already established in this codebase, not a `POST .../batch-delete` action-style path; `DELETE`
/// *can* carry a request body per RFC 9110 (silently dropped by some older proxies/clients in
/// practice, but Axum and this project's own frontend both handle it fine, and precedent already
/// exists here). The Batch page's own "delete archives" operation previously fired
/// `DELETE /archives/{id}` once per selected archive from the frontend as a plain sequential loop
/// (no atomicity, no single audit point, and — since each request only ever reported its own
/// pass/fail — no way for the caller to know *which* ids failed without diffing the library
/// before/after). This does the same per-id work (`delete_one_archive`, identical cleanup to the
/// single-delete endpoint) server-side in one request, and reports a per-id result list so the
/// frontend can show exactly what happened rather than assuming full success.
///
/// Session-only (`route_policy.csv` denies every token role and `anonymous`) — deliberately
/// stricter than every other archive-mutating endpoint in this file, all of which a Token (Admin
/// or Guest) can call. A single wrong/leaked API token being able to wipe an arbitrary-sized slice
/// of the library in one request is a materially larger blast radius than any one of the
/// single-target endpoints token access already permits, and this project has no legitimate
/// automation use case for bulk deletion the way it does for e.g. scripted uploads or metadata
/// edits — so the extra restriction has no real workflow it breaks.
async fn batch_delete_archives(
    State(state): State<AppState>,
    auth: Option<axum::extract::Extension<crate::auth_context::AuthContext>>,
    axum::Json(body): axum::Json<BatchDeleteRequest>,
) -> Response {
    let auth = auth.as_ref().map(|e| &e.0);
    // No `with_capacity` from `body.ids` — its length is request-controlled, and CodeQL's
    // `rust/uncontrolled-allocation-size` is right that reserving it up front is a needless
    // allocation the request gets to size. The Vec grows to what it actually pushes.
    let mut results = Vec::new();
    let mut deleted_count = 0u32;
    for id in &body.ids {
        // Same refusal as the single-delete endpoint, reported per id so one Tankoubon member in
        // the selection does not fail the whole batch.
        if tank_member_delete_refusal(&state, id).await.is_some() {
            results.push(BatchDeleteResult {
                id: id.to_string(),
                success: false,
                recycled: false,
                filename: None,
                error: Some("archive belongs to a Tankoubon".to_string()),
            });
            continue;
        }
        let outcome = crate::recycle::recycle_archive(&state, id, auth).await;
        results.push(match outcome {
            DeleteOneOutcome::NotFound => BatchDeleteResult {
                id: id.to_string(),
                success: false,
                recycled: false,
                filename: None,
                error: Some(format!("{id} does not exist.")),
            },
            DeleteOneOutcome::Deleted { filename, .. } => {
                deleted_count += 1;
                BatchDeleteResult {
                    id: id.to_string(),
                    success: true,
                    recycled: true,
                    filename: Some(filename),
                    error: None,
                }
            }
            DeleteOneOutcome::Error(e) => {
                // The response is a 200 with per-id results, so without this the only trace of a
                // failed delete is a field a client may never look at.
                tracing::error!(id = %id, error = %e, "batch delete failed for one archive");
                BatchDeleteResult {
                    id: id.to_string(),
                    success: false,
                    recycled: false,
                    filename: None,
                    error: Some(e),
                }
            }
        });
    }
    axum::Json(json!({
        "operation": "batch_delete_archives",
        "success": 1,
        "deleted": deleted_count,
        "recycled_count": deleted_count,
        "total": body.ids.len(),
        "results": results,
    }))
    .into_response()
}

#[derive(Debug, Deserialize)]
struct BatchDeleteRequest {
    ids: Vec<lanrurugi_core::ids::ArchiveId>,
}

#[derive(Debug, Serialize)]
struct BatchDeleteResult {
    id: String,
    success: bool,
    /// Always true for a success as of specs/019 — the archive moved into the recycle bin rather
    /// than being destroyed.
    recycled: bool,
    #[serde(skip_serializing_if = "Option::is_none")]
    filename: Option<String>,
    #[serde(skip_serializing_if = "Option::is_none")]
    error: Option<String>,
}

async fn get_archive_categories(
    State(state): State<AppState>,
    Path(id): Path<lanrurugi_core::ids::ArchiveId>,
) -> Response {
    // Issue #67: reverse-index-backed (`CategoryRepository::for_archive`) — no longer a
    // `list_all()` full-library scan + linear `.contains()` check per category.
    match state.repos.categories.for_archive(&id).await {
        Ok(categories) => {
            // Static memberships from the reverse index, then the dynamic categories whose saved
            // search this archive (or Tankoubon) matches right now — those keep no member list,
            // so the reverse index cannot know them.
            let dynamic = crate::search::matching_dynamic_categories(&state, id.as_str()).await;
            let matching: Vec<_> = categories
                .into_iter()
                .map(|c| (c, false))
                .chain(dynamic.into_iter().map(|c| (c, true)))
                .map(|(c, dynamic)| {
                    json!({
                        "id": c.catid,
                        "name": c.name,
                        "pinned": if c.pinned { 1 } else { 0 },
                        "search": c.search,
                        "archives": c.archives,
                        "dynamic": dynamic,
                    })
                })
                .collect();
            axum::Json(json!({
                "operation": "find_arc_categories",
                "success": 1,
                "categories": matching,
            }))
            .into_response()
        }
        Err(e) => error(
            StatusCode::INTERNAL_SERVER_ERROR,
            "find_arc_categories",
            e.to_string(),
        ),
    }
}

async fn get_archive_tankoubons(
    State(state): State<AppState>,
    Path(id): Path<lanrurugi_core::ids::ArchiveId>,
) -> Response {
    // Issue #67: reverse-index-backed (`GroupingRepository::for_archive`) — no longer a
    // `list_all()` full-library scan + linear `.contains()` check per grouping.
    match state.repos.groupings.for_archive(&id).await {
        Ok(groupings) => {
            let ids: Vec<String> = groupings
                .into_iter()
                .map(|g| g.tankid.into_string())
                .collect();
            axum::Json(json!({
                "operation": "find_arc_tankoubons",
                "success": 1,
                "tankoubons": ids,
            }))
            .into_response()
        }
        Err(e) => error(
            StatusCode::INTERNAL_SERVER_ERROR,
            "find_arc_tankoubons",
            e.to_string(),
        ),
    }
}

#[derive(Debug, Deserialize)]
pub struct TocParams {
    page: u32,
    title: Option<String>,
}

async fn add_toc_entry(
    State(state): State<AppState>,
    Path(id): Path<lanrurugi_core::ids::ArchiveId>,
    auth: Option<axum::extract::Extension<crate::auth_context::AuthContext>>,
    Query(params): Query<TocParams>,
) -> Response {
    if id.0.starts_with("TANK_") {
        return error(
            StatusCode::BAD_REQUEST,
            "update_toc",
            "Tankoubon entries do not have their own ToC — use the member archive's ID instead.",
        );
    }
    let Some(title) = params.title else {
        return error(StatusCode::BAD_REQUEST, "update_toc", "title is required.");
    };
    let page = params.page;
    // Snapshot what the write is about to change before touching the record: the activity entry
    // must name the marker and the page it came from, and a unique code moving pages is one
    // update, not a remove plus an add (see `ARCHIVE_TOC_UPDATE`).
    let before_archive = state.repos.archives.get(&id).await.ok().flatten();
    let label = before_archive.as_ref().map(|a| a.title.clone());
    let replaced_at_page = before_archive
        .as_ref()
        .and_then(|a| a.toc.iter().find(|t| t.page == page))
        .map(|t| t.name.clone());
    let moved_from = if lanrurugi_core::toc_codes::is_unique(&title) {
        before_archive
            .as_ref()
            .and_then(|a| a.toc.iter().find(|t| t.name == title))
            .map(|t| t.page)
    } else {
        None
    };

    let updated = state
        .lifecycle
        .update_archive(&id, |archive| {
            archive.toc.retain(|t| t.page != page);
            // A unique code (`toc-codes.json`) set on a new page moves there; anything
            // else is unique per page only.
            if lanrurugi_core::toc_codes::is_unique(&title) {
                archive.toc.retain(|t| t.name != title);
            }
            archive.toc.push(TocEntry {
                page,
                name: title.clone(),
                anchor: None,
            });
            archive.toc.sort_by_key(|t| t.page);
        })
        .await;
    match updated {
        Ok(None) => not_found("update_toc", format!("{id} does not exist.")),
        Ok(Some(archive)) => {
            // Record which page this chapter is on, in the background, exactly like a bookmark or
            // a stamp: a later revision can then put it back on the same page.
            crate::page_relocate::anchor_later(
                &state,
                &archive,
                page,
                crate::page_relocate::AnchorTarget::Toc(title.clone()),
            );
            let unchanged = replaced_at_page.as_deref() == Some(title.as_str())
                && moved_from.is_none_or(|from| from == page);
            if !unchanged {
                let action = if moved_from.is_some() || replaced_at_page.is_some() {
                    lanrurugi_storage::activity::action_types::ARCHIVE_TOC_UPDATE
                } else {
                    lanrurugi_storage::activity::action_types::ARCHIVE_TOC_ADD
                };
                // A move names the marker that moved, from its old page; a same-page replace
                // names the marker it displaced. Never mix the two into one misleading pair.
                let before = moved_from
                    .map(|from| json!({ "page": from, "name": title }))
                    .or_else(|| {
                        replaced_at_page
                            .as_ref()
                            .map(|prev| json!({ "page": page, "name": prev }))
                    });
                crate::activity::record_manual(
                    &state,
                    auth.as_ref().map(|e| &e.0),
                    action,
                    lanrurugi_storage::activity::ActivityTarget {
                        id: Some(id.to_string()),
                        label,
                        kind: Some("archive".to_string()),
                    },
                    lanrurugi_storage::activity::Outcome::Success,
                    before,
                    Some(json!({ "page": page, "name": title })),
                )
                .await;
            }
            ok(
                "update_toc",
                [(
                    "successMessage",
                    json!(format!("Added ToC entry for page {}.", params.page)),
                )],
            )
        }
        Err(e) => error(
            StatusCode::INTERNAL_SERVER_ERROR,
            "update_toc",
            e.to_string(),
        ),
    }
}

#[derive(Debug, Deserialize)]
pub struct TocDeleteParams {
    page: u32,
}

async fn remove_toc_entry(
    State(state): State<AppState>,
    Path(id): Path<lanrurugi_core::ids::ArchiveId>,
    auth: Option<axum::extract::Extension<crate::auth_context::AuthContext>>,
    Query(params): Query<TocDeleteParams>,
) -> Response {
    if id.0.starts_with("TANK_") {
        return error(
            StatusCode::BAD_REQUEST,
            "remove_toc",
            "Tankoubon entries do not have their own ToC — use the member archive's ID instead.",
        );
    }
    let page = params.page;
    let before_archive = state.repos.archives.get(&id).await.ok().flatten();
    let label = before_archive.as_ref().map(|a| a.title.clone());
    let removed = before_archive
        .as_ref()
        .and_then(|a| a.toc.iter().find(|t| t.page == page))
        .cloned();
    match state
        .lifecycle
        .update_archive(&id, |archive| archive.toc.retain(|t| t.page != page))
        .await
    {
        Ok(None) => not_found("remove_toc", format!("{id} does not exist.")),
        Ok(Some(_)) => {
            if let Some(entry) = removed {
                crate::activity::record_manual(
                    &state,
                    auth.as_ref().map(|e| &e.0),
                    lanrurugi_storage::activity::action_types::ARCHIVE_TOC_REMOVE,
                    lanrurugi_storage::activity::ActivityTarget {
                        id: Some(id.to_string()),
                        label,
                        kind: Some("archive".to_string()),
                    },
                    lanrurugi_storage::activity::Outcome::Success,
                    Some(json!({ "page": entry.page, "name": entry.name })),
                    None,
                )
                .await;
            }
            ok(
                "remove_toc",
                [(
                    "successMessage",
                    json!(format!("Removed ToC entry for page {}.", params.page)),
                )],
            )
        }
        Err(e) => error(
            StatusCode::INTERNAL_SERVER_ERROR,
            "remove_toc",
            e.to_string(),
        ),
    }
}

#[derive(Debug, Deserialize)]
pub struct DownloadParams {
    /// For a PDF: serve it as `application/pdf`, `inline`, so the browser opens it in its own
    /// viewer (selectable, searchable text) instead of saving it.
    #[serde(default)]
    inline: bool,
}

/// `GET /archives/{id}/download-link` — where the browser should go to fetch the bytes: the
/// configured direct host (signed) when the site is behind a proxy, this origin otherwise.
async fn download_link(
    State(state): State<AppState>,
    Path(id): Path<lanrurugi_core::ids::ArchiveId>,
) -> Response {
    if crate::visibility::is_pending(&state, id.as_str()).await {
        return not_found("download_link", format!("{id} does not exist."));
    }
    let url = crate::direct_download::link(
        &state,
        &format!("archives:{id}"),
        &format!("/api/dl/archives/{id}"),
        &format!("/api/archives/{id}/download"),
    )
    .await;
    axum::Json(serde_json::json!({ "url": url })).into_response()
}

async fn download_archive(
    State(state): State<AppState>,
    Path(id): Path<lanrurugi_core::ids::ArchiveId>,
    Query(params): Query<DownloadParams>,
    headers: HeaderMap,
) -> Response {
    if crate::visibility::is_pending(&state, id.as_str()).await {
        return not_found("download_archive", format!("{id} does not exist."));
    }
    let archive = match state.repos.archives.get(&id).await {
        Ok(Some(a)) => a,
        Ok(None) => return not_found("download_archive", "No archive ID specified."),
        Err(e) => {
            return error(
                StatusCode::INTERNAL_SERVER_ERROR,
                "download_archive",
                e.to_string(),
            )
        }
    };
    if params.inline
        && lanrurugi_scanner::archive_format::is_pdf(std::path::Path::new(&archive.file))
    {
        return inline_pdf(&archive).await;
    }
    serve_archive_download(&archive, byte_range(&headers), if_range(&headers)).await
}

/// The bytes `/archives/{id}/download` serves, shared with the share recipient route (017).
pub(crate) async fn serve_archive_download(
    archive: &Archive,
    range: Option<&str>,
    if_range: Option<&str>,
) -> Response {
    // A sidecar `.patch.zip` (issue #77's own follow-on design) means the reader is showing pages
    // that don't exist in the archive file itself — downloading the raw file as-is would silently
    // drop them. The repackaged archive is cached under a fingerprint of the archive and its
    // patch, so a resumed download can be answered with a range instead of a fresh body.
    let archive_file = archive.file.clone();
    let disposition = content_disposition_for(archive);
    let patch = lanrurugi_scanner::patch::patch_path_for(std::path::Path::new(&archive_file));
    if !patch.is_file() {
        // The common case: no sidecar, the file on disk is the download.
        return serve_download_file(
            std::path::Path::new(&archive.file),
            disposition,
            "application/octet-stream",
            range,
            if_range,
        )
        .await;
    }
    let job = Repack::Merged {
        archive: std::path::PathBuf::from(&archive_file),
        blake3: archive.blake3.clone(),
        patch,
    };
    let cache = repack_cache_path("merged", &job.cache_key());
    if !cache.is_file() {
        // A range needs the length up front, so a file still being built cannot answer it: the
        // build is started and the request waits for it, which a download manager sees as a slow
        // first response rather than an error it has to retry blindly.
        if range.is_some() {
            drop(begin_repack(cache.clone(), job));
            if !wait_repack(&cache, REPACK_WAIT).await {
                return repack_pending();
            }
        } else {
            // No range: answer from the file while it is being written. Waiting for the whole
            // archive first is what turned a large tankoubon or patch merge into a gateway
            // timeout — nginx gives up at 60 s, a CDN at 100 s, and nothing had been sent yet.
            return follow_repack(cache, job, disposition, "application/octet-stream");
        }
    }
    serve_download_file(
        &cache,
        disposition,
        "application/octet-stream",
        range,
        if_range,
    )
    .await
}

/// Serves `path` as an attachment, honouring a single-range `Range` request. Shared by the plain
/// archive file and by every repackaged download (a merged patch, a tankoubon zip), which used to
/// answer ranges only when the bytes happened to be a plain file.
pub(crate) async fn serve_download_file(
    path: &std::path::Path,
    disposition: String,
    content_type: &str,
    range: Option<&str>,
    if_range: Option<&str>,
) -> Response {
    let mut file = match tokio::fs::File::open(path).await {
        Ok(file) => file,
        Err(e) => {
            return error(
                StatusCode::INTERNAL_SERVER_ERROR,
                "download_archive",
                e.to_string(),
            )
        }
    };
    let metadata = file.metadata().await.ok();
    let length = metadata.as_ref().map(|m| m.len());
    // A strong validator: browsers only resume a download that carries one, and `If-Range` is
    // what keeps a resume from splicing a replaced file onto the old bytes.
    let etag = metadata.as_ref().map(|m| {
        let modified = m
            .modified()
            .ok()
            .and_then(|t| t.duration_since(std::time::UNIX_EPOCH).ok())
            .map(|d| d.as_secs())
            .unwrap_or(0);
        format!("\"{:x}-{modified:x}\"", m.len())
    });
    let range_still_valid = match (if_range, etag.as_deref()) {
        (Some(value), Some(etag)) => value.trim() == etag,
        (Some(_), None) => false,
        (None, _) => true,
    };
    let range = range.filter(|_| range_still_valid);
    if let (Some(spec), Some(total)) = (range, length)
        && let Some((start, end)) = parse_byte_range(spec, total)
    {
        if tokio::io::AsyncSeekExt::seek(&mut file, std::io::SeekFrom::Start(start))
            .await
            .is_ok()
        {
            let mut response = (
                StatusCode::PARTIAL_CONTENT,
                [
                    (header::CONTENT_TYPE, content_type.to_string()),
                    (header::CONTENT_DISPOSITION, disposition.clone()),
                    (
                        header::CONTENT_RANGE,
                        format!("bytes {start}-{end}/{total}"),
                    ),
                    (header::ACCEPT_RANGES, "bytes".to_string()),
                ],
                axum::body::Body::from_stream(tokio_util::io::ReaderStream::with_capacity(
                    tokio::io::AsyncReadExt::take(file, end - start + 1),
                    crate::common::STREAM_CHUNK_SIZE,
                )),
            )
                .into_response();
            response
                .headers_mut()
                .insert(header::CONTENT_LENGTH, (end - start + 1).into());
            if let Some(etag) = etag.as_deref()
                && let Ok(value) = header::HeaderValue::from_str(etag)
            {
                response.headers_mut().insert(header::ETAG, value);
            }
            return response;
        }
        // Seeking failed: start the body over rather than fail the download.
        if let Ok(fresh) = tokio::fs::File::open(path).await {
            file = fresh;
        }
    }
    let mut response = (
        [
            (header::CONTENT_TYPE, content_type.to_string()),
            (header::CONTENT_DISPOSITION, disposition),
            (header::ACCEPT_RANGES, "bytes".to_string()),
        ],
        axum::body::Body::from_stream(tokio_util::io::ReaderStream::with_capacity(
            file,
            crate::common::STREAM_CHUNK_SIZE,
        )),
    )
        .into_response();
    if let Some(length) = length {
        response
            .headers_mut()
            .insert(header::CONTENT_LENGTH, length.into());
    }
    if let Some(etag) = etag.as_deref()
        && let Ok(value) = header::HeaderValue::from_str(etag)
    {
        response.headers_mut().insert(header::ETAG, value);
    }
    response
}

/// A download that has to be repackaged before it can be served. The bytes depend only on the
/// inputs listed here, which is also what names the cache file.
pub(crate) enum Repack {
    /// A patched archive, rebuilt as one zip.
    Merged {
        archive: std::path::PathBuf,
        /// The archive's record's BLAKE3, which checks the patch without reading the archive.
        blake3: Option<String>,
        patch: std::path::PathBuf,
    },
    /// A tankoubon, zipped from its members in reading order.
    Tankoubon {
        tank: String,
        members: Vec<crate::tankoubon_zip::MemberSource>,
    },
}

impl Repack {
    /// Everything the produced bytes depend on — including the member order, their names inside
    /// the zip and the members that are missing — so any change lands on a new cache file.
    pub(crate) fn cache_key(&self) -> String {
        let mut key = String::new();
        let files: Vec<(&str, &std::path::Path)> = match self {
            Self::Merged { archive, patch, .. } => vec![("archive", archive), ("patch", patch)],
            Self::Tankoubon { members, .. } => members
                .iter()
                .enumerate()
                .filter_map(|(index, member)| match member {
                    crate::tankoubon_zip::MemberSource::File { title, path } => {
                        key.push_str(&format!("{index}\u{1f}{title}\u{1f}"));
                        Some(("member", path.as_path()))
                    }
                    crate::tankoubon_zip::MemberSource::Missing { title } => {
                        key.push_str(&format!("{index}\u{1f}missing\u{1f}{title}\u{1f}"));
                        None
                    }
                })
                .collect(),
        };
        for (tag, path) in files {
            key.push_str(&format!("{tag}\u{1f}{}\u{1f}", path.to_string_lossy()));
            if let Ok(meta) = std::fs::metadata(path) {
                key.push_str(&format!("{}\u{1f}", meta.len()));
                if let Ok(modified) = meta.modified()
                    && let Ok(since) = modified.duration_since(std::time::UNIX_EPOCH)
                {
                    key.push_str(&format!("{}\u{1f}", since.as_nanos()));
                }
            }
            key.push('\u{1e}');
        }
        if let Self::Tankoubon { tank, .. } = self {
            // The naming version: bump it when entry names change, so a cached zip is rebuilt.
            key.insert_str(0, &format!("{tank}\u{1e}names-2\u{1e}"));
        }
        let digest = blake3::hash(key.as_bytes());
        digest.to_hex().to_string()
    }
}

/// One lock per cache file, so the many connections a download manager opens at once produce a
/// single build instead of one per connection.
fn repack_lock(cache: &std::path::Path) -> std::sync::Arc<tokio::sync::Mutex<()>> {
    static LOCKS: std::sync::OnceLock<
        std::sync::Mutex<
            std::collections::HashMap<std::path::PathBuf, std::sync::Arc<tokio::sync::Mutex<()>>>,
        >,
    > = std::sync::OnceLock::new();
    let locks = LOCKS.get_or_init(|| std::sync::Mutex::new(std::collections::HashMap::new()));
    let mut locks = locks.lock().expect("repack locks");
    locks
        .entry(cache.to_path_buf())
        .or_insert_with(|| std::sync::Arc::new(tokio::sync::Mutex::new(())))
        .clone()
}

/// Builds the cache file unless it is already there. Writes under a temporary name and renames, so
/// a crash never leaves a half-written file that looks complete.
pub(crate) async fn ensure_repack(cache: &std::path::Path, job: Repack) -> bool {
    if cache.is_file() {
        return true;
    }
    let lock = repack_lock(cache);
    let _guard = lock.lock().await;
    if cache.is_file() {
        return true;
    }
    prune_repack_cache();
    let target = cache.to_path_buf();
    let staging = target.with_extension("part");
    lanrurugi_core::concurrency::run_blocking(move || {
        let Ok(file) = std::fs::File::create(&staging) else {
            return false;
        };
        let writer = std::io::BufWriter::new(file);
        let built = match &job {
            Repack::Merged {
                archive, blake3, ..
            } => {
                matches!(
                    lanrurugi_scanner::patch::write_merged_zip(archive, blake3.as_deref(), writer),
                    Ok(true)
                )
            }
            Repack::Tankoubon { members, .. } => {
                crate::tankoubon_zip::write_tankoubon_zip(writer, members).is_ok()
            }
        };
        if built && std::fs::rename(&staging, &target).is_ok() {
            true
        } else {
            let _ = std::fs::remove_file(&staging);
            false
        }
    })
    .await
    .unwrap_or(false)
}

/// How long a range request waits for a repackaged file to be built before giving up with a
/// `Retry-After`. Long enough for a few gigabytes read off spinning disks, short enough that a
/// client is not left hanging on a build that died.
const REPACK_WAIT: std::time::Duration = std::time::Duration::from_secs(600);

/// Polls until the repackaged file exists. The build itself is a background task, so this only
/// watches the file system — two requests racing here share one build through `repack_lock`.
pub(crate) async fn wait_repack(cache: &std::path::Path, limit: std::time::Duration) -> bool {
    let deadline = std::time::Instant::now() + limit;
    loop {
        if cache.is_file() {
            return true;
        }
        if std::time::Instant::now() >= deadline {
            return false;
        }
        tokio::time::sleep(std::time::Duration::from_millis(200)).await;
    }
}

/// Answers with the staging file as it grows, so the first byte leaves before the archive is done.
/// The staging file is renamed on completion, which is the signal that nothing more is coming. A
/// build that ends without the finished file ends the body in an error, so the client sees a failed
/// download rather than a truncated or empty file that looks complete.
pub(crate) fn follow_repack(
    cache: std::path::PathBuf,
    job: Repack,
    disposition: String,
    content_type: &'static str,
) -> Response {
    let staging = cache.with_extension("part");
    let build = begin_repack(cache.clone(), job);
    struct Follow {
        staging: std::path::PathBuf,
        target: std::path::PathBuf,
        file: Option<tokio::fs::File>,
        /// Whether `file` is the finished file, so its end is the end of the download.
        finished: bool,
        /// Bytes already handed to the client; the finished file is read from here, so bytes
        /// written between the last read and the rename are not lost.
        pos: u64,
        idle: u32,
        done: bool,
        build: tokio::task::JoinHandle<()>,
    }
    /// 60 s without a byte: the build is not coming.
    const MAX_IDLE: u32 = 600;
    fn give_up(
        mut state: Follow,
        why: &str,
    ) -> Option<(Result<axum::body::Bytes, std::io::Error>, Follow)> {
        tracing::warn!(cache = %state.target.display(), "repackaged download ended early: {why}");
        state.done = true;
        Some((Err(std::io::Error::other(why.to_string())), state))
    }
    async fn open_finished(target: &std::path::Path, pos: u64) -> Option<tokio::fs::File> {
        use tokio::io::AsyncSeekExt;
        let mut file = tokio::fs::File::open(target).await.ok()?;
        file.seek(std::io::SeekFrom::Start(pos)).await.ok()?;
        Some(file)
    }
    let state = Follow {
        staging,
        target: cache,
        file: None,
        finished: false,
        pos: 0,
        idle: 0,
        done: false,
        build,
    };
    let stream = futures_util::stream::unfold(state, |mut state| async move {
        use tokio::io::AsyncReadExt;
        loop {
            if state.done {
                return None;
            }
            if state.file.is_none() {
                // A build that finished before the first look is read from the finished file.
                if let Some(file) = open_finished(&state.target, state.pos).await {
                    state.file = Some(file);
                    state.finished = true;
                } else if let Ok(file) = tokio::fs::File::open(&state.staging).await {
                    state.file = Some(file);
                } else if state.build.is_finished() {
                    // Looked at once more: the build may have finished since the first look.
                    if let Some(file) = open_finished(&state.target, state.pos).await {
                        state.file = Some(file);
                        state.finished = true;
                        continue;
                    }
                    return give_up(state, "the build failed");
                } else {
                    state.idle += 1;
                    if state.idle > MAX_IDLE {
                        return give_up(state, "the build never started");
                    }
                    tokio::time::sleep(std::time::Duration::from_millis(100)).await;
                    continue;
                }
            }
            let mut buffer = vec![0u8; 64 * 1024];
            let read = state
                .file
                .as_mut()
                .expect("opened above")
                .read(&mut buffer)
                .await;
            match read {
                Ok(0) if state.finished => return None,
                Ok(0) => {
                    if let Some(file) = open_finished(&state.target, state.pos).await {
                        state.file = Some(file);
                        state.finished = true;
                        continue;
                    }
                    if state.build.is_finished() {
                        if let Some(file) = open_finished(&state.target, state.pos).await {
                            state.file = Some(file);
                            state.finished = true;
                            continue;
                        }
                        return give_up(state, "the build failed");
                    }
                    state.idle += 1;
                    if state.idle > MAX_IDLE {
                        return give_up(state, "the build stalled");
                    }
                    tokio::time::sleep(std::time::Duration::from_millis(100)).await;
                }
                Ok(read) => {
                    buffer.truncate(read);
                    state.pos += read as u64;
                    state.idle = 0;
                    return Some((Ok(axum::body::Bytes::from(buffer)), state));
                }
                Err(_) => return give_up(state, "reading the build failed"),
            }
        }
    });
    (
        [
            (header::CONTENT_TYPE, content_type.to_string()),
            (header::CONTENT_DISPOSITION, disposition),
            (header::ACCEPT_RANGES, "bytes".to_string()),
        ],
        axum::body::Body::from_stream(stream),
    )
        .into_response()
}

/// Starts the build in the background, for a range request that cannot wait for it. The handle
/// finishes when the build has, whether or not it succeeded.
pub(crate) fn begin_repack(cache: std::path::PathBuf, job: Repack) -> tokio::task::JoinHandle<()> {
    tokio::spawn(async move {
        if !ensure_repack(&cache, job).await {
            tracing::warn!(cache = %cache.display(), "a repackaged download could not be built");
        }
    })
}

/// The answer for a range request that arrived while its file is still being built. Download
/// managers retry on this, which is why it says when.
pub(crate) fn repack_pending() -> Response {
    let mut response = error(
        StatusCode::SERVICE_UNAVAILABLE,
        "download_archive",
        "the archive is being prepared; retry shortly".to_string(),
    );
    response.headers_mut().insert(
        header::RETRY_AFTER,
        axum::http::HeaderValue::from_static("5"),
    );
    response
}

/// The cache file a repackaged download is served from. The fingerprint covers every input, so an
/// edited archive or patch produces a new file instead of a stale body behind a fresh Range.
pub(crate) fn repack_cache_path(tag: &str, key: &str) -> std::path::PathBuf {
    repack_dir().join(format!("{tag}-{key}.zip"))
}

/// Where repackaged downloads are cached: inside the instance's own temp directory, so it is
/// visible to `tempmaxsize` accounting and to the operators who already clean that up.
static REPACK_DIR: std::sync::OnceLock<std::path::PathBuf> = std::sync::OnceLock::new();

fn repack_dir() -> std::path::PathBuf {
    REPACK_DIR.get_or_init(std::env::temp_dir).clone()
}

pub fn set_repack_dir(dir: std::path::PathBuf) {
    let _ = std::fs::create_dir_all(&dir);
    let _ = REPACK_DIR.set(dir);
}

/// Drops cache files nobody has touched for a day, then the oldest ones until the cache fits in
/// its size budget. Called when a build starts, which is the only moment a new file appears and so
/// the only moment the set can grow.
///
/// A repackaged archive can be several gigabytes, so age alone is not enough: a burst of large
/// downloads would hold all of them at once. The budget is deliberately larger than any single
/// `tempmaxsize`-style cache — evicting a file a download manager is resuming from would make the
/// resume start over.
fn prune_repack_cache() {
    const KEEP: std::time::Duration = std::time::Duration::from_secs(24 * 60 * 60);
    const BUDGET: u64 = 4 * 1024 * 1024 * 1024;
    let Ok(entries) = std::fs::read_dir(repack_dir()) else {
        return;
    };
    let mut kept: Vec<(std::time::SystemTime, u64, std::path::PathBuf)> = Vec::new();
    for entry in entries.flatten() {
        let Ok(meta) = entry.metadata() else {
            continue;
        };
        if !meta.is_file() {
            continue;
        }
        let name = entry.file_name();
        let name = name.to_string_lossy();
        if !name.starts_with("merged-") && !name.starts_with("tankoubon-") {
            continue;
        }
        let Ok(modified) = meta.modified() else {
            continue;
        };
        let stale = modified.elapsed().is_ok_and(|age| age > KEEP);
        if stale {
            let _ = std::fs::remove_file(entry.path());
            continue;
        }
        kept.push((modified, meta.len(), entry.path()));
    }
    let mut total: u64 = kept.iter().map(|(_, size, _)| *size).sum();
    if total <= BUDGET {
        return;
    }
    kept.sort_by_key(|(modified, _, _)| *modified);
    for (_, size, path) in kept {
        if total <= BUDGET {
            break;
        }
        if std::fs::remove_file(&path).is_ok() {
            total = total.saturating_sub(size);
        }
    }
}

/// The `Range` header of a download request, when it asks for a single byte span.
/// `If-Range`, so a range request only applies to the file it was started from.
pub(crate) fn if_range(headers: &HeaderMap) -> Option<&str> {
    headers
        .get(header::IF_RANGE)
        .and_then(|value| value.to_str().ok())
}

pub(crate) fn byte_range(headers: &HeaderMap) -> Option<&str> {
    headers.get(header::RANGE).and_then(|v| v.to_str().ok())
}

/// `bytes=start-end`, `bytes=start-` and `bytes=-suffix`, clamped to `total`.
fn parse_byte_range(value: &str, total: u64) -> Option<(u64, u64)> {
    let spec = value.trim().strip_prefix("bytes=")?;
    if spec.contains(',') || total == 0 {
        return None;
    }
    let (start, end) = spec.split_once('-')?;
    match (start.trim(), end.trim()) {
        ("", "") => None,
        // A suffix range asks for the last N bytes.
        ("", suffix) => {
            let suffix: u64 = suffix.parse().ok()?;
            let len = suffix.min(total);
            (len > 0).then(|| (total - len, total - 1))
        }
        (start, "") => {
            let start: u64 = start.parse().ok()?;
            (start < total).then(|| (start, total - 1))
        }
        (start, end) => {
            let start: u64 = start.parse().ok()?;
            let end: u64 = end.parse().ok()?;
            if start > end || start >= total {
                return None;
            }
            Some((start, end.min(total - 1)))
        }
    }
}

/// Streams the PDF rather than reading it into memory: a PDF can be hundreds of megabytes.
async fn inline_pdf(archive: &Archive) -> Response {
    let file = match tokio::fs::File::open(&archive.file).await {
        Ok(f) => f,
        Err(e) => {
            return error(
                StatusCode::INTERNAL_SERVER_ERROR,
                "download_archive",
                e.to_string(),
            )
        }
    };
    let length = file.metadata().await.map(|m| m.len()).ok();
    let disposition = format!(
        "inline; {}",
        disposition_filename(&format!("{}.pdf", archive.name))
    );
    let mut response = (
        [
            (header::CONTENT_TYPE, "application/pdf".to_string()),
            (header::CONTENT_DISPOSITION, disposition),
        ],
        axum::body::Body::from_stream(tokio_util::io::ReaderStream::with_capacity(
            file,
            crate::common::STREAM_CHUNK_SIZE,
        )),
    )
        .into_response();
    if let Some(length) = length {
        response
            .headers_mut()
            .insert(header::CONTENT_LENGTH, length.into());
    }
    response
}

/// Builds a real `Content-Disposition: attachment` header from the archive's own `name` — without
/// this, `/archives/{id}/download`'s opaque ID-keyed URL gives the browser nothing to derive a
/// filename from, so it falls back to a generic name of its own choosing (confirmed live,
/// 2026-08-26: Chrome saved a real download as bare `download.zip`, discarding the actual title
/// entirely). Dual-form per RFC 6266 §5: a plain ASCII `filename="..."` for clients that don't
/// understand the extended form (non-ASCII/reserved characters replaced with `_`, matching
/// `upload.rs::sanitize_filename`'s own fallback convention) *and* `filename*=UTF-8''<percent-
/// encoded>` (RFC 5987) carrying the real title byte-for-byte — every modern browser prefers the
/// `filename*` form when both are present, so a title like this nHentai archive's own Japanese
/// name still round-trips correctly instead of being discarded down to the ASCII fallback.
/// The `filename`/`filename*` pair both of this module's `Content-Disposition` builders need —
/// ASCII fallback first, then the RFC 5987 extended form carrying the real name, after
/// [`lanrurugi_core::filename::safe_filename`].
pub(crate) fn disposition_filename(name: &str) -> String {
    use percent_encoding::{utf8_percent_encode, AsciiSet, CONTROLS};

    let name = lanrurugi_core::filename::safe_filename(name);
    let name = name.as_str();

    // RFC 5987's own `attr-char` grammar excludes everything not explicitly listed as safe —
    // simplest to encode via its complement (this set) rather than enumerate the safe list.
    const RFC5987_UNSAFE: &AsciiSet = &CONTROLS
        .add(b' ')
        .add(b'"')
        .add(b'%')
        .add(b'\'')
        .add(b'(')
        .add(b')')
        .add(b'*')
        .add(b',')
        .add(b'/')
        .add(b':')
        .add(b';')
        .add(b'<')
        .add(b'=')
        .add(b'>')
        .add(b'?')
        .add(b'[')
        .add(b'\\')
        .add(b']')
        .add(b'{')
        .add(b'}');

    let ascii_fallback: String = name
        .chars()
        .map(|c| {
            if c.is_ascii() && c != '"' && c != '\\' {
                c
            } else {
                '_'
            }
        })
        .collect();
    let encoded = utf8_percent_encode(name, RFC5987_UNSAFE);
    format!("filename=\"{ascii_fallback}\"; filename*=UTF-8''{encoded}")
}

fn content_disposition_for(archive: &Archive) -> String {
    let extension = std::path::Path::new(&archive.file)
        .extension()
        .and_then(|e| e.to_str())
        .unwrap_or("zip");
    let real_name = format!("{}.{extension}", download_filename_stem(archive));
    format!("attachment; {}", disposition_filename(&real_name))
}

/// The stem a downloaded file gets. 020 keeps the original filename in `name` and the cleaned
/// title in `title`, and the title is what the user sees — so the download is named after the
/// title, with the filename as the fallback for a record that never got one. `disposition_filename`
/// makes it saveable.
fn download_filename_stem(archive: &Archive) -> String {
    if archive.title.trim().is_empty() {
        archive.name.clone()
    } else {
        archive.title.clone()
    }
}

/// Canonical extension for a served image `Content-Type`, or `None` for anything this module can't
/// name (in which case the entry's own name is kept verbatim).
fn canonical_extension(content_type: &str) -> Option<&'static str> {
    match content_type {
        "image/jpeg" => Some("jpg"),
        "image/png" => Some("png"),
        "image/webp" => Some("webp"),
        "image/jxl" => Some("jxl"),
        "image/gif" => Some("gif"),
        "image/avif" => Some("avif"),
        "image/bmp" => Some("bmp"),
        "image/svg+xml" => Some("svg"),
        _ => None,
    }
}

/// Extensions that already describe `content_type` — a name ending in one of these is served
/// unmodified, every other extension is rewritten to [`canonical_extension`].
fn extensions_for_content_type(content_type: &str) -> &'static [&'static str] {
    match content_type {
        "image/jpeg" => &["jpg", "jpeg", "jpe", "jfif"],
        "image/png" => &["png"],
        "image/webp" => &["webp"],
        "image/jxl" => &["jxl"],
        "image/gif" => &["gif"],
        "image/avif" => &["avif"],
        "image/bmp" => &["bmp", "dib"],
        "image/svg+xml" => &["svg"],
        _ => &[],
    }
}

/// The name a browser should suggest when saving a single reader page. Without a
/// `Content-Disposition` the browser derives it from the URL's own last segment, which is the
/// literal word `page` for every page of every archive — so a page opened in its own tab saved as
/// `page.jpg` no matter what the entry inside the archive is actually called.
///
/// The entry's basename is reused as-is while it still describes the served bytes; a page
/// re-encoded through the format chain (`jxl`/`webp`) gets that format's extension instead, so the
/// saved file opens in an image viewer rather than lying about being a JPEG (the reader itself is
/// told about the swap separately, via the `x-lrr-resized` header).
fn served_page_filename(entry_path: &str, content_type: &str) -> String {
    let basename = entry_path
        .rsplit(['/', '\\'])
        .next()
        .unwrap_or(entry_path)
        .trim();
    let basename = if basename.is_empty() {
        "page"
    } else {
        basename
    };
    let Some(canonical) = canonical_extension(content_type) else {
        return basename.to_string();
    };
    let path = std::path::Path::new(basename);
    let Some(extension) = path.extension().and_then(|e| e.to_str()) else {
        return format!("{basename}.{canonical}");
    };
    if extensions_for_content_type(content_type)
        .iter()
        .any(|known| extension.eq_ignore_ascii_case(known))
    {
        return basename.to_string();
    }
    let stem = path
        .file_stem()
        .and_then(|s| s.to_str())
        .unwrap_or(basename);
    format!("{stem}.{canonical}")
}

fn page_disposition_for(entry_path: &str, content_type: &str) -> String {
    format!(
        "inline; {}",
        disposition_filename(&served_page_filename(entry_path, content_type))
    )
}

/// `Content-Disposition` for a served thumbnail: `<archive name>_t<edge>.<ext>` for a cover,
/// `<archive name>_<page>_t<edge>.<ext>` for a per-page one, where `<edge>` is the fixed edge every
/// thumbnail is resized to ([`lanrurugi_scanner::thumbnail::THUMBNAIL_HEIGHT`], the other edge
/// following the source's aspect ratio). A thumbnail opened in its own tab would otherwise save as
/// the generic `thumbnail.jpg`, since its URL carries only the opaque ID.
pub(crate) fn thumbnail_disposition_for(
    name: &str,
    page: Option<u32>,
    content_type: &str,
) -> String {
    let extension = canonical_extension(content_type).unwrap_or("png");
    let edge = lanrurugi_scanner::thumbnail::THUMBNAIL_HEIGHT;
    let stem = match page {
        Some(page) => format!("{name}_{page}_t{edge}"),
        None => format!("{name}_t{edge}"),
    };
    format!(
        "inline; {}",
        disposition_filename(&format!("{stem}.{extension}"))
    )
}

/// The header value for one of this module's `Content-Disposition` strings — see
/// [`disposition_filename`] for why these are always valid header values in the first place.
pub(crate) fn disposition_header(disposition: &str) -> header::HeaderValue {
    header::HeaderValue::from_str(disposition).unwrap_or(header::HeaderValue::from_static("inline"))
}

/// `Content-Disposition: inline` for an arbitrary served filename — the shared tail every per-image
/// naming rule in this API ends in (see [`page_disposition_for`] and [`thumbnail_disposition_for`],
/// plus the composited translation page in `crate::translation`).
pub(crate) fn inline_disposition_for(filename: &str) -> header::HeaderValue {
    disposition_header(&format!("inline; {}", disposition_filename(filename)))
}

/// `Content-Disposition: attachment` for an arbitrary filename, in the same dual ASCII/RFC 5987
/// form [`content_disposition_for`] uses. A hand-built `format!("attachment; filename=\"{name}\"")`
/// is an *invalid* header value the moment the name contains a non-ASCII character, which for any
/// filename-derived name in this library is the common case rather than the edge — the response
/// then fails to build at all.
pub(crate) fn attachment_header(filename: &str) -> header::HeaderValue {
    disposition_header(&format!("attachment; {}", disposition_filename(filename)))
}

/// `DELETE /archives/{id}/patch` — deletes the sidecar `.patch.zip` (if any) and clears the
/// archive's `has_patch` flag. Lets the user undo a patch — e.g. to replace it with pages from a
/// different source after re-running the comparison flow — without touching the archive itself.
async fn delete_patch(
    State(state): State<AppState>,
    Path(id): Path<lanrurugi_core::ids::ArchiveId>,
    auth: Option<axum::extract::Extension<crate::auth_context::AuthContext>>,
) -> Response {
    let archive = match state.repos.archives.get(&id).await {
        Ok(Some(a)) => a,
        Ok(None) => return not_found("delete_patch", format!("{id} not found.")),
        Err(e) => {
            return error(
                StatusCode::INTERNAL_SERVER_ERROR,
                "delete_patch",
                e.to_string(),
            )
        }
    };
    let patch_target = lanrurugi_storage::activity::ActivityTarget {
        id: Some(id.to_string()),
        label: Some(archive.name.clone()),
        kind: Some("archive".to_string()),
    };
    let patch_path = lanrurugi_scanner::patch::patch_path_for(std::path::Path::new(&archive.file));
    if patch_path.exists()
        && let Err(e) = tokio::fs::remove_file(&patch_path).await
        && e.kind() != std::io::ErrorKind::NotFound
    {
        // A real attempted patch-file deletion that failed (the target existed, the
        // disk operation itself errored) — worth recording.
        crate::activity::record_manual(
            &state,
            auth.as_ref().map(|e| &e.0),
            lanrurugi_storage::activity::action_types::ARCHIVE_PATCH_DELETE,
            patch_target,
            lanrurugi_storage::activity::Outcome::Failure {
                reason: e.to_string(),
            },
            None,
            None,
        )
        .await;
        return error(
            StatusCode::INTERNAL_SERVER_ERROR,
            "delete_patch",
            e.to_string(),
        );
    }
    if archive.has_patch
        && let Err(e) = state
            .lifecycle
            .update_archive(&archive.id, |a| a.has_patch = false)
            .await
    {
        // Patch file removal already succeeded above; only the DB flag write failed — still
        // a genuine attempted-and-failed operation.
        crate::activity::record_manual(
            &state,
            auth.as_ref().map(|e| &e.0),
            lanrurugi_storage::activity::action_types::ARCHIVE_PATCH_DELETE,
            patch_target,
            lanrurugi_storage::activity::Outcome::Failure {
                reason: e.to_string(),
            },
            None,
            None,
        )
        .await;
        return error(
            StatusCode::INTERNAL_SERVER_ERROR,
            "delete_patch",
            e.to_string(),
        );
    }

    clear_page_thumbnails(&state, id.as_str()).await;
    // Nothing the record remembers about the patch is true any more — a later patch starts from a
    // fresh provenance list instead of inheriting the deleted one's sources.
    crate::patch_provenance::forget(&state, id.as_str()).await;
    crate::activity::record_manual(
        &state,
        auth.as_ref().map(|e| &e.0),
        lanrurugi_storage::activity::action_types::ARCHIVE_PATCH_DELETE,
        patch_target,
        lanrurugi_storage::activity::Outcome::Success,
        None,
        None,
    )
    .await;

    axum::Json(json!({ "operation": "delete_patch", "success": 1 })).into_response()
}

/// Cover thumbnail path, matching legacy `extract_thumbnail`'s sharding: `<thumb_dir>/<id[0:2]>/<id>.<ext>`.
/// Probes both thumbnail formats (`ThumbFormat::ALL`) since a library-wide format switch's regen
/// job may still be in flight.
///
/// A cache miss (e.g. `thumb_dir` was never mounted, or its contents were lost/corrupted — a
/// real, previously-silent failure mode: the archive itself is fine, only its thumbnail is
/// missing) triggers on-demand regeneration from the source archive file rather than serving
/// [`PLACEHOLDER_THUMBNAIL`] forever. Bounded via [`AppState::thumbnail_singleflight`] (see
/// `lanrurugi_core::singleflight`'s own doc comment) since a page like the homepage requests
/// dozens of *different* covers in one load — both same-ID dedup (two browser tabs, a retry,
/// several cards referencing the same cover) and a total-concurrency cap (so a wiped thumb
/// directory can't turn one page load into an unbounded burst of heavy decode/decompress work)
/// matter here.
///
/// If generation itself fails (source archive also missing/corrupted, decode error, ...), this
/// still degrades to the placeholder rather than an error response — matches the original
/// steady-state contract (never 500s), it just no longer *masks a fixable problem* the way an
/// unconditional placeholder-on-miss did.
#[derive(Debug, Deserialize)]
pub struct GetThumbnailParams {
    /// `0`/absent selects the cover thumbnail (`<thumb_dir>/<shard>/<id>.<ext>`); `N > 0` selects
    /// a per-page thumbnail (`<thumb_dir>/<shard>/<id>/<N>.<ext>`) — matches legacy's real
    /// `serve_thumbnail` (`Model::Archive.pm`: `$is_first_page = $page == 0`), which the reader's
    /// archive-overview page grid (`ArchiveOverviewOverlay.tsx`) relies on to show a distinct
    /// thumbnail per page rather than the cover repeated for every page.
    page: Option<u32>,
    /// Optional explicit capability override (`jxl`/`webp`/`source`), same contract as the reader
    /// page endpoint. Normally absent, in which case the capability cookie/header is used.
    #[serde(default)]
    format: Option<String>,
    /// The cover version a search result reported (`cover_version`). A URL that names its version
    /// can never show other bytes, so the browser may keep the cover for good. Not `v`: the reader
    /// overview already busts its own cover with a per-session `?v=<counter>`, which repeats.
    #[serde(default)]
    cv: Option<String>,
}

/// Stamps the library-format cover file as written now. [`cover_version`] reads that file's time,
/// so stamping it after every other format is written keeps a new version from being published
/// while one of them still shows the old cover.
pub(crate) async fn mark_cover_written(path: &std::path::Path) {
    let path = path.to_path_buf();
    let stamped = tokio::task::spawn_blocking(move || {
        std::fs::File::options()
            .write(true)
            .open(&path)?
            .set_modified(std::time::SystemTime::now())
    })
    .await;
    if let Ok(Err(e)) = stamped {
        tracing::warn!(error = %e, "could not stamp the new cover's time");
    }
}

/// Removes a cover file that no longer shows the current cover; a missing one is fine.
pub(crate) async fn remove_stale_cover(path: &std::path::Path) {
    if let Err(e) = tokio::fs::remove_file(path).await
        && e.kind() != std::io::ErrorKind::NotFound
    {
        tracing::warn!(path = %path.display(), error = %e, "could not remove a stale cover");
    }
}

/// `Cache-Control` for a cover requested by version: a new cover is a new URL.
pub(crate) const THUMB_CACHE_VERSIONED: &str = "private, max-age=31536000, immutable";

/// The library's thumbnail format and quality, remembered for a few seconds: every cover request
/// and every search card needs them, and reading them is an `HGETALL` of the whole `LRR_CONFIG`.
pub(crate) async fn thumb_settings(
    state: &AppState,
) -> lanrurugi_scanner::thumbnail::ThumbSettings {
    use std::sync::Mutex;
    use std::time::{Duration, Instant};
    static CACHE: Mutex<Option<(Instant, lanrurugi_scanner::thumbnail::ThumbSettings)>> =
        Mutex::new(None);
    const TTL: Duration = Duration::from_secs(5);
    if let Some((at, settings)) = *CACHE.lock().unwrap_or_else(|e| e.into_inner())
        && at.elapsed() < TTL
    {
        return settings;
    }
    let settings = match state.redis.config.get().await {
        Ok(mut conn) => lanrurugi_scanner::thumbnail::read_settings(&mut conn).await,
        Err(_) => lanrurugi_scanner::thumbnail::ThumbSettings {
            format: lanrurugi_scanner::thumbnail::ThumbFormat::Webp,
            quality: 85,
        },
    };
    *CACHE.lock().unwrap_or_else(|e| e.into_inner()) = Some((Instant::now(), settings));
    settings
}

/// A token that changes whenever the cover of `id` (an archive or a `TANK_` id) does: which format
/// is on disk and when it was written, preferring the library's own format. Writing a cover —
/// setting another page, a regeneration, a format switch — always writes a new file. `None` while
/// there is no cover file yet; the card then asks without a version, as before. Sent as `?cv=`.
pub(crate) async fn cover_version(
    state: &AppState,
    id: &str,
    preferred: lanrurugi_scanner::thumbnail::ThumbFormat,
) -> Option<String> {
    use lanrurugi_scanner::thumbnail::ThumbFormat;
    let formats =
        std::iter::once(preferred).chain(ThumbFormat::ALL.into_iter().filter(|f| *f != preferred));
    for format in formats {
        let path = if crate::tankoubons::is_valid_tankoubon_id(id) {
            crate::tankoubons::tankoubon_cover_path(state, id, format)
        } else {
            match thumbnail_disk_path(state, id, 0, format) {
                Some(path) => path,
                None => return None,
            }
        };
        if let Ok(meta) = tokio::fs::metadata(&path).await {
            let written = meta
                .modified()
                .ok()?
                .duration_since(std::time::UNIX_EPOCH)
                .ok()?
                .as_millis();
            return Some(format!("{}{written:x}", format.extension()));
        }
    }
    None
}

/// The response for one cover or page thumbnail: a validator hashed from the payload (so a
/// revalidation is a bodyless 304), `cache_control`, and — on a full response — a download name.
pub(crate) fn thumbnail_http_response(
    request: &HeaderMap,
    content_type: &'static str,
    bytes: bytes::Bytes,
    cache_control: &'static str,
    disposition: impl FnOnce() -> header::HeaderValue,
) -> Response {
    let etag = thumbnail_etag(&bytes);
    let unchanged = request
        .get(header::IF_NONE_MATCH)
        .and_then(|value| value.to_str().ok())
        .is_some_and(|value| {
            value
                .split(',')
                .any(|candidate| candidate.trim().trim_start_matches("W/") == etag)
        });
    let mut response = if unchanged {
        StatusCode::NOT_MODIFIED.into_response()
    } else {
        (
            [(
                header::CONTENT_TYPE,
                header::HeaderValue::from_static(content_type),
            )],
            bytes,
        )
            .into_response()
    };
    let headers = response.headers_mut();
    headers.insert(
        header::CACHE_CONTROL,
        header::HeaderValue::from_static(cache_control),
    );
    headers.insert(
        header::ETAG,
        header::HeaderValue::from_str(&etag).expect("etag is ASCII"),
    );
    if !unchanged {
        headers.insert(header::CONTENT_DISPOSITION, disposition());
    }
    response
}

pub(crate) async fn get_archive_thumbnail(
    State(state): State<AppState>,
    auth: Option<axum::extract::Extension<crate::auth_context::AuthContext>>,
    Path(id): Path<lanrurugi_core::ids::ArchiveId>,
    Query(params): Query<GetThumbnailParams>,
    headers: HeaderMap,
) -> Response {
    // Archive IDs are always a 40-char lowercase-hex SHA-1 digest (`lanrurugi_storage::id`) —
    // enforcing that shape here, before `id` ever reaches a path-join, closes a path-traversal
    // hole: without it, an `id` containing `/` or `..` (e.g. `../../../../etc/passwd`) would let
    // a caller read arbitrary `.jpg`/`.webp` files elsewhere on the host.
    if !is_valid_archive_id(id.as_str()) {
        return not_found("serve_thumbnail", "No archive ID specified.");
    }
    // The same resource-level guest check every other per-archive read uses. Without this, an
    // out-of-scope archive's cover/per-page thumbnail (whose URL is exposed by the admin-only
    // bookmarks page and can be persisted in browser/image caches) remains reachable by a guest.
    if read_denied(&state, auth.as_deref(), &id).await {
        return not_found("serve_thumbnail", format!("{id} does not exist."));
    }
    let page = params.page.unwrap_or(0);
    let client_support = ClientImageSupport::from_request(&headers, params.format.as_deref());
    // A short `max-age` on top of the validator: the same URL can serve JXL to one browser and
    // WebP/JPEG to another, so it must not be pinned for long after the administrator switches the
    // library-wide thumbnail format — a minute of staleness is the compromise, and it is what makes
    // a page of ~160 tiles re-render from cache instead of re-validating every one of them on each
    // refresh (measured: the server answers a 304 in ~5 ms, but 160 of them still queue behind six
    // connections per host, which is why the same cards kept appearing to lag behind).
    let thumb_cache: &'static str = if params.cv.is_some() {
        THUMB_CACHE_VERSIONED
    } else {
        "private, max-age=60, must-revalidate"
    };
    // Naming a saved thumbnail needs the archive's own title — the URL carries only the opaque ID,
    // so a direct navigation would save as `thumbnail.jpg`. Best-effort: an orphaned thumbnail
    // whose archive row is already gone still serves, just named after its ID.
    let archive_name = match state.repos.archives.name(&id).await {
        Ok(Some(name)) => name,
        _ => id.to_string(),
    };
    let page_param = params.page.filter(|page| *page > 0);
    // Every path that produces a thumbnail — disk read, on-demand regeneration, the fallback
    // placeholder — funnels through here, so the payload-hashed validator stays correct without
    // threading file metadata through each of them.
    let thumbnail_response = |content_type: &'static str, bytes: bytes::Bytes| {
        thumbnail_http_response(&headers, content_type, bytes, thumb_cache, || {
            disposition_header(&thumbnail_disposition_for(
                &archive_name,
                page_param,
                content_type,
            ))
        })
    };
    let thumb_settings = thumb_settings(&state).await;
    let desired_format = desired_thumbnail_format(client_support, thumb_settings.format);
    if let Some((content_type, bytes)) =
        read_thumbnail_format(&state, id.as_str(), page, desired_format).await
    {
        return thumbnail_response(content_type, bytes);
    }
    if let Some((content_type, bytes)) = regenerate_thumbnail_on_demand(
        &state,
        id.as_str(),
        page,
        desired_format,
        thumb_settings.quality,
    )
    .await
    {
        return thumbnail_response(content_type, bytes);
    }
    // Generation failed or the desired format could not be produced; fall back to whatever other
    // format already exists rather than forcing a 500/placeholder.
    if let Some((content_type, bytes)) =
        read_thumbnail_from_disk(&state, id.as_str(), page, client_support).await
    {
        return thumbnail_response(content_type, bytes);
    }
    thumbnail_response(
        "image/png",
        bytes::Bytes::from_static(PLACEHOLDER_THUMBNAIL),
    )
}

/// The bytes a share serves for an archive's cover, without an HTTP request in front of it.
///
/// The share protocol cannot negotiate formats (it has no `Accept` header), so the only sensible
/// default is the format the library already stores — WebP — exactly as the old headerless path
/// did. Asking for a "source" capability instead made every share browse regenerate a JPEG per
/// cover on the sharing side.
/// Whether these bytes are the "no thumbnail" placeholder rather than a real cover. Callers that
/// derive data from the *image* (the duplicate detector's perceptual hash) must treat the
/// placeholder as "no cover available": it is one fixed PNG, so every archive that fell back to it
/// would otherwise hash identically and look like a 100% visual match.
/// The archive's cover thumbnail as already stored, in any format; never generates one. For work
/// over the whole library (the duplicate scan) that must not decode thousands of archive pages.
/// Takes the thumbnail directory alone, so a `job-worker` child can call it too. Also returns the
/// file's stamp ([`stored_cover_stamp_in`]), so a cache built from these bytes can tell later
/// whether the cover changed.
pub(crate) async fn stored_cover_with_stamp_in(
    thumb_dir: &std::path::Path,
    id: &str,
) -> Option<(bytes::Bytes, String)> {
    for path in cover_paths_in(thumb_dir, id) {
        if let Ok(contents) = tokio::fs::read(&path).await {
            let stamp = tokio::fs::metadata(&path)
                .await
                .ok()
                .map(|m| file_stamp(&m))?;
            return Some((bytes::Bytes::from(contents), stamp));
        }
    }
    None
}

/// The stored cover's length and mtime as one string, from the same file
/// [`stored_cover_with_stamp_in`] would read; `None` without one. Blocking.
pub(crate) fn stored_cover_stamp_in(thumb_dir: &std::path::Path, id: &str) -> Option<String> {
    cover_paths_in(thumb_dir, id)
        .into_iter()
        .find_map(|path| std::fs::metadata(path).ok())
        .map(|m| file_stamp(&m))
}

fn cover_paths_in(thumb_dir: &std::path::Path, id: &str) -> Vec<std::path::PathBuf> {
    use lanrurugi_scanner::thumbnail::ThumbFormat;
    [ThumbFormat::Webp, ThumbFormat::Jpeg, ThumbFormat::Jxl]
        .into_iter()
        .filter_map(|format| thumbnail_path_in(thumb_dir, id, 0, format))
        .collect()
}

fn file_stamp(meta: &std::fs::Metadata) -> String {
    let mtime = meta
        .modified()
        .ok()
        .and_then(|t| t.duration_since(std::time::UNIX_EPOCH).ok())
        .map_or(0, |d| d.as_nanos());
    format!("{}-{mtime}", meta.len())
}

pub(crate) fn is_placeholder_thumbnail(bytes: &[u8]) -> bool {
    bytes == PLACEHOLDER_THUMBNAIL
}

pub(crate) async fn share_thumbnail(
    state: &AppState,
    id: &lanrurugi_core::ids::ArchiveId,
    page: u32,
) -> Option<(&'static str, Vec<u8>)> {
    if !is_valid_archive_id(id.as_str()) {
        return None;
    }
    let client_support = ClientImageSupport::webp();
    let mut conn = state.redis.config.get().await.ok()?;
    let thumb_settings = lanrurugi_scanner::thumbnail::read_settings(&mut conn).await;
    let desired_format = desired_thumbnail_format(client_support, thumb_settings.format);
    if let Some((content_type, bytes)) =
        read_thumbnail_format(state, id.as_str(), page, desired_format).await
    {
        return Some((content_type, bytes.to_vec()));
    }
    if let Some((content_type, bytes)) = regenerate_thumbnail_on_demand(
        state,
        id.as_str(),
        page,
        desired_format,
        thumb_settings.quality,
    )
    .await
    {
        return Some((content_type, bytes.to_vec()));
    }
    if let Some((content_type, bytes)) =
        read_thumbnail_from_disk(state, id.as_str(), page, client_support).await
    {
        return Some((content_type, bytes.to_vec()));
    }
    Some(("image/png", PLACEHOLDER_THUMBNAIL.to_vec()))
}

/// A strong validator for one thumbnail payload, quoted per RFC 9110. Truncated to 16 hex digits:
/// this is a cache key for a user's own screen, not a security boundary, and the whole point is
/// cheap revalidation on every navigation.
fn thumbnail_etag(bytes: &[u8]) -> String {
    let hash = blake3::hash(bytes);
    let hex = hash.to_hex();
    format!("\"{}\"", &hex.as_str()[..16])
}

/// The on-disk path of a thumbnail, or `None` when `id` cannot name a stored archive.
///
/// `ArchiveId` is a transparent `String` newtype that validates nothing, and callers pass ids
/// straight from a URL path segment — so without the `is_valid_archive_id` check this would join
/// `..`/absolute segments into `thumb_dir` and `&id[0..2]` would panic on a short or
/// non-char-boundary string.
/// Drops an archive's cached per-page thumbnails (the cover is kept). Needed whenever its merged
/// page list changes — a patch added or removed shifts every later page index.
pub(crate) async fn clear_page_thumbnails(state: &AppState, id: &str) {
    if !is_valid_archive_id(id) {
        return;
    }
    let pages_dir = state.library.thumb_dir.join(&id[0..2]).join(id);
    if let Err(e) = tokio::fs::remove_dir_all(&pages_dir).await
        && e.kind() != std::io::ErrorKind::NotFound
    {
        tracing::warn!(%id, error = %e, "could not clear page thumbnails");
    }
}

fn thumbnail_disk_path(
    state: &AppState,
    id: &str,
    page: u32,
    format: lanrurugi_scanner::thumbnail::ThumbFormat,
) -> Option<std::path::PathBuf> {
    thumbnail_path_in(&state.library.thumb_dir, id, page, format)
}

/// Where a thumbnail lives under `thumb_dir`: page 0 is the cover.
fn thumbnail_path_in(
    thumb_dir: &std::path::Path,
    id: &str,
    page: u32,
    format: lanrurugi_scanner::thumbnail::ThumbFormat,
) -> Option<std::path::PathBuf> {
    if !is_valid_archive_id(id) {
        return None;
    }
    let shard = &id[0..2];
    Some(if page == 0 {
        thumb_dir
            .join(shard)
            .join(format!("{id}.{}", format.extension()))
    } else {
        thumb_dir
            .join(shard)
            .join(id)
            .join(format!("{page}.{}", format.extension()))
    })
}

async fn read_thumbnail_format(
    state: &AppState,
    id: &str,
    page: u32,
    format: lanrurugi_scanner::thumbnail::ThumbFormat,
) -> Option<(&'static str, bytes::Bytes)> {
    let path = thumbnail_disk_path(state, id, page, format)?;
    if let Ok(contents) = tokio::fs::read(&path).await {
        return Some((format.content_type(), bytes::Bytes::from(contents)));
    }
    None
}

/// The format a client should actually receive for the currently configured thumbnail mode.
/// Unlike [`thumbnail_formats_for`] (a fallback probe order), this honours an explicit JPEG/WebP
/// selection and only substitutes formats when the client cannot decode the configured one.
pub(crate) fn desired_thumbnail_format(
    support: ClientImageSupport,
    configured: lanrurugi_scanner::thumbnail::ThumbFormat,
) -> lanrurugi_scanner::thumbnail::ThumbFormat {
    use lanrurugi_scanner::thumbnail::ThumbFormat;
    match configured {
        ThumbFormat::Jxl if support.jxl => ThumbFormat::Jxl,
        ThumbFormat::Jxl if support.webp => ThumbFormat::Webp,
        ThumbFormat::Webp if support.webp => ThumbFormat::Webp,
        ThumbFormat::Webp if support.jxl => ThumbFormat::Jxl,
        ThumbFormat::Jpeg => ThumbFormat::Jpeg,
        _ => ThumbFormat::Jpeg,
    }
}

async fn read_thumbnail_from_disk(
    state: &AppState,
    id: &str,
    page: u32,
    support: ClientImageSupport,
) -> Option<(&'static str, bytes::Bytes)> {
    for format in thumbnail_formats_for(support) {
        let Some(path) = thumbnail_disk_path(state, id, page, format) else {
            continue;
        };
        if let Ok(contents) = tokio::fs::read(&path).await {
            return Some((format.content_type(), bytes::Bytes::from(contents)));
        }
    }
    None
}

/// Preferred probe order for the client's advertised capabilities. JXL is only offered when the
/// browser says it can decode it; otherwise the existing WebP/JPEG files are used (and generated
/// on demand if an admin switched the stored format to JXL).
pub(crate) fn thumbnail_formats_for(
    support: ClientImageSupport,
) -> Vec<lanrurugi_scanner::thumbnail::ThumbFormat> {
    use lanrurugi_scanner::thumbnail::ThumbFormat;
    if support.jxl {
        vec![ThumbFormat::Jxl, ThumbFormat::Webp, ThumbFormat::Jpeg]
    } else if support.webp {
        vec![ThumbFormat::Webp, ThumbFormat::Jpeg]
    } else {
        vec![ThumbFormat::Jpeg]
    }
}

/// Generates a missing cover or per-page thumbnail on the spot and returns it, or `None` if
/// generation isn't possible (unknown ID, missing/corrupt source archive, decode failure) — the
/// caller falls back to the placeholder in that case. `page == 0` selects the cover (generated
/// from the archive's own page 1); `page > 0` selects that page directly. See
/// [`get_archive_thumbnail`]'s doc comment for the singleflight/concurrency-cap rationale — keyed
/// by `"{id}:{page}"` so a cover regen and a per-page regen for the same archive don't collide on
/// the same singleflight slot.
///
/// A failure is recorded in [`crate::thumbnail_failures`] *before* the next page load can ask
/// again, and a previously recorded one short-circuits the whole attempt: a file whose bytes can
/// never produce a thumbnail used to be re-parsed on every request that listed it.
async fn regenerate_thumbnail_on_demand(
    state: &AppState,
    id: &str,
    page: u32,
    format: lanrurugi_scanner::thumbnail::ThumbFormat,
    quality: u8,
) -> Option<(&'static str, bytes::Bytes)> {
    let archive = state
        .repos
        .archives
        .get(&lanrurugi_core::ids::ArchiveId(id.to_string()))
        .await
        .ok()
        .flatten()?;
    let file = std::path::PathBuf::from(&archive.file);
    if let Some(block) = crate::thumbnail_failures::blocked(state, id, page, &file).await {
        tracing::debug!(id = %id, page, reason = %block.reason, "skipping thumbnail generation");
        // The remembered failure was the page's own bytes failing to decode: answer with the
        // corrupted-page placeholder rather than the generic one, so the grid says why. A cover
        // (`page == 0`) is the whole archive's problem, not one page's, and keeps the generic one.
        if block.damaged && page > 0 {
            return Some((
                "image/svg+xml",
                bytes::Bytes::from_static(CORRUPTED_PAGE_PLACEHOLDER),
            ));
        }
        return None;
    }

    state
        .thumbnail_singleflight
        .run(
            format!("{id}:{page}:{}:{quality}", format.extension()),
            {
                let state = state.clone();
                let id = id.to_string();
                move || async move {
                    let output = thumbnail_disk_path(&state, &id, page, format)?;
                    let source_page = if page == 0 { 1 } else { page as usize };
                    let result = lanrurugi_scanner::thumbnail::generate(
                        file.clone(),
                        source_page,
                        output,
                        format,
                        quality,
                    )
                    .await;
                    match result {
                        Ok(_) => read_thumbnail_format(&state, &id, page, format).await,
                        Err(e) => {
                            tracing::warn!(id = %id, page, error = %e, "on-demand thumbnail generation failed");
                            let damaged = matches!(&e, lanrurugi_scanner::thumbnail::ThumbnailError::Decode(_));
                            crate::thumbnail_failures::note_failure(&state, &id, page, &file, &e)
                                .await;
                            if damaged && page > 0 {
                                // One page's bytes are unreadable: remember which page (by entry
                                // name, like every other corrupted-page record) so the full-size
                                // read and the bulk scan-free paths agree with this grid.
                                if let Some(entry) =
                                    page_entry_name(&file, source_page).await
                                {
                                    mark_page_corrupted(&state, &id, &entry).await;
                                }
                                return Some((
                                    "image/svg+xml",
                                    bytes::Bytes::from_static(CORRUPTED_PAGE_PLACEHOLDER),
                                ));
                            }
                            None
                        }
                    }
                }
            },
        )
        .await
}

/// The entry name of one page (`1`-based) in an archive file, for the records that key on names
/// rather than indexes. `None` when the container cannot list its entries at all.
async fn page_entry_name(file: &std::path::Path, page: usize) -> Option<String> {
    let path = file.to_path_buf();
    let (pages, _) = lanrurugi_core::concurrency::run_blocking(move || {
        let originals = lanrurugi_scanner::archive_format::list_pages(&path)?;
        Ok::<_, lanrurugi_scanner::archive_format::ArchiveFormatError>(
            lanrurugi_scanner::patch::effective_pages_checked(&path, &originals, None),
        )
    })
    .await
    .ok()?
    .ok()?;
    match pages.get(page.checked_sub(1)?)? {
        lanrurugi_scanner::patch::EffectivePage::Original(name) => Some(name.clone()),
        lanrurugi_scanner::patch::EffectivePage::Patched(name) => Some(patch_entry_key(name)),
    }
}

#[derive(Debug, Deserialize)]
pub struct UpdateThumbnailParams {
    page: Option<u32>,
}

/// Sets the archive's cover thumbnail to a given page (legacy: `Model::Archive::update_thumbnail`,
/// backed by `Utils::Archive::extract_thumbnail($thumbdir, $id, $page, 1, 1)` — the reader
/// overview overlay's "set as thumbnail" hover icon on the page grid, `reader.js`'s
/// `.set-thumbnail` click handler, calls this). `page` defaults to `1` (legacy: `$page = 1 unless
/// $page`). Only overwrites `thumbhash` when `generate` actually returns one — matches legacy's
/// own behavior, which only ever hashes on `set_cover`, so setting a non-cover page as thumbnail
/// still refreshes `thumbhash` (unlike the cover-page-only condition inside `generate` itself,
/// legacy's `extract_thumbnail` hashes on *any* `set_cover=1` call regardless of which page was
/// picked — `generate`'s narrower `page == 1` condition is a deliberate divergence documented on
/// its own doc comment for duplicate-detection purposes, so a non-cover "set as thumbnail" here
/// intentionally leaves the existing `thumbhash` untouched rather than hashing the wrong page).
async fn update_thumbnail(
    State(state): State<AppState>,
    Path(id): Path<lanrurugi_core::ids::ArchiveId>,
    Query(params): Query<UpdateThumbnailParams>,
) -> Response {
    if !is_valid_archive_id(&id) {
        return not_found("update_thumbnail", "No archive ID specified.");
    }
    let page = params.page.unwrap_or(1);
    let archive = match state.repos.archives.get(&id).await {
        Ok(Some(a)) => a,
        Ok(None) => return not_found("update_thumbnail", format!("{id} does not exist.")),
        Err(e) => {
            return error(
                StatusCode::INTERNAL_SERVER_ERROR,
                "update_thumbnail",
                e.to_string(),
            )
        }
    };
    let thumb_settings = match state.redis.config.get().await {
        Ok(mut conn) => lanrurugi_scanner::thumbnail::read_settings(&mut conn).await,
        Err(e) => {
            return error(
                StatusCode::INTERNAL_SERVER_ERROR,
                "update_thumbnail",
                e.to_string(),
            )
        }
    };
    let shard = &id[0..2];
    let output = state
        .library
        .thumb_dir
        .join(shard)
        .join(format!("{id}.{}", thumb_settings.format.extension()));
    // "Set as cover" is the user saying this page *can* produce a thumbnail, so a remembered
    // failure for it (including a permanent one, which retrying alone would never clear) must not
    // keep short-circuiting the next read. The written file is the *cover* whatever source page was
    // chosen, so the cover's own slot (`page 0`, what `get_archive_thumbnail` asks for) goes too.
    crate::thumbnail_failures::clear_page(&state, id.as_str(), page).await;
    if page != 0 {
        crate::thumbnail_failures::clear_page(&state, id.as_str(), 0).await;
    }
    match lanrurugi_scanner::thumbnail::generate(
        std::path::PathBuf::from(&archive.file),
        page as usize,
        output.clone(),
        thumb_settings.format,
        thumb_settings.quality,
    )
    .await
    {
        Ok(thumbhash) => {
            // A cover kept in another format would still show the old page to a browser that asks
            // for that format — and under the new `cover_version`, for good. Removing it is not
            // enough: the record keeps no cover page, so an on-demand regeneration would draw
            // page 1 again. Every format is written from the chosen page instead.
            for other in lanrurugi_scanner::thumbnail::ThumbFormat::ALL {
                if other == thumb_settings.format {
                    continue;
                }
                let Some(path) = thumbnail_disk_path(&state, id.as_str(), 0, other) else {
                    continue;
                };
                let written = lanrurugi_scanner::thumbnail::generate(
                    std::path::PathBuf::from(&archive.file),
                    page as usize,
                    path.clone(),
                    other,
                    thumb_settings.quality,
                )
                .await;
                if let Err(e) = written {
                    tracing::warn!(%id, format = other.extension(), error = %e, "could not write the new cover in another format");
                    remove_stale_cover(&path).await;
                }
            }
            mark_cover_written(&output).await;
            if thumbhash.is_some() {
                // The render took a while: write just the hash onto the record as it is now.
                if let Err(e) = state
                    .lifecycle
                    .update_archive(&id, |a| a.thumbhash = thumbhash)
                    .await
                {
                    tracing::warn!(id = %id, error = %e, "failed to persist updated thumbhash");
                }
            }
            ok(
                "update_thumbnail",
                [("new_thumbnail", json!(output.display().to_string()))],
            )
        }
        Err(e) => error(StatusCode::BAD_REQUEST, "update_thumbnail", e.to_string()),
    }
}

async fn set_new_flag(
    State(state): State<AppState>,
    Path(id): Path<lanrurugi_core::ids::ArchiveId>,
) -> Response {
    set_isnew(&state, &id, true).await
}

async fn clear_new_flag(
    State(state): State<AppState>,
    Path(id): Path<lanrurugi_core::ids::ArchiveId>,
) -> Response {
    set_isnew(&state, &id, false).await
}

async fn set_isnew(state: &AppState, id: &lanrurugi_core::ids::ArchiveId, isnew: bool) -> Response {
    let operation = if isnew { "add_new" } else { "clear_new" };
    // The flag alone, never the whole record: the reader clears it as it opens an archive, in the
    // same instant it saves the first page, and a whole-record save from a snapshot taken a moment
    // earlier erased that progress (#302).
    match state.lifecycle.set_new(id, isnew).await {
        Ok(true) => {
            axum::Json(json!({ "operation": operation, "id": id, "success": 1 })).into_response()
        }
        Ok(false) => not_found(operation, format!("{id} does not exist.")),
        Err(e) => error(StatusCode::INTERNAL_SERVER_ERROR, operation, e.to_string()),
    }
}

async fn lock_title(
    State(state): State<AppState>,
    Path(id): Path<lanrurugi_core::ids::ArchiveId>,
) -> Response {
    set_title_lock(&state, &id, true).await
}

async fn unlock_title(
    State(state): State<AppState>,
    Path(id): Path<lanrurugi_core::ids::ArchiveId>,
) -> Response {
    set_title_lock(&state, &id, false).await
}

/// A locked title is left alone by every automatic source (metadata plugins, batch scraping, a
/// download's or a share's metadata); editing it by hand still works.
async fn set_title_lock(
    state: &AppState,
    id: &lanrurugi_core::ids::ArchiveId,
    locked: bool,
) -> Response {
    let operation = if locked { "lock_title" } else { "unlock_title" };
    match state
        .lifecycle
        .update_archive(id, |archive| archive.title_locked = locked)
        .await
    {
        Ok(Some(_)) => axum::Json(json!({
            "operation": operation,
            "id": id,
            "title_locked": locked,
            "success": 1,
        }))
        .into_response(),
        Ok(None) => not_found(operation, format!("{id} does not exist.")),
        Err(e) => error(StatusCode::INTERNAL_SERVER_ERROR, operation, e.to_string()),
    }
}

/// `?pages=` on `PUT /archives/{id}/progress/{page}`: the length of the page list the reader
/// counted `page` in. Optional (legacy clients do not send it).
#[derive(Debug, Default, serde::Deserialize)]
struct ProgressQuery {
    pages: Option<u32>,
}

async fn update_progress(
    State(state): State<AppState>,
    Path((id, page)): Path<(lanrurugi_core::ids::ArchiveId, u32)>,
    Query(query): Query<ProgressQuery>,
) -> Response {
    if state.repos.archives.get(&id).await.ok().flatten().is_none() {
        return not_found("update_progress", format!("{id} does not exist."));
    }
    let now = SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .map(|d| d.as_secs())
        .unwrap_or(0);
    match state
        .repos
        .archives
        .set_progress(&id, page, query.pages.filter(|p| *p > 0), now)
        .await
    {
        Ok(()) => {
            // Matches legacy exactly (`Controller/Api/Archive.pm`: `$redis_cfg->incr("LRR_TOTALPAGESTAT")`)
            // — incremented unconditionally on every successful call, not just forward progress.
            // The two additive keys alongside it (the stats page's own reading history) are
            // written in the same round trip: legacy's counter is cumulative and timeless, so
            // neither "pages per day" nor "which works get re-read" can be derived from it after
            // the fact. Best-effort, like legacy's own increment — a stats write must never fail a
            // progress save.
            //
            // One pipelined round trip for all of it: this runs once per page turn, and the
            // commands were five sequential round trips.
            if let Ok(mut conn) = state.redis.config.get().await {
                let day = jiff::Timestamp::from_second(now as i64)
                    .map(|t| t.strftime("%Y-%m-%d").to_string())
                    .unwrap_or_default();
                let mut pipe = deadpool_redis::redis::pipe();
                pipe.cmd("INCR").arg(TOTAL_PAGES_STAT_KEY);
                if !day.is_empty() {
                    let key = lanrurugi_storage::keys::read_daily_key(&day);
                    pipe.cmd("INCR").arg(&key);
                    // Only the first write ever lands (`SETNX`), so this stays the counter's own
                    // start date however long the library is read for.
                    pipe.cmd("SETNX")
                        .arg(READ_DAILY_SINCE_KEY)
                        .arg(day.as_str());
                    pipe.cmd("EXPIRE")
                        .arg(&key)
                        .arg(lanrurugi_storage::keys::READ_DAILY_TTL_SECS);
                }
                pipe.cmd("HINCRBY")
                    .arg(READ_FREQ_STAT_KEY)
                    .arg(id.as_str())
                    .arg(1);
                let _: Result<Vec<deadpool_redis::redis::Value>, _> =
                    pipe.query_async(&mut conn).await;
            }
            axum::Json(json!({
                "operation": "update_progress",
                "id": id,
                "page": page,
                "lastreadtime": now,
                "success": 1,
            }))
            .into_response()
        }
        Err(e) => error(
            StatusCode::INTERNAL_SERVER_ERROR,
            "update_progress",
            e.to_string(),
        ),
    }
}

#[derive(Debug, Deserialize)]
struct ReadStateBody {
    #[serde(default)]
    read: bool,
    /// Back to page 1 without forgetting it was read; `read` is ignored.
    #[serde(default)]
    restart: bool,
}

/// "Mark as read" / "mark as unread" / "start again from page 1". Unlike a page turn it counts
/// towards no reading statistic: nobody read a page.
async fn set_read_state(
    State(state): State<AppState>,
    Path(id): Path<lanrurugi_core::ids::ArchiveId>,
    auth: Option<axum::extract::Extension<crate::auth_context::AuthContext>>,
    axum::Json(body): axum::Json<ReadStateBody>,
) -> Response {
    let Some(archive) = state.repos.archives.get(&id).await.ok().flatten() else {
        return not_found("set_read_state", format!("{id} does not exist."));
    };
    let now = SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .map(|d| d.as_secs())
        .unwrap_or(0);
    let repo = &state.repos.archives;
    let (result, label) = if body.restart {
        (
            repo.restart_reading(&id, archive.furthest()).await,
            "restart",
        )
    } else {
        let result = repo
            .set_read_state(&id, body.read, archive.pagecount, now)
            .await;
        (result, if body.read { "read" } else { "unread" })
    };
    match result {
        Ok(()) => {
            crate::activity::record_manual(
                &state,
                auth.as_ref().map(|e| &e.0),
                lanrurugi_storage::activity::action_types::ARCHIVE_READ_STATE,
                lanrurugi_storage::activity::ActivityTarget {
                    id: Some(id.to_string()),
                    label: Some(archive.title.clone()),
                    kind: Some("archive".to_string()),
                },
                lanrurugi_storage::activity::Outcome::Success,
                Some(json!({
                    "progress": archive.lastreadpage,
                    "furthest_page": archive.furthest(),
                    "pagecount": archive.pagecount,
                })),
                Some(json!({ "state": label })),
            )
            .await;
            axum::Json(json!({
                "operation": "set_read_state",
                "id": id,
                "read": !body.restart && body.read,
                "restart": body.restart,
                "success": 1,
            }))
            .into_response()
        }
        Err(e) => error(
            StatusCode::INTERNAL_SERVER_ERROR,
            "set_read_state",
            e.to_string(),
        ),
    }
}

#[derive(Debug, Deserialize, Default)]
pub struct RegenThumbsParams {
    #[serde(default)]
    force: bool,
}

/// Queues thumbnail (re)generation for every archive missing one (or all archives, if
/// `force=true`), reusing `thumbnail::generate` (T043) — the same logic new-archive cataloguing
/// uses. Runs as a background task tracked via `lanrurugi-core::jobs` (T013).
async fn regen_thumbs(
    State(state): State<AppState>,
    Query(params): Query<RegenThumbsParams>,
    auth: Option<axum::extract::Extension<crate::auth_context::AuthContext>>,
) -> Response {
    let archives = match state.repos.archives.list_all().await {
        Ok(a) => a,
        Err(e) => {
            return error(
                StatusCode::INTERNAL_SERVER_ERROR,
                "regen_thumbnails",
                e.to_string(),
            )
        }
    };
    // Recorded here (the manually-triggered `POST /regen_thumbs` entry point), not inside
    // `spawn_regen_thumbnails_job` itself — that function is shared with `settings::put_settings`'s
    // own `enablewebp`-change codepath, whose regeneration is a side effect of a `settings.update`
    // entry already being recorded there, not a separate user-initiated action of its own.
    crate::activity::record_manual(
        &state,
        auth.as_ref().map(|e| &e.0),
        lanrurugi_storage::activity::action_types::ARCHIVE_THUMB_REGEN,
        lanrurugi_storage::activity::ActivityTarget {
            id: None,
            label: None,
            kind: Some("database".to_string()),
        },
        lanrurugi_storage::activity::Outcome::Success,
        None,
        Some(json!({ "force": params.force, "archive_count": archives.len() })),
    )
    .await;

    let job_id = spawn_regen_thumbnails_job(&state, params.force).await;

    axum::Json(json!({
        "operation": "regen_thumbnails",
        "success": 1,
        "job": job_id,
    }))
    .into_response()
}

/// Shared regen-thumbnails job: used by [`regen_thumbs`] and by `settings::put_settings` when
/// `enablewebp` changes (a format switch must regenerate every thumbnail so the library stays in a
/// single format). `force=true` regenerates every archive's thumbnail unconditionally. The work runs
/// in a `job-worker` child (032), which reads the archive list and thumbnail settings itself.
pub async fn spawn_regen_thumbnails_job(state: &AppState, force: bool) -> String {
    let job_id = state.jobs.create("regen_thumbnails").await;
    let job = job_id.clone();
    let state = state.clone();
    tokio::spawn(async move {
        state.jobs.mark_active(&job).await;
        let cancel = tokio_util::sync::CancellationToken::new();
        let report = crate::job_worker::job_progress(&state, &job);
        let in_process_report = report.clone();
        let params = json!({ "force": force });
        let in_process_params = params.clone();
        let cancel_ref = &cancel;
        let result = crate::job_worker::run_job(
            &state,
            crate::job_worker::JobKind::ThumbnailRegen,
            params,
            &cancel,
            crate::job_worker::on_progress(report),
            |ctx| async move {
                regen_thumbnails_job(&ctx, cancel_ref, in_process_report, in_process_params).await
            },
        )
        .await;
        match result {
            Ok(result) => state.jobs.finish(&job, result).await,
            Err(e) => state.jobs.fail(&job, e).await,
        }
        lanrurugi_core::memory::release_free_heap_soon("thumbnail regeneration finished");
    });
    job_id
}

/// How many archives one rendering batch covers: large enough to keep the worker pool busy, small
/// enough that progress moves and a stop is noticed.
const REGEN_BATCH: usize = 128;

/// The regen-thumbnails job body, run in a `job-worker` child or in this process.
pub(crate) async fn regen_thumbnails_job(
    ctx: &crate::job_worker::JobContext,
    cancel: &tokio_util::sync::CancellationToken,
    progress: impl Fn(usize, usize),
    params: serde_json::Value,
) -> Result<serde_json::Value, String> {
    let force = params
        .get("force")
        .and_then(serde_json::Value::as_bool)
        .unwrap_or(false);
    let archives = ctx
        .repos
        .archives
        .list_all()
        .await
        .map_err(|e| e.to_string())?;
    let thumb_settings = {
        let mut conn = ctx.redis.config.get().await.map_err(|e| e.to_string())?;
        lanrurugi_scanner::thumbnail::read_settings(&mut conn).await
    };
    let thumb_dir = &ctx.library.thumb_dir;
    let total = archives.len();

    // This job *is* the admin's "try everything again": an archive blacklisted for a file that has
    // since been fixed would otherwise stay invisible, since the blacklist's own invalidation (a
    // changed size/mtime) only triggers on the next read attempt.
    crate::thumbnail_failures::clear_all(&ctx.redis.config).await;

    let mut done = 0;
    for batch in archives.chunks(REGEN_BATCH) {
        if cancel.is_cancelled() {
            return Err("thumbnail regeneration stopped".to_string());
        }
        // Only archives that need a fresh cover (force, or none in the current format yet) pay the
        // decode/resize/encode cost; the batch is spread across the capped worker pool.
        let needed: Vec<(&Archive, std::path::PathBuf)> = batch
            .iter()
            .filter_map(|archive| {
                let shard = &archive.id[0..2.min(archive.id.len())];
                let output = thumb_dir.join(shard).join(format!(
                    "{}.{}",
                    archive.id,
                    thumb_settings.format.extension()
                ));
                (force || !output.exists()).then_some((archive, output))
            })
            .collect();
        let inputs: Vec<(std::path::PathBuf, usize, std::path::PathBuf)> = needed
            .iter()
            .map(|(archive, output)| (std::path::PathBuf::from(&archive.file), 1, output.clone()))
            .collect();
        let results = lanrurugi_scanner::thumbnail::generate_batch(
            inputs,
            thumb_settings.format,
            thumb_settings.quality,
        )
        .await
        .map_err(|e| e.to_string())?;

        for ((archive, _), result) in needed.into_iter().zip(results) {
            let shard = &archive.id[0..2.min(archive.id.len())];
            match result {
                Ok(thumbhash) => {
                    // Only the hash: `archives` was listed before a library-wide render, and
                    // writing those copies back would undo every edit made meanwhile.
                    if let Err(e) = ctx
                        .lifecycle
                        .update_archive(&archive.id, |a| a.thumbhash = thumbhash)
                        .await
                    {
                        tracing::warn!(id = %archive.id, error = %e, "failed to persist regenerated thumbhash");
                    }
                    // A stale cover in another format would otherwise linger and be picked by
                    // the thumbnail probe order.
                    for other in lanrurugi_scanner::thumbnail::ThumbFormat::ALL {
                        if other == thumb_settings.format {
                            continue;
                        }
                        let stale = thumb_dir.join(shard).join(format!(
                            "{}.{}",
                            archive.id,
                            other.extension()
                        ));
                        let _ = tokio::fs::remove_file(stale).await;
                    }
                }
                Err(e) => {
                    tracing::warn!(id = %archive.id, error = %e, "regen_thumbs failed for archive");
                    // Same memory the on-demand path writes: a broken file should not send every
                    // later page load back through this parse.
                    crate::thumbnail_failures::note_failure_in(
                        &ctx.redis.config,
                        &archive.id,
                        0,
                        std::path::Path::new(&archive.file),
                        &e,
                    )
                    .await;
                }
            }
        }
        done += batch.len();
        progress(done, total);
    }
    Ok(json!({ "regenerated": total }))
}

#[derive(Debug, Deserialize, Default)]
pub struct UpdateMetadataParams {
    title: Option<String>,
    tags: Option<String>,
    summary: Option<String>,
    /// The tags a person typed, comma-separated. Clamped to what the record ends up carrying;
    /// omitted keeps the stored marks wherever their tag still exists. Every other tag is
    /// automatic.
    manual_tags: Option<String>,
    /// `tags` as a JSON array of strings, so a tag may hold a comma; wins over `tags`.
    tag_list: Option<String>,
    /// `manual_tags` as a JSON array of strings; wins over `manual_tags`.
    manual_tag_list: Option<String>,
    /// `1`: the title was typed by a person, so a change to it also locks it against automatic
    /// sources. The Edit page's save sends it; plugin results written back through here do not.
    lock_title: Option<String>,
}

/// One of the `*_list` parameters: a JSON array of strings, or an error message naming it.
fn parse_tag_list(name: &str, raw: Option<String>) -> Result<Option<Vec<String>>, String> {
    raw.map(|raw| {
        serde_json::from_str::<Vec<String>>(&raw)
            .map_err(|_| format!("{name} must be a JSON array of strings"))
    })
    .transpose()
}

/// `PUT /archives/{id}/metadata` (US3): overwrites title/tags/summary; the library keeps the
/// search indexes in step with the record (spec 036).
async fn update_archive_metadata(
    State(state): State<AppState>,
    Path(id): Path<lanrurugi_core::ids::ArchiveId>,
    auth: Option<axum::extract::Extension<crate::auth_context::AuthContext>>,
    Query(params): Query<UpdateMetadataParams>,
) -> Response {
    let UpdateMetadataParams {
        title,
        tags,
        summary,
        manual_tags,
        tag_list,
        manual_tag_list,
        lock_title,
    } = params;
    let lock_title = lock_title.as_deref() == Some("1");
    // Both shapes become one list per field: a `*_list` as given, else the comma string split.
    let split = |raw: Option<String>| {
        raw.map(|raw| {
            raw.split(',')
                .map(str::trim)
                .filter(|t| !t.is_empty())
                .map(str::to_owned)
                .collect::<Vec<_>>()
        })
    };
    let (tags, manual_tags) = match (
        parse_tag_list("tag_list", tag_list),
        parse_tag_list("manual_tag_list", manual_tag_list),
    ) {
        (Ok(list), Ok(manual_list)) => (
            list.or_else(|| split(tags)),
            manual_list.or_else(|| split(manual_tags)),
        ),
        (Err(message), _) | (_, Err(message)) => {
            return error(StatusCode::BAD_REQUEST, "update_metadata", message);
        }
    };
    let tags_given = tags.is_some();
    let manual_given = manual_tags.is_some();
    // The values it replaced are read under the record's lock along with the change, so the tag
    // diff and the index updates below describe exactly this write.
    let mut before: Option<(String, String, String)> = None;
    // Set when this edit brought in a `source:` tag the record did not carry as its primary source
    // yet — the sidecar is written after the record write succeeds, never before.
    let mut source_changed = false;
    let updated = state
        .lifecycle
        .update_archive(&id, |archive| {
            before = Some((
                archive.title.clone(),
                archive.tags.as_string(),
                archive.summary.clone(),
            ));
            if let Some(title) = title.filter(|t| !t.is_empty()) {
                if lock_title && archive.title != title {
                    archive.title_locked = true;
                }
                archive.title = title;
            }
            if let Some(tags) = &tags {
                // `set_names` keeps the mark of every tag that survives the edit, so a plain
                // text edit cannot silently turn hand-typed tags back into plugin output.
                archive.tags.set_names(tags.clone());
                // A hand-typed (or plugin-supplied) `source:` tag is the archive's origin, and
                // the record's `primary_source` plus its sidecar copy are where a rebuild reads
                // that from. Removing the tag deliberately does *not* clear `primary_source`:
                // where an archive came from is history, not a live tag.
                if let Some(source) =
                    crate::download_sources::source_tag_value(&archive.tags.as_string())
                    && archive.primary_source.as_deref() != Some(source.as_str())
                {
                    archive.primary_source = Some(source);
                    source_changed = true;
                }
            }
            if let Some(summary) = summary {
                archive.summary = summary;
            }
            // Where each tag came from: an explicit set from the client wins (it is the side
            // that knows what a person typed), otherwise the marks already on the record
            // stand — including for tags this edit did not touch. Both are clamped to the tags
            // the record actually carries, so a deleted tag cannot keep counting as manual.
            if tags_given || manual_given {
                let marked: std::collections::HashSet<String> = match &manual_tags {
                    Some(explicit) => explicit
                        .iter()
                        .map(|t| t.trim().to_owned())
                        .filter(|t| !t.is_empty())
                        .collect(),
                    None => archive
                        .tags
                        .manual_names()
                        .into_iter()
                        .map(str::to_owned)
                        .collect(),
                };
                archive.tags.set_marks_of(&marked);
            }
        })
        .await;
    let (old_title, old_tags, old_summary) = before.unwrap_or_default();

    match updated {
        Ok(None) => not_found("update_metadata", format!("{id} does not exist.")),
        Ok(Some(archive)) => {
            // `tags_added`/`tags_removed` — the actual set difference, computed here rather than
            // handing the frontend two raw comma-joined strings to parse and diff itself: this is
            // the one place that already knows both the old and new tag string, Rust's own
            // `HashSet` difference is no more code than the frontend's would be, and precomputing
            // it means the activity feed's own tag-diff display (added in green, removed
            // strikethrough-red) never needs a second, independently-maintained copy of "how to
            // split/compare a tag string" living in TypeScript.
            let old_tag_set: std::collections::HashSet<&str> = old_tags
                .split(',')
                .map(str::trim)
                .filter(|t| !t.is_empty())
                .collect();
            let new_tags_string = archive.tags.as_string();
            let new_tag_set: std::collections::HashSet<&str> = new_tags_string
                .split(',')
                .map(str::trim)
                .filter(|t| !t.is_empty())
                .collect();
            let tags_added: Vec<&str> = new_tag_set.difference(&old_tag_set).copied().collect();
            let tags_removed: Vec<&str> = old_tag_set.difference(&new_tag_set).copied().collect();

            if source_changed {
                crate::download_sources::sync_sidecar_primary(&state, &archive).await;
            }

            // A rating-only change (the Library page's right-click star widget's own write path,
            // `useLibrary.ts::updateRating`) rebuilds and resends the *entire* tags string just to
            // add/change/remove one `rating:` tag, title/summary always untouched — recorded under
            // its own dedicated action type instead of the generic `ARCHIVE_METADATA_UPDATE`, so
            // "rated this" doesn't read as an ambiguous "updated metadata"/tag-diff entry (direct
            // feedback: a rating change buried in a full tag-diff obscured that it was *just* a
            // rating). At most one `rating:` tag can ever exist at a time (`RatingWidget`'s own
            // `setRating` always filters the old one out before appending the new one), so a real
            // rating-only change is exactly "≤1 added and ≤1 removed, both `rating:`-prefixed" —
            // anything else touching tags (even alongside a rating change) falls through to the
            // generic path below instead of trying to represent a mixed change as two entries.
            let is_rating_only_change = archive.title == old_title
                && archive.summary == old_summary
                && tags_added.len() <= 1
                && tags_removed.len() <= 1
                && tags_added.iter().all(|t| t.starts_with("rating:"))
                && tags_removed.iter().all(|t| t.starts_with("rating:"))
                && (!tags_added.is_empty() || !tags_removed.is_empty());

            if is_rating_only_change {
                crate::activity::record_manual(
                    &state,
                    auth.as_ref().map(|e| &e.0),
                    lanrurugi_storage::activity::action_types::ARCHIVE_RATING_UPDATE,
                    lanrurugi_storage::activity::ActivityTarget {
                        id: Some(id.to_string()),
                        label: Some(archive.title.clone()),
                        kind: Some("archive".to_string()),
                    },
                    lanrurugi_storage::activity::Outcome::Success,
                    Some(json!({ "rating": tags_removed.first() })),
                    Some(json!({ "rating": tags_added.first() })),
                )
                .await;
            } else {
                crate::activity::record_manual(
                    &state,
                    auth.as_ref().map(|e| &e.0),
                    lanrurugi_storage::activity::action_types::ARCHIVE_METADATA_UPDATE,
                    lanrurugi_storage::activity::ActivityTarget {
                        id: Some(id.to_string()),
                        label: Some(archive.title.clone()),
                        kind: Some("archive".to_string()),
                    },
                    lanrurugi_storage::activity::Outcome::Success,
                    Some(json!({ "title": old_title, "summary": old_summary })),
                    Some(json!({
                        "title": archive.title,
                        "summary": archive.summary,
                        "tags_added": tags_added,
                        "tags_removed": tags_removed,
                    })),
                )
                .await;
            }
            if archive.title != old_title {
                let state = state.clone();
                let id = id.to_string();
                let title = archive.title.clone();
                tokio::spawn(async move {
                    crate::recommend_precompute::precompute_one(&state, &id, &title).await;
                });
            }
            ok("update_metadata", [])
        }
        Err(e) => {
            // A real attempted metadata write (title/tags/summary already merged in-memory) that
            // failed to persist — worth recording. Always the generic action type here (not
            // `ARCHIVE_RATING_UPDATE`) since the rating-only distinction only matters for a
            // successful write's own display.
            crate::activity::record_manual(
                &state,
                auth.as_ref().map(|e| &e.0),
                lanrurugi_storage::activity::action_types::ARCHIVE_METADATA_UPDATE,
                lanrurugi_storage::activity::ActivityTarget {
                    id: Some(id.to_string()),
                    label: Some(old_title.clone()),
                    kind: Some("archive".to_string()),
                },
                lanrurugi_storage::activity::Outcome::Failure {
                    reason: e.to_string(),
                },
                None,
                None,
            )
            .await;
            error(
                StatusCode::INTERNAL_SERVER_ERROR,
                "update_metadata",
                e.to_string(),
            )
        }
    }
}

#[derive(Debug, Deserialize)]
pub struct PageParams {
    pub(crate) path: String,
    /// `"patch"` when this page comes from the archive's own sidecar `.patch.zip`
    /// (`lanrurugi_scanner::patch`) rather than the archive file itself — set on the URL
    /// `/files` itself already generated for a patched page (see [`get_files`]'s own doc comment),
    /// so this endpoint doesn't need to re-derive it. Absent/anything else means "read `path` from
    /// the archive file, as before patches existed."
    #[serde(default)]
    pub(crate) source: Option<String>,
    /// `"1"`/`"true"` explicitly asks for the resize/format-optimized variant (`/files` sets this
    /// on every URL it generates when `enableresize` is on). Depending on the source and the
    /// caller's advertised capabilities this can be a WebP re-encode, a JXL-native passthrough, or
    /// the original bytes; the URL is still the contract, so the browser caches the original and
    /// optimized variants as distinct resources. Absent means "serve the original bytes" (reader
    /// "view original" affordances and non-reader callers).
    #[serde(default)]
    pub(crate) optimize: Option<String>,
    /// Frontend hint for the server-side reader page queue: `"1"`/`"current"` means this is the
    /// page the reader is showing now (jump ahead), `"prefetch"`/`"0"` means it is only a
    /// speculative preload (go behind real page requests). Absent means normal/default handling.
    #[serde(default)]
    pub(crate) priority: Option<String>,
    /// `"tiny"`/`"preview"` asks for a much smaller WebP preview of this page. It is not used for
    /// final display metadata (the UI deliberately does not show its size/dimensions); when the
    /// full-resolution blob finishes loading, the reader swaps it in seamlessly.
    #[serde(default)]
    pub(crate) variant: Option<String>,
    /// Optional device-derived short-edge cap for the full re-encoded variant (clamped server-side).
    /// Lets a phone send its actual DPR/viewport-derived target instead of relying on UA alone.
    #[serde(default)]
    pub(crate) max_short_edge: Option<u32>,
    /// Explicit image-format capability override used by tests/API clients:
    /// `jxl`, `webp`, or `source`. Normally absent, in which case
    /// [`ClientImageSupport::from_request`] reads the frontend's capability cookie/header.
    #[serde(default)]
    pub(crate) format: Option<String>,
}

impl PageParams {
    /// The optimized variant for a caller that names the entry directly rather than through a URL
    /// `/files` generated — the OPDS page stream, which resolves the entry from `list_pages` and then
    /// wants exactly what the web reader would get (`~/LANraragi`'s own `serve_opds_page` calls
    /// `Model::Archive::serve_page` for the same reason).
    pub(crate) fn optimized(entry: String) -> Self {
        Self {
            path: entry,
            source: None,
            optimize: Some("1".to_string()),
            priority: None,
            variant: None,
            max_short_edge: None,
            format: None,
        }
    }

    /// The small preview variant of `entry` — 038's quick-view overview thumbnails.
    pub(crate) fn preview(entry: String) -> Self {
        Self {
            variant: Some("tiny".to_string()),
            ..Self::optimized(entry)
        }
    }
}

/// What the caller can actually decode. The frontend JavaScript feature-detects this once per
/// browser and writes it to a cookie, so both the reader's blob-loading `fetch()` calls and its
/// plain optimized `<img>` requests carry the same answer without every page URL needing a format
/// parameter (the reader's tiny-preview requests also use it, though previews deliberately stay on
/// the WebP path).
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(crate) struct ClientImageSupport {
    pub(crate) jxl: bool,
    pub(crate) webp: bool,
    /// AVIF is the one format in the reader's list whose support is neither universal nor uniform
    /// across still/animated: Firefox decodes still AVIF from 93 but sequences only from 113
    /// (111-112 behind a pref), Safari/iOS need 16.4 for sequences but 16.1/16.0 for stills. Both
    /// halves are tracked. Still AVIF is convertible here (`image`'s `avif-native` decoder);
    /// sequences are not, so those fall back to their original bytes.
    pub(crate) avif: bool,
    /// AVIF *sequences* (`ftyp` brand `avis`), which is a strictly narrower capability than `avif`.
    pub(crate) avif_anim: bool,
    /// JXL sequences. The mirror image of `avif_anim`: Safari (through 27.x) and older Chrome/Firefox
    /// decode still JXL but not JXL sequences; Chrome 155+/Firefox 158+ play both.
    pub(crate) jxl_anim: bool,
}

impl ClientImageSupport {
    const fn source() -> Self {
        Self {
            jxl: false,
            webp: false,
            avif: false,
            avif_anim: false,
            jxl_anim: false,
        }
    }

    const fn webp() -> Self {
        Self {
            jxl: false,
            webp: true,
            avif: false,
            avif_anim: false,
            jxl_anim: false,
        }
    }

    const fn jxl_and_webp() -> Self {
        Self {
            jxl: true,
            webp: true,
            avif: false,
            avif_anim: false,
            jxl_anim: false,
        }
    }

    /// Parses the frontend's capability signal. Current frontends send an explicit
    /// comma-separated list (`jxl,webp,avif`); the older single-value forms are still accepted,
    /// where `jxl` implied WebP.
    fn from_value(value: &str) -> Option<Self> {
        let value = value.trim().to_ascii_lowercase();
        if value.contains(',') {
            let mut support = Self::source();
            for part in value.split(',') {
                match part.trim() {
                    "jxl" => support.jxl = true,
                    "webp" => support.webp = true,
                    "avif" => support.avif = true,
                    // Sequence support implies still support.
                    "avif-anim" => {
                        support.avif = true;
                        support.avif_anim = true;
                    }
                    "jxl-anim" => {
                        support.jxl = true;
                        support.jxl_anim = true;
                    }
                    // A client that can decode nothing else still renders the universal formats;
                    // `source` is how the frontend spells "no preference-able codec".
                    "source" | "original" | "none" | "" => {}
                    _ => return None,
                }
            }
            return Some(support);
        }
        match value.as_str() {
            // A browser that advertises JXL almost always ships WebP too; treating this as
            // "both" keeps the fallback chain jxl > webp > source meaningful even if a page's
            // source format is not JXL.
            "jxl" => Some(Self::jxl_and_webp()),
            "webp" => Some(Self::webp()),
            "source" | "original" | "none" => Some(Self::source()),
            // The sequence-capable tokens may also arrive on their own; a sequence decoder decodes
            // stills too, so each implies the still half plus WebP (every such client has it).
            "avif-anim" => Some(Self {
                avif: true,
                avif_anim: true,
                ..Self::webp()
            }),
            "jxl-anim" => Some(Self {
                jxl: true,
                jxl_anim: true,
                ..Self::jxl_and_webp()
            }),
            _ => None,
        }
    }

    /// Formats every mainstream browser decodes, so no capability signal is needed for them.
    const UNIVERSAL: &'static [&'static str] = &[
        "image/jpeg",
        "image/png",
        "image/gif",
        "image/svg+xml",
        "image/bmp",
    ];

    /// Whether *this client* renders `content_type` natively. `animated` selects the vector for
    /// the only format where the two differ (AVIF); callers know it per page from
    /// `animation::is_animated`. Anything not listed (TIFF, unknown) is never renderable.
    pub(crate) fn can_decode(&self, content_type: &str, animated: bool) -> bool {
        if Self::UNIVERSAL.contains(&content_type) {
            return true;
        }
        match content_type {
            // WebP has no still/animated split in any shipping browser.
            "image/webp" => self.webp,
            "image/jxl" => {
                if animated {
                    self.jxl_anim
                } else {
                    self.jxl
                }
            }
            "image/avif" => {
                if animated {
                    self.avif_anim
                } else {
                    self.avif
                }
            }
            _ => false,
        }
    }

    /// Whether *this server* can decode the still format — the precondition for converting it on
    /// behalf of a client that cannot render it. AVIF is deliberately absent: the workspace has no
    /// AVIF decoder (only an encoder), so an AVIF page falls back to its original bytes.
    pub(crate) fn server_can_decode_still(content_type: &str) -> bool {
        Self::UNIVERSAL.contains(&content_type)
            || matches!(
                content_type,
                "image/webp" | "image/jxl" | "image/tiff" | "image/jp2" | "image/avif"
            )
    }

    pub(crate) fn from_request(headers: &HeaderMap, explicit: Option<&str>) -> Self {
        if let Some(support) = explicit.and_then(Self::from_value) {
            return support;
        }
        if let Some(support) = headers
            .get("x-lrr-image-support")
            .and_then(|value| value.to_str().ok())
            .and_then(Self::from_value)
        {
            return support;
        }
        if let Some(value) = cookie_value(headers, "lrr_img_support").and_then(Self::from_value) {
            return value;
        }
        // No JS/cookie signal: fall back to the `Accept` header. Legacy behavior for anything
        // that simply asks for `*/*` remains WebP conversion (the previous hard-coded pipeline).
        if let Some(accept) = headers
            .get(header::ACCEPT)
            .and_then(|value| value.to_str().ok())
        {
            let accept = accept.to_ascii_lowercase();
            if accept.contains("image/jxl") {
                return Self::jxl_and_webp();
            }
            // No capability list, but the client still says what it takes: honour it rather than
            // falling straight back to WebP. (Animated AVIF stays undetectable this way — its
            // support is a separate, browser-version-dependent capability.)
            let mut support = Self::webp();
            support.avif = accept.contains("image/avif");
            if accept.contains("image/webp") || support.avif {
                return support;
            }
        }
        Self::webp()
    }

    /// Stable singleflight/cache discriminator. Two callers with different format support must
    /// never share an in-flight conversion result (e.g. a JXL-passthrough request and a
    /// WebP-conversion request for the same page).
    pub(crate) const fn key(self) -> &'static str {
        match (self.jxl, self.webp) {
            (true, true) => "jxl+webp",
            (false, true) => "webp",
            (false, false) => "source",
            // JXL-only is not produced by [`Self::from_value`], but keep the match total for a
            // future browser that decodes JXL without WebP.
            (true, false) => "jxl",
        }
    }
}

fn cookie_value<'a>(headers: &'a HeaderMap, name: &str) -> Option<&'a str> {
    headers
        .get(header::COOKIE)?
        .to_str()
        .ok()?
        .split(';')
        .find_map(|part| {
            let (key, value) = part.split_once('=')?;
            (key.trim() == name).then_some(value.trim())
        })
}

/// `<temp_dir>/resize_page/<id>/<sha1(path)>_<threshold>_<quality>.webp` — matches legacy's own
/// `resize_page/$id/$path/$threshold/$quality` cache key (`Model/Archive.pm::serve_page`), with
/// the in-archive `path` component sha1-hashed rather than embedded verbatim so a path containing
/// `/`, `..`, or other filesystem-unsafe characters can't affect the cache file's location. A
/// `<same name>.dims` sidecar ("WxH") records the original dimensions at encode time so a cache
/// hit can still report them without re-decoding the original.
#[allow(clippy::too_many_arguments)]
fn resize_cache_path(
    temp_dir: &std::path::Path,
    id: &str,
    path: &str,
    threshold: i64,
    max_short_edge: u32,
    quality: i64,
    preview_upscale: bool,
    format: EncodeFormat,
    animated: bool,
) -> std::path::PathBuf {
    let mut hasher = Sha1::new();
    hasher.update(path.as_bytes());
    let path_hash = hex_encode(&hasher.finalize());
    let suffix = if preview_upscale { "_up" } else { "" };
    let animated_suffix = if animated { "_anim" } else { "" };
    temp_dir.join("resize_page").join(id).join(format!(
        "{path_hash}_{threshold}_{max_short_edge}_{quality}{suffix}{animated_suffix}.{}",
        format.extension()
    ))
}

/// The identity of one page request for the singleflight map. Every flag that changes the bytes or
/// the encoding parameters has to be in here, or two different requests would collapse into one.
// Same eight facts `fetch_page` takes: anything that changes the bytes belongs in the key.
#[allow(clippy::too_many_arguments)]
fn page_flight_key(
    path: &str,
    is_patch: bool,
    optimize: bool,
    mobile: bool,
    preview: bool,
    requested_short_edge: Option<u32>,
    client_support: ClientImageSupport,
    head_only: bool,
) -> String {
    let short_edge_key = requested_short_edge
        .map(|n| format!(":short{n}"))
        .unwrap_or_default();
    format!(
        "{}:{}{}{}{}{}:{}{}",
        if is_patch { "patch" } else { "orig" },
        path,
        if optimize { ":opt" } else { "" },
        if mobile { ":mob" } else { "" },
        if preview { ":preview" } else { "" },
        short_edge_key,
        client_support.key(),
        // A HEAD's flight returns metadata only (empty body). Sharing it with a concurrent GET for
        // the same page handed that GET zero bytes — a broken image in the reader.
        if head_only { ":head" } else { "" },
    )
}

/// What a page request asks for, read once from its query and headers.
#[derive(Clone, Copy)]
pub(crate) struct PageRequest {
    pub(crate) optimize: bool,
    pub(crate) mobile: bool,
    pub(crate) prefetch: bool,
    pub(crate) preview_variant: bool,
    pub(crate) requested_short_edge: Option<u32>,
    pub(crate) client_support: ClientImageSupport,
    pub(crate) head_only: bool,
}

impl PageRequest {
    pub(crate) fn from_request(params: &PageParams, headers: &HeaderMap, head_only: bool) -> Self {
        let user_agent = headers
            .get(header::USER_AGENT)
            .and_then(|v| v.to_str().ok())
            .unwrap_or("")
            .to_ascii_lowercase();
        Self {
            optimize: matches!(params.optimize.as_deref(), Some("1" | "true")),
            client_support: ClientImageSupport::from_request(headers, params.format.as_deref()),
            // Mobile user-agents get an aggressive resize threshold so reader pages are transferred
            // as compact WebP instead of multi-hundred-KB originals. On a phone over WiFi this is
            // usually the dominant factor in "images load one by one / slowly".
            mobile: user_agent.contains("mobile") || user_agent.contains("android"),
            prefetch: headers
                .get("x-lrr-priority")
                .and_then(|v| v.to_str().ok())
                .is_some_and(|v| v.eq_ignore_ascii_case("prefetch"))
                || matches!(params.priority.as_deref(), Some("0" | "prefetch" | "low")),
            preview_variant: matches!(params.variant.as_deref(), Some("tiny" | "preview")),
            // Device-requested full-res cap. 800 is a sane floor and 1600 a generous ceiling;
            // values outside that range are ignored so a client cannot force huge encodes.
            requested_short_edge: params.max_short_edge.filter(|v| (800..=1600).contains(v)),
            head_only,
        }
    }

    pub(crate) fn flight_key(&self, path: &str, is_patch: bool) -> String {
        page_flight_key(
            path,
            is_patch,
            self.optimize,
            self.mobile,
            self.preview_variant,
            self.requested_short_edge,
            self.client_support,
            self.head_only,
        )
    }

    /// A JXL preview is only worth its extra CPU when threaded (one thread costs ~12 ms more than
    /// WebP for half the bytes); a prefetch or a HEAD stays on one thread.
    pub(crate) fn jxl_threads(&self) -> usize {
        if self.preview_variant {
            page_encode_threads()
        } else if self.prefetch || self.head_only {
            1
        } else {
            page_encode_threads()
        }
    }
}

/// How long a warming request waits before it starts: the visible page must win the CPU first.
const WARM_DELAY: std::time::Duration = std::time::Duration::from_millis(400);

/// One warm at a time. Warming is a bet on where the reader goes next; it must never compete with
/// the page the user is actually waiting for.
fn warm_page_semaphore() -> &'static tokio::sync::Semaphore {
    static WARM: std::sync::OnceLock<tokio::sync::Semaphore> = std::sync::OnceLock::new();
    // Serial: two neighbours converting side by side share the CPU with the page being turned to,
    // so all three land at once after a longer wait than one would have taken alone (reported as
    // "three images appear together instead of the page I asked for").
    WARM.get_or_init(|| tokio::sync::Semaphore::new(1))
}

/// Conversions the reader is currently blocked on. Warming waits for this to drop to zero.
static VISIBLE_CONVERSIONS: std::sync::atomic::AtomicUsize = std::sync::atomic::AtomicUsize::new(0);

/// Marks one visible conversion for as long as it runs.
struct VisibleConversion;

impl VisibleConversion {
    fn begin() -> Self {
        VISIBLE_CONVERSIONS.fetch_add(1, std::sync::atomic::Ordering::SeqCst);
        Self
    }
}

impl Drop for VisibleConversion {
    fn drop(&mut self) {
        VISIBLE_CONVERSIONS.fetch_sub(1, std::sync::atomic::Ordering::SeqCst);
    }
}

fn visible_conversions() -> usize {
    VISIBLE_CONVERSIONS.load(std::sync::atomic::Ordering::SeqCst)
}

/// Workers for the one page a reader is waiting on. JXL encoding is the slow half of a cold page
/// and scales across cores; everything speculative stays single-threaded. Capped at 30% of the
/// cores, like every other CPU-bound parallel path in this workspace: the reader must not be able
/// to make the server unusable for itself.
fn page_encode_threads() -> usize {
    let cores = std::thread::available_parallelism()
        .map(|n| n.get())
        .unwrap_or(1);
    (cores * 3 / 10).clamp(1, 4)
}

/// How many pages may be converted at once. Flipping quickly used to start one conversion per
/// page, each holding a decoded frame of a few hundred megabytes; a quarter of the cores keeps a
/// burst from turning into an out-of-memory kill.
fn conversion_slots() -> &'static tokio::sync::Semaphore {
    static SLOTS: std::sync::OnceLock<tokio::sync::Semaphore> = std::sync::OnceLock::new();
    SLOTS.get_or_init(|| {
        let cores = std::thread::available_parallelism()
            .map(|n| n.get())
            .unwrap_or(1);
        tokio::sync::Semaphore::new((cores / 4).max(1))
    })
}

/// Converts the pages on either side of `path` in the background, so the next turn finds its page
/// already in the resize cache.
///
/// A cold page costs about 4.5 s (decode a 3000×4200 JPEG, downscale, encode WebP). Without this,
/// every turn paid that in full and a reader flipping quickly kept cancelling requests it had just
/// started — the page area stayed empty for as long as the flipping lasted. The result of the warm
/// request itself is dropped; the point is the cache file it leaves behind.
/// Bumped on every page actually served. A warm task that started before the reader moved on is
/// warming pages nobody will look at, so it drops its work instead of competing with the page the
/// reader is waiting for now.
static WARM_GENERATION: std::sync::atomic::AtomicU64 = std::sync::atomic::AtomicU64::new(0);

#[allow(clippy::too_many_arguments)]
fn warm_neighbours(
    state: AppState,
    id: String,
    path: String,
    archive_file: String,
    corrupted_pages: Vec<String>,
    mobile: bool,
    requested_short_edge: Option<u32>,
    client_support: ClientImageSupport,
) {
    let generation = WARM_GENERATION.load(std::sync::atomic::Ordering::SeqCst);
    tokio::spawn(async move {
        tokio::time::sleep(WARM_DELAY).await;
        if WARM_GENERATION.load(std::sync::atomic::Ordering::SeqCst) != generation {
            return;
        }
        // Do not start while the reader is still waiting for a page of its own: sharing the CPU
        // made that page slower and the warmed ones finish alongside it.
        let waited = std::time::Instant::now();
        while visible_conversions() > 0 {
            if waited.elapsed() > std::time::Duration::from_secs(60) {
                return;
            }
            tokio::time::sleep(std::time::Duration::from_millis(200)).await;
        }
        let Ok(_permit) = warm_page_semaphore().acquire().await else {
            return;
        };
        let listing = archive_file.clone();
        let pages = lanrurugi_core::concurrency::run_blocking(move || {
            lanrurugi_scanner::archive_format::list_pages(std::path::Path::new(&listing))
        })
        .await
        .ok()
        .and_then(Result::ok);
        let Some(pages) = pages else {
            return;
        };
        let names: Vec<String> = pages;
        let Some(index) = names.iter().position(|name| name == &path) else {
            return;
        };
        for offset in [1isize, -1] {
            // The reader may have turned the page while the first neighbour was warming. Warming
            // is only ever worth doing for the page that is about to be looked at, so a newer
            // generation ends this one instead of finishing a list nobody will read.
            if WARM_GENERATION.load(std::sync::atomic::Ordering::SeqCst) != generation
                || visible_conversions() > 0
            {
                return;
            }
            let Some(target) = index
                .checked_add_signed(offset)
                .and_then(|next| names.get(next))
            else {
                continue;
            };
            // Through the same singleflight as a real request: if the reader turns onto this page
            // while it is being warmed, it joins that conversion instead of starting a second one.
            // The result is dropped on purpose — a warming request only cares that the cache entry
            // now exists.
            let key = page_flight_key(
                target,
                false,
                true,
                mobile,
                false,
                requested_short_edge,
                client_support,
                false,
            );
            let flight = state
                .page_singleflight
                .run((id.clone(), key), {
                    let state = state.clone();
                    let id = id.clone();
                    let target = target.clone();
                    let archive_file = archive_file.clone();
                    let corrupted_pages = corrupted_pages.clone();
                    move || async move {
                        fetch_page(
                            &state,
                            &id,
                            &target,
                            &archive_file,
                            &corrupted_pages,
                            false,
                            true,
                            mobile,
                            false,
                            requested_short_edge,
                            client_support,
                            false,
                            page_encode_threads(),
                        )
                        .await
                    }
                })
                .await;
            drop(flight);

            // The reader paints this preview underneath the page and sweeps the page over it, so a
            // cold preview arriving *after* the page turns that transition into a flash. Warming it
            // here costs one small encode and makes the next page turn reveal instead of blink.
            if let Some(target_index) = index.checked_add_signed(offset) {
                let target = names[target_index].clone();
                let key = page_flight_key(
                    &target,
                    false,
                    true,
                    mobile,
                    true,
                    requested_short_edge,
                    client_support,
                    false,
                );
                let preview = state
                    .page_singleflight
                    .run((id.clone(), key), {
                        let state = state.clone();
                        let id = id.clone();
                        let archive_file = archive_file.clone();
                        let corrupted_pages = corrupted_pages.clone();
                        move || async move {
                            fetch_page(
                                &state,
                                &id,
                                &target,
                                &archive_file,
                                &corrupted_pages,
                                false,
                                true,
                                mobile,
                                true,
                                requested_short_edge,
                                client_support,
                                false,
                                1,
                            )
                            .await
                        }
                    })
                    .await;
                drop(preview);
            }
        }
    });
}

fn hex_encode(bytes: &[u8]) -> String {
    use std::fmt::Write;
    let mut s = String::with_capacity(bytes.len() * 2);
    for b in bytes {
        let _ = write!(s, "{b:02x}");
    }
    s
}

/// Reader resize (legacy `enable_resize`/`Model/Archive.pm::serve_page`): pages get downscaled and
/// recompressed at `readerquality` into whichever codec the client prefers (`jxl > webp > source`)
/// and cached under `temp_dir`, rather than served as their original bytes every time. Enabled by
/// default (`enableresize = true` — the re-encode is cheap enough that the old JPEG-era caution no
/// longer applies).
///
/// Deliberate deviation from legacy: `sizethreshold` no longer gates *whether* a page is
/// converted — the client's preferred codec wins even for a page far below the threshold (see
/// `effective_threshold_for_output` below). A page already in the target codec is the one case
/// that still passes through untouched, since recompressing it could only lose quality.
///
/// The actual archive read (and optional resize) is collapsed through
/// [`AppState::page_singleflight`], keyed by `(id, entry path)` — the reader requests several
/// pages of the same archive at once (prefetch), and this archive format's underlying
/// `read_entry` has no random-access index: reading page N means linearly rescanning the archive
/// from its first entry (see `lanrurugi_scanner::archive_format`'s own doc comment). Without
/// dedup, two overlapping requests for the exact same page (e.g. a fast back-and-forth flip)
/// would each independently pay that full rescan; without the concurrency cap, prefetching many
/// *different* pages at once would launch unbounded concurrent rescans of the same archive file.
async fn get_page(
    State(state): State<AppState>,
    method: axum::http::Method,
    auth: Option<axum::extract::Extension<crate::auth_context::AuthContext>>,
    Path(id): Path<lanrurugi_core::ids::ArchiveId>,
    Query(params): Query<PageParams>,
    headers: HeaderMap,
) -> Response {
    // A HEAD asks "what would this page cost me, and will it be converted?" — that must not run the
    // conversion itself (`fetch_page` short-circuits before every encode when `head_only`), and its
    // response must be headers only.
    serve_page(
        &state,
        auth.as_deref(),
        &id,
        params,
        &headers,
        method == axum::http::Method::HEAD,
    )
    .await
}

/// The page pipeline itself, callable outside the `/archives/{id}/page` handler — the OPDS page
/// stream needs exactly this (`~/LANraragi`'s own `serve_opds_page` calls `Model::Archive::serve_page`
/// too, so routing OPDS through here is what keeps third-party readers on the same behaviour as the
/// web reader rather than a second, unoptimized byte-serving path).
pub(crate) async fn serve_page(
    state: &AppState,
    auth: Option<&crate::auth_context::AuthContext>,
    id: &lanrurugi_core::ids::ArchiveId,
    params: PageParams,
    headers: &HeaderMap,
    head_only: bool,
) -> Response {
    if read_denied(state, auth, id).await {
        return not_found("serve_page", format!("{id} does not exist."));
    }
    let archive = match state.repos.archives.get(id).await {
        Ok(Some(a)) => a,
        Ok(None) => return not_found("serve_page", format!("{id} does not exist.")),
        Err(e) => {
            return error(
                StatusCode::INTERNAL_SERVER_ERROR,
                "serve_page",
                e.to_string(),
            )
        }
    };

    // A download or upload is catalogued before its bytes reach the library (the record is
    // written with an empty `file` and filled in after the move). Until that fixup lands there is
    // nothing to read, and the archive reader used to answer with a confusing "unsupported
    // archive extension: \"\"" because the path was empty — say what is actually happening.
    if archive.file.trim().is_empty() {
        return error(
            StatusCode::CONFLICT,
            "serve_page",
            "this archive is still being ingested; try again in a moment".to_string(),
        );
    }

    let is_patch = params.source.as_deref() == Some("patch");
    let request = PageRequest::from_request(&params, headers, head_only);
    let PageRequest {
        optimize,
        mobile,
        prefetch,
        preview_variant,
        requested_short_edge,
        client_support,
        ..
    } = request;
    let preview_request = headers
        .get("x-lrr-priority")
        .and_then(|v| v.to_str().ok())
        .is_some_and(|v| v.eq_ignore_ascii_case("preview"));
    tracing::info!(
        %id,
        path = %params.path,
        priority = if preview_variant || preview_request {
            "preview"
        } else if prefetch {
            "prefetch"
        } else {
            "current"
        },
        "reader page request"
    );
    // A prefetch request is held back by this separate gate *before* it can occupy one of
    // `page_singleflight`'s workers. Real current-page requests (priority=1 or absent) skip the
    // gate, so they can "jump the queue" ahead of speculative preloads already in flight.
    let low_priority_permit = if prefetch {
        let low_semaphore = low_priority_page_semaphore();
        match low_semaphore.acquire_owned().await {
            Ok(permit) => Some(permit),
            Err(_) => {
                return error(
                    StatusCode::INTERNAL_SERVER_ERROR,
                    "serve_page",
                    "page low-priority semaphore closed".to_string(),
                )
            }
        }
    } else {
        None
    };
    // Singleflight key includes the `patch:`/`orig:` prefix and the optimize flag — a patch page
    // and an original page can legitimately share the same entry *name* (they live in two separate
    // zips), and the optimized variant is a distinct resource from the original bytes. The mobile
    // variant is also separated so a desktop request never waits on a mobile-tuned conversion.
    // The preview/tiny variant and the device-derived `max_short_edge` must also be part of the key:
    // they change the encoded dimensions/quality, and collapsing a preview request together with a
    // full-resolution request would let one caller receive the other caller's image bytes (the
    // reader deliberately fetches both for the same page nearly simultaneously).
    //
    // `client_support.key()` is part of the key for the same reason: whether a JXL source page is
    // served as-is or converted to WebP changes the bytes/Content-Type entirely, so a JXL-capable
    // request and a WebP-only request for the same entry must not collapse onto each other.
    let cache_key_path = request.flight_key(&params.path, is_patch);
    // The flight runs in its own task. A reader who flips past a page before it finishes drops
    // this handler, and a dropped handler cancelled the conversion with it — the cache entry was
    // never written, so every revisit (and every flip back) paid the full conversion again.
    // Dropping the JoinHandle below does not abort the task, so the work always lands in the cache.
    let flight = tokio::spawn({
        let flight = state.page_singleflight.clone();
        let state = state.clone();
        let id = id.clone();
        let path = params.path.clone();
        let archive_file = archive.file.clone();
        let corrupted_pages = archive.corrupted_pages.clone();
        async move {
            flight
                .run((id.to_string(), cache_key_path), move || async move {
                    fetch_page(
                        &state,
                        id.as_str(),
                        &path,
                        &archive_file,
                        &corrupted_pages,
                        is_patch,
                        optimize,
                        mobile,
                        preview_variant,
                        requested_short_edge,
                        client_support,
                        head_only,
                        request.jxl_threads(),
                    )
                    .await
                })
                .await
        }
    });
    // Only a page someone is actually waiting on counts as visible; a prefetch or a HEAD must not
    // hold warming back.
    let _visible = (!prefetch && !head_only).then(VisibleConversion::begin);
    let result = flight
        .await
        .unwrap_or_else(|error| Err(format!("page worker stopped: {error}")));
    drop(low_priority_permit);

    // Warm the neighbours of a page the reader is actually looking at, so turning a page finds it
    // already converted. Skipped for HEAD (a question, not a page), for the tiny preview variant,
    // for patch pages (read from a separate zip with its own path space) and for requests that
    // were themselves speculative.
    if result.is_ok() && !head_only && optimize && !preview_variant && !prefetch && !is_patch {
        WARM_GENERATION.fetch_add(1, std::sync::atomic::Ordering::SeqCst);
        warm_neighbours(
            state.clone(),
            id.to_string(),
            params.path.clone(),
            archive.file.clone(),
            archive.corrupted_pages.clone(),
            mobile,
            requested_short_edge,
            client_support,
        );
    }

    page_response(result, headers, &params.path, &request).await
}

/// The HTTP answer for a rendered page — shared by `/archives/{id}/page` and 038's quick view,
/// so both carry the same headers the reader reads (served size, dimensions, preview box).
pub(crate) async fn page_response(
    result: Result<FetchedPage, String>,
    headers: &HeaderMap,
    path: &str,
    request: &PageRequest,
) -> Response {
    let PageRequest {
        mobile,
        preview_variant,
        requested_short_edge,
        head_only,
        ..
    } = *request;
    match result {
        Ok(page) => {
            let mut header_map = header::HeaderMap::new();
            header_map.insert(
                header::CONTENT_TYPE,
                header::HeaderValue::from_static(page.content_type),
            );
            // `max-age` rather than plain `no-cache`: a phone browser that unloads the tab while
            // the screen is locked loses the reader's blob URL and has to fetch the page again on
            // resume. With `no-cache` that costs a revalidation round trip before anything can be
            // drawn; with a short `max-age` the browser restores it straight from its own cache
            // (even before the radio is back). Five minutes is safe because a page URL carries the
            // content-derived archive id plus its variant parameters, so it is effectively
            // immutable; the ETag still forces a revalidation once the window expires.
            header_map.insert(
                header::CACHE_CONTROL,
                header::HeaderValue::from_static("private, max-age=300"),
            );
            // The same URL is served as JXL, WebP or the original depending on what the client
            // says it decodes (`ClientImageSupport::from_request`: header, cookie, then Accept), so
            // a cached copy is only valid for the same signals — without this a browser could
            // reuse, say, a WebP response for five minutes after switching to JXL.
            header_map.insert(
                header::VARY,
                header::HeaderValue::from_static("Accept, Cookie, X-LRR-Image-Support"),
            );
            // `inline` (not `attachment`): a page opened in its own tab must still render, this
            // header only supplies the name a save-as would use — see `served_page_filename`.
            header_map.insert(
                header::CONTENT_DISPOSITION,
                disposition_header(&page_disposition_for(path, page.content_type)),
            );
            // An archive-supplied SVG is markup, not pixels: opened directly it runs in *this*
            // origin's context, and SVG can carry `<script>`. `sandbox` (with no `allow-scripts`)
            // keeps such a page inert — the reader's own `<img>` use is unaffected either way,
            // since scripts never run in an image context.
            if page.content_type == "image/svg+xml" {
                header_map.insert(
                    header::CONTENT_SECURITY_POLICY,
                    header::HeaderValue::from_static("sandbox"),
                );
            }
            if let Some(etag) = &page.etag {
                header_map.insert(
                    header::ETAG,
                    header::HeaderValue::from_str(etag)
                        .unwrap_or(header::HeaderValue::from_static("")),
                );
                let if_none_match = headers
                    .get(header::IF_NONE_MATCH)
                    .and_then(|v| v.to_str().ok());
                if if_none_match.is_some_and(|v| v.trim() == etag) {
                    return (header_map, StatusCode::NOT_MODIFIED).into_response();
                }
            }
            // Whether these bytes are the archive's own entry, or a conversion this server had to
            // make. The reader only needs its small preview placeholder in the latter case: a
            // passthrough page paints from its own first frame, which arrives far sooner than a
            // placeholder request could (measured: 76 KB of a 20 MB animation, ~0.24s on Fast 4G,
            // versus ~21s for a cold `variant=tiny` of the same page).
            header_map.insert(
                header::HeaderName::from_static("x-lrr-served-original"),
                header::HeaderValue::from_static(if page.resized { "0" } else { "1" }),
            );
            // What these bytes actually weigh. `Content-Length` on a HEAD describes the *entry*
            // (see that branch below), so the reader's file-info bar had no way to show the
            // served size for a page already converted and sitting in the cache — a 10 MB page
            // served as 227 KB read as "unoptimized" (real report, 2026-11-04). A stat, not an
            // encode: absent when the body is still the entry's own bytes.
            if let crate::state::PageBody::File(path) = &page.body
                && let Ok(meta) = tokio::fs::metadata(path).await
            {
                header_map.insert(
                    header::HeaderName::from_static("x-lrr-served-size"),
                    header::HeaderValue::from_str(&meta.len().to_string())
                        .unwrap_or(header::HeaderValue::from_static("0")),
                );
            }
            if page.orig_width > 0 && page.orig_height > 0 {
                header_map.insert(
                    header::HeaderName::from_static("x-lrr-page-dimensions"),
                    header::HeaderValue::from_str(&format!(
                        "{}x{}",
                        page.orig_width, page.orig_height
                    ))
                    .unwrap_or(header::HeaderValue::from_static("0x0")),
                );
            }
            if head_only {
                // No body, and a Content-Length describing the *entry* (what the file-info bar shows)
                // rather than whatever the conversion would have produced.
                header_map.insert(
                    header::CONTENT_LENGTH,
                    header::HeaderValue::from_str(&page.orig_size.to_string())
                        .unwrap_or(header::HeaderValue::from_static("0")),
                );
                if page.resized {
                    header_map.insert(
                        header::HeaderName::from_static("x-lrr-original-size"),
                        header::HeaderValue::from_str(&page.orig_size.to_string())
                            .unwrap_or(header::HeaderValue::from_static("0")),
                    );
                    // The format the GET will convert to — known without encoding — so the
                    // file-info bar can say "→ JXL" instead of looking unconverted.
                    header_map.insert(
                        header::HeaderName::from_static("x-lrr-resized"),
                        header::HeaderValue::from_static(if page.content_type == "image/jxl" {
                            "jxl"
                        } else {
                            "webp"
                        }),
                    );
                    if page.orig_width > 0 && page.orig_height > 0 {
                        header_map.insert(
                            header::HeaderName::from_static("x-lrr-original-dimensions"),
                            header::HeaderValue::from_str(&format!(
                                "{}x{}",
                                page.orig_width, page.orig_height
                            ))
                            .unwrap_or(header::HeaderValue::from_static("0x0")),
                        );
                    }
                }
                return (header_map, StatusCode::OK).into_response();
            }
            if page.resized {
                // Lets the reader's file-info bar show the actual converted format vs the original
                // entry (the URL's own `path` still carries the original name — e.g. `foo.png` —
                // which is the page's identity in the archive, not a claim about the served
                // format).
                let resized_format = if page.content_type == "image/jxl" {
                    "jxl"
                } else {
                    "webp"
                };
                header_map.insert(
                    header::HeaderName::from_static("x-lrr-resized"),
                    header::HeaderValue::from_static(resized_format),
                );
                header_map.insert(
                    header::HeaderName::from_static("x-lrr-original-size"),
                    header::HeaderValue::from_str(&page.orig_size.to_string())
                        .unwrap_or(header::HeaderValue::from_static("0")),
                );
                header_map.insert(
                    header::HeaderName::from_static("x-lrr-original-dimensions"),
                    header::HeaderValue::from_str(&format!(
                        "{}x{}",
                        page.orig_width, page.orig_height
                    ))
                    .unwrap_or(header::HeaderValue::from_static("0x0")),
                );
            }
            if preview_variant {
                header_map.insert(
                    header::HeaderName::from_static("x-lrr-preview"),
                    header::HeaderValue::from_static("1"),
                );
                let full_short_edge = requested_short_edge.unwrap_or(if mobile {
                    lanrurugi_scanner::resize::MAX_SHORT_EDGE_MOBILE
                } else {
                    lanrurugi_scanner::resize::MAX_SHORT_EDGE_DESKTOP
                });
                let short = page.orig_width.min(page.orig_height);
                let scale = if short > 0 {
                    (full_short_edge as f64 / short as f64).min(1.0)
                } else {
                    1.0
                };
                let full_width = (page.orig_width as f64 * scale).round() as u32;
                let full_height = (page.orig_height as f64 * scale).round() as u32;
                header_map.insert(
                    header::HeaderName::from_static("x-lrr-preview-width"),
                    header::HeaderValue::from_str(&full_width.to_string())
                        .unwrap_or(header::HeaderValue::from_static("0")),
                );
                header_map.insert(
                    header::HeaderName::from_static("x-lrr-preview-height"),
                    header::HeaderValue::from_str(&full_height.to_string())
                        .unwrap_or(header::HeaderValue::from_static("0")),
                );
            }
            match page.body {
                crate::state::PageBody::Bytes(bytes) => (header_map, bytes).into_response(),
                // A finished cache file: stream it, with a real `Content-Length` so the reader's
                // progress/range behaviour is unchanged.
                crate::state::PageBody::File(path) => {
                    let length = tokio::fs::metadata(&path).await.map(|m| m.len()).ok();
                    match crate::common::stream_file(&path) {
                        Ok(body) => {
                            let mut response = (header_map, body).into_response();
                            if let Some(length) = length {
                                response
                                    .headers_mut()
                                    .insert(header::CONTENT_LENGTH, length.into());
                            }
                            response
                        }
                        Err(e) => error(
                            StatusCode::INTERNAL_SERVER_ERROR,
                            "serve_page",
                            e.to_string(),
                        ),
                    }
                }
            }
        }
        Err(msg) => error(StatusCode::INTERNAL_SERVER_ERROR, "serve_page", msg),
    }
}

/// Generates a stable weak ETag from a file's size + mtime + a discriminator key. Since the
/// content comes from either the original archive or the on-disk resize cache, this is cheap and
/// lets the browser revalidate with 304 instead of re-downloading unchanged WebP/JXL/original pages.
async fn page_file_etag(path: &str, key: &str) -> Option<String> {
    let meta = tokio::fs::metadata(path).await.ok()?;
    let mtime = meta
        .modified()
        .ok()?
        .duration_since(std::time::UNIX_EPOCH)
        .ok()?
        .as_secs();
    Some(format!("W/\"{}-{}-{}\"", meta.len(), mtime, key))
}

/// The answer for a page whose own bytes cannot be decoded: a grey 600×840 SVG saying so, instead
/// of a broken-image icon the reader cannot tell apart from a network failure.
fn corrupted_page_placeholder() -> FetchedPage {
    FetchedPage {
        content_type: "image/svg+xml",
        body: crate::state::PageBody::Bytes(bytes::Bytes::from_static(CORRUPTED_PAGE_PLACEHOLDER)),
        resized: false,
        orig_size: 0,
        orig_width: 0,
        orig_height: 0,
        etag: None,
    }
}

/// The `Archive::corrupted_pages` key for a page that lives in the sidecar patch rather than in
/// the archive file: patch entry names are independent of the archive's own, so the same name can
/// exist in both, and without the prefix one bad patch page would suppress a healthy original.
fn patch_entry_key(path: &str) -> String {
    format!("patch:{path}")
}

/// Remembers one page as undecodable, keyed by its entry name, so later requests short-circuit to
/// the placeholder above instead of repeating the failed decode — the same sticky list
/// `generate_page_thumbnails` fills in bulk (see `Archive::corrupted_pages`).
async fn mark_page_corrupted(state: &AppState, id: &str, entry: &str) {
    // A quick-view page has no archive record to remember it on.
    if crate::quick_view::is_session_id(id) {
        return;
    }
    let archive_id = ArchiveId(id.to_string());
    let updated = state
        .lifecycle
        .update_archive(&archive_id, |archive| {
            if !archive.corrupted_pages.iter().any(|page| page == entry) {
                archive.corrupted_pages.push(entry.to_string());
            }
        })
        .await;
    if let Err(error) = updated {
        tracing::warn!(%id, entry, error = %error, "could not record a corrupted page");
    }
}

/// The actual per-`(archive, entry path)` work [`AppState::page_singleflight`] collapses
/// concurrent duplicate calls onto — see [`get_page`]'s own doc comment.
///
/// `is_patch` (set from the `source=patch` query param [`get_files`]'s own patch-aware URLs
/// carry) skips the corrupted-pages check and resize cache entirely — both are keyed by/scoped to
/// entries inside the archive file itself, and a patch page is a different file's content
/// (`lanrurugi_scanner::patch::read_page` reads it from the sidecar `.patch.zip`, not
/// `archive_file`) that neither of those apply to.
#[allow(clippy::too_many_arguments)]
async fn fetch_page(
    state: &AppState,
    id: &str,
    path: &str,
    archive_file: &str,
    corrupted_pages: &[String],
    is_patch: bool,
    optimize: bool,
    mobile: bool,
    preview: bool,
    requested_short_edge: Option<u32>,
    client_support: ClientImageSupport,
    head_only: bool,
    jxl_threads: usize,
) -> Result<FetchedPage, String> {
    if is_patch {
        let corrupt_key = patch_entry_key(path);
        if corrupted_pages.contains(&corrupt_key) {
            return Ok(corrupted_page_placeholder());
        }
        let archive_file_owned = archive_file.to_string();
        let entry_name = path.to_string();
        let raw = match lanrurugi_core::concurrency::run_blocking(move || {
            lanrurugi_scanner::patch::read_page(
                std::path::Path::new(&archive_file_owned),
                &lanrurugi_scanner::patch::EffectivePage::Patched(entry_name),
            )
        })
        .await
        {
            Ok(Ok(raw)) => raw,
            // This one patch page cannot be extracted at all — that is the page's own damage, not
            // the patch's (a patch this broken fails `load` in `/files` first), so it is remembered
            // exactly like an archive entry that cannot be read.
            Ok(Err(lanrurugi_scanner::patch::PatchError::Archive(error)))
                if error.is_permanent() =>
            {
                mark_page_corrupted(state, id, &corrupt_key).await;
                return Ok(corrupted_page_placeholder());
            }
            Ok(Err(error)) => return Err(error.to_string()),
            Err(error) => return Err(error.to_string()),
        };
        // Patch pages never take the resize/convert path below (their bytes are served as stored),
        // so parsing the header here is the only place this page's own bytes get checked — the same
        // "cannot decode" verdict `ResizeError::Decode` gives for entries inside the archive.
        let decodable = lanrurugi_scanner::image_decode::image_reader(std::io::Cursor::new(&raw))
            .with_guessed_format()
            .map(|reader| reader.into_dimensions().is_ok())
            .unwrap_or(false);
        if !decodable {
            mark_page_corrupted(state, id, &corrupt_key).await;
            return Ok(corrupted_page_placeholder());
        }
        let content_type = image_content_type(&raw);
        let orig_size = raw.len() as u64;
        return Ok(FetchedPage {
            content_type,
            body: crate::state::PageBody::Bytes(bytes::Bytes::from(raw)),
            resized: false,
            orig_size,
            orig_width: 0,
            orig_height: 0,
            etag: None,
        });
    }

    // Short-circuits before any archive I/O — a page already known to be corrupt (flagged by
    // `generate_page_thumbnails`'s own decode attempt) is served straight from this static asset
    // every time, never re-attempting the decode that already failed once. `corrupted_pages` comes
    // from the same `Archive` fetch `get_page` already did (not a second Redis round trip here).
    // See `Archive::corrupted_pages`'s own docs for why this is keyed by entry name, not index.
    if corrupted_pages.iter().any(|p| p == path) {
        return Ok(corrupted_page_placeholder());
    }

    // `read_entry` does blocking libarchive FFI + file IO (constitution Principle III: never run
    // inline on an async worker thread) — `resize_if_over_threshold` below already goes through
    // `run_blocking` internally, this call didn't before this change.
    let archive_file_owned = archive_file.to_string();
    let entry_path = path.to_string();
    let read = lanrurugi_core::concurrency::run_blocking(move || {
        lanrurugi_scanner::archive_format::read_entry(
            std::path::Path::new(&archive_file_owned),
            &entry_path,
        )
    })
    .await;
    let raw = match read {
        Ok(Ok(raw)) => raw,
        // The entry itself cannot be extracted — that is this page's own damage, not the
        // container's, so remember it and answer with the placeholder from now on.
        Ok(Err(error)) if error.is_permanent() => {
            mark_page_corrupted(state, id, path).await;
            return Ok(corrupted_page_placeholder());
        }
        Ok(Err(error)) => return Err(error.to_string()),
        Err(error) => return Err(error.to_string()),
    };
    // Refcounted from here on: the resize call needs to hand the bytes to a blocking task while
    // this function may still have to serve them (the unchanged and the failed-conversion paths),
    // and cloning a `Vec` for that would copy the whole page.
    let raw = bytes::Bytes::from(raw);
    render_raw_page(
        state,
        id,
        path,
        archive_file,
        raw,
        optimize,
        mobile,
        preview,
        requested_short_edge,
        client_support,
        head_only,
        jxl_threads,
    )
    .await
}

/// The resize/encode parameters one page request gets from the settings and its own flags.
struct EncodeSettings {
    enable_resize: bool,
    threshold: i64,
    max_short_edge: u32,
    quality: i64,
}

async fn encode_settings(
    state: &AppState,
    preview: bool,
    mobile: bool,
    requested_short_edge: Option<u32>,
) -> Result<EncodeSettings, String> {
    let mut conn = state.redis.config.get().await.map_err(|e| e.to_string())?;
    // Only the three fields this path reads: the config hash carries every setting in the app, and
    // `HGETALL` would allocate a `String` pair for each of them on every single page request.
    let (enable_resize, threshold, quality): (Option<String>, Option<String>, Option<String>) =
        conn.hmget(
            CONFIG_KEY,
            &["enableresize", "sizethreshold", "readerquality"],
        )
        .await
        .unwrap_or((None, None, None));
    let enable_resize = crate::settings::stored_bool("enableresize", enable_resize.as_deref());
    let threshold: i64 = threshold
        .and_then(|v| v.parse().ok())
        .unwrap_or(DEFAULT_SIZE_THRESHOLD);
    let quality: i64 = quality
        .and_then(|v| v.parse().ok())
        .unwrap_or(DEFAULT_READER_QUALITY);
    // Mobile pages use a much lower threshold, and a smaller pixel dimension cap. Quality is
    // intentionally NOT lowered: 85 is the user-accepted minimum and the visual difference on a
    // phone screen is not worth lowering it. Reducing dimensions is where the bandwidth win is.
    // Preview/tiny variants always force re-encode and use an even smaller cap; they are only a
    // transient placeholder, so the UI never reports their size/dimensions as final.
    let effective_threshold = if preview {
        0
    } else if mobile {
        threshold.min(150)
    } else {
        threshold
    };
    let effective_max_short_edge = if preview {
        lanrurugi_scanner::resize::MAX_LONG_EDGE_PREVIEW
    } else if let Some(requested) = requested_short_edge {
        requested
    } else if mobile {
        lanrurugi_scanner::resize::MAX_SHORT_EDGE_MOBILE
    } else {
        lanrurugi_scanner::resize::MAX_SHORT_EDGE_DESKTOP
    };
    // Preview quality can be lower than the final 85: it is only a transient fast placeholder, so
    // a small, quick file matters more than preserving every detail. The final page still uses 85.
    let effective_quality = if preview { quality.min(35) } else { quality };
    Ok(EncodeSettings {
        enable_resize,
        threshold: effective_threshold,
        max_short_edge: effective_max_short_edge,
        quality: effective_quality,
    })
}

/// 038: a rendering of `path` already in the conversion cache, found without the page's original
/// bytes — quick view keeps only a few originals, so a page read earlier is served from here
/// rather than fetched from the site again. Tries every cache key the conversion could have used.
pub(crate) async fn cached_rendering(
    state: &AppState,
    id: &str,
    path: &str,
    request: &PageRequest,
) -> Option<FetchedPage> {
    if !request.optimize {
        return None;
    }
    let settings = encode_settings(
        state,
        request.preview_variant,
        request.mobile,
        request.requested_short_edge,
    )
    .await
    .ok()?;
    let still_format = if request.client_support.jxl {
        EncodeFormat::Jxl
    } else if request.client_support.webp {
        EncodeFormat::Webp
    } else {
        return None;
    };
    // A still page converted from another format was keyed with threshold 0; one already in the
    // output format, with the threshold; an animation always as WebP with the threshold.
    let candidates = [
        (0, still_format, false),
        (settings.threshold, still_format, false),
        (settings.threshold, EncodeFormat::Webp, true),
    ];
    for (threshold, format, animated) in candidates {
        let cached = resize_cache_path(
            &state.library.temp_dir,
            id,
            path,
            threshold,
            settings.max_short_edge,
            settings.quality,
            false,
            format,
            animated,
        );
        if tokio::fs::metadata(&cached).await.is_err() {
            continue;
        }
        let dims = read_cache_dims(&cached, format).await;
        let key = if animated {
            "webp-anim"
        } else {
            format.content_type()
        };
        let etag = page_file_etag(&cached.to_string_lossy(), key).await;
        return Some(FetchedPage {
            content_type: format.content_type(),
            body: crate::state::PageBody::File(cached),
            resized: true,
            orig_size: 0,
            orig_width: dims.map(|d| d.0).unwrap_or(0),
            orig_height: dims.map(|d| d.1).unwrap_or(0),
            etag,
        });
    }
    None
}

/// Everything [`fetch_page`] does once it holds a page's original bytes: the codec choice,
/// resize, conversion cache and passthrough rules. `archive_file` only names the file a
/// passthrough page's ETag is derived from — 038's quick view passes its raw-page cache file.
#[allow(clippy::too_many_arguments)]
pub(crate) async fn render_raw_page(
    state: &AppState,
    id: &str,
    path: &str,
    archive_file: &str,
    raw: bytes::Bytes,
    optimize: bool,
    mobile: bool,
    preview: bool,
    requested_short_edge: Option<u32>,
    client_support: ClientImageSupport,
    head_only: bool,
    jxl_threads: usize,
) -> Result<FetchedPage, String> {
    let EncodeSettings {
        enable_resize,
        threshold: effective_threshold,
        max_short_edge: effective_max_short_edge,
        quality: effective_quality,
    } = encode_settings(state, preview, mobile, requested_short_edge).await?;
    // Tiny preview is NOT upscaled server-side: the small file stays small. Instead the response
    // carries the full WebP's target dimensions so the frontend can keep the img element's box
    // identical during the seamless swap.
    let preview_full_short_edge = None;

    let content_type = image_content_type(&raw);
    let source_is_jxl = content_type == "image/jxl";
    // Header-only parse (no pixel decode): the reader needs each page's box, and a passthrough page
    // never gets decoded here at all.
    let source_dims = lanrurugi_scanner::image_decode::image_reader(std::io::Cursor::new(&raw))
        .with_guessed_format()
        .ok()
        .and_then(|reader| reader.into_dimensions().ok());

    // SVG is served as-is, always, before any threshold or codec decision: browsers render it
    // natively, and nothing in this pipeline can decode it (`resize_if_over_threshold` would fail
    // in `load_from_memory`, turning a page that renders fine into a 500 — issue #114). It is also
    // why the forced-conversion threshold below never has to exclude it.
    if content_type == "image/svg+xml" {
        return Ok(serve_original_page(archive_file, path, raw, content_type).await);
    }

    // Preferred-format chain. A JXL-native page is served untouched when the browser can decode
    // JXL; every other source (and every preview/tiny request, which exists to be small) goes
    // through the re-encode path below using whichever output codec the client advertised.
    let jxl_passthrough = source_is_jxl && client_support.jxl && !preview;
    if jxl_passthrough {
        return Ok(serve_original_page(archive_file, path, raw, content_type).await);
    }

    // `None` means this client can decode neither WebP nor JXL; serve source bytes. Previews use
    // JXL when the client can decode it: measured on a real page at the preview settings (600px,
    // q35) JXL is 12 KB against WebP's 30 KB, for ~12 ms more encode time on one thread — and the
    // preview is warmed off the critical path, then encoded with several threads (see the thread
    // count chosen when `fetch_page` is called). WebP stays the fallback for JXL-less clients.
    let output_format = if preview {
        if client_support.jxl {
            Some(EncodeFormat::Jxl)
        } else if client_support.webp {
            Some(EncodeFormat::Webp)
        } else {
            None
        }
    } else if client_support.jxl {
        Some(EncodeFormat::Jxl)
    } else if client_support.webp {
        Some(EncodeFormat::Webp)
    } else {
        None
    };
    let Some(output_format) = output_format else {
        return Ok(serve_original_page(archive_file, path, raw, content_type).await);
    };

    // Animated sources must never fall through to the still-image pipeline below (it would keep
    // only the first frame) — except for the preview/tiny variant. That one exists purely as a
    // first-paint placeholder, so converting all of its frames is the worst trade available: a
    // 304-frame page costs ~10 s CPU (measured) to produce a 1-3 MB placeholder that the reader
    // swaps out as soon as the full image arrives. A single frame at the same size is a few tens of
    // KB and decodes in well under a second, so previews of animations fall through on purpose.
    // Conversion is WebP-only for now; formats without a frame-safe decoder return `None` and are
    // served as original bytes.
    if lanrurugi_scanner::animation::is_animated(content_type, &raw) && !preview {
        // A client that cannot decode the source format at all must be converted, whatever the
        // size threshold or the resize setting says: those are bandwidth heuristics, and serving
        // the original here means serving something the client cannot render. Only formats this
        // module can actually convert qualify — for the rest there is nothing better to serve.
        let client_cannot_decode_source = !client_support.can_decode(content_type, true)
            && lanrurugi_scanner::animation::is_convertible(content_type);
        if !client_support.can_decode(content_type, true) && !client_cannot_decode_source {
            tracing::warn!(
                %id,
                content_type,
                "client cannot decode this animation and this server has no decoder for it; serving the original bytes"
            );
        }
        if !client_support.webp || ((!enable_resize && !preview) && !client_cannot_decode_source) {
            return Ok(serve_original_page(archive_file, path, raw, content_type).await);
        }
        let over_threshold = client_cannot_decode_source
            || preview
            || (raw.len() / 1024) as i64 > effective_threshold;
        if !over_threshold {
            return Ok(serve_original_page(archive_file, path, raw, content_type).await);
        }
        if head_only {
            // Mirror the converter's own value gate: only a source *already in the output codec*
            // needs the 20% downscale to justify a re-encode (see
            // `MIN_ANIMATION_DOWNSCALE_PERCENT`'s own note — "a GIF is worth converting even at its
            // own size, because GIF's per-frame coding is far worse than WebP's"). Applying that
            // gate to every animation made HEAD answer "served as-is" for a 10 MB GIF while the GET
            // happily converted it, so the file-info bar described a page that was never sent
            // (real report, 2026-11-04).
            let source_short = source_dims.map(|(w, h)| w.min(h)).unwrap_or(0);
            let source_is_output_codec = content_type == EncodeFormat::Webp.content_type();
            let worth_it = !source_is_output_codec
                || source_short == 0
                || (effective_max_short_edge as u64) * 100 < (source_short as u64) * 80;
            if !client_cannot_decode_source && !worth_it {
                return Ok(serve_original_page(archive_file, path, raw, content_type).await);
            }
            // Same rule as the still path: when this variant is already cached, answer with the
            // cached file itself. A HEAD never sends a body, and the response builder stats a
            // `File` body to emit `x-lrr-served-size` — which is what lets the file-info bar show
            // the converted weight *and* the original one. Reporting the cached size as
            // `orig_size` instead would have relabelled the 10 MB source as 3 MB.
            let cached = resize_cache_path(
                &state.library.temp_dir,
                id,
                path,
                effective_threshold,
                effective_max_short_edge,
                effective_quality,
                false,
                EncodeFormat::Webp,
                true,
            );
            if tokio::fs::metadata(&cached).await.is_ok() {
                let dims = read_cache_dims(&cached, EncodeFormat::Webp).await;
                let etag = page_file_etag(&cached.to_string_lossy(), "webp-anim").await;
                return Ok(FetchedPage {
                    content_type: EncodeFormat::Webp.content_type(),
                    body: crate::state::PageBody::File(cached),
                    resized: true,
                    orig_size: raw.len() as u64,
                    orig_width: dims.map(|d| d.0).unwrap_or(0),
                    orig_height: dims.map(|d| d.1).unwrap_or(0),
                    etag,
                });
            }
            return Ok(metadata_only(
                EncodeFormat::Webp.content_type(),
                raw.len() as u64,
                source_dims,
                true,
            ));
        }

        let cache_path = resize_cache_path(
            &state.library.temp_dir,
            id,
            path,
            effective_threshold,
            effective_max_short_edge,
            effective_quality,
            false,
            EncodeFormat::Webp,
            true,
        );
        // Cache hit: stream the finished file rather than reading it into memory first.
        if tokio::fs::metadata(&cache_path).await.is_ok() {
            let dims = read_cache_dims(&cache_path, EncodeFormat::Webp).await;
            let etag = page_file_etag(&cache_path.to_string_lossy(), "webp-anim").await;
            return Ok(FetchedPage {
                content_type: EncodeFormat::Webp.content_type(),
                body: crate::state::PageBody::File(cache_path.clone()),
                resized: true,
                orig_size: raw.len() as u64,
                orig_width: dims.map(|d| d.0).unwrap_or(0),
                orig_height: dims.map(|d| d.1).unwrap_or(0),
                etag,
            });
        }

        // One conversion at a time per permit: even streamed, an animated conversion holds a whole
        // frame's buffers plus libwebp's encoder state, and the reader fires the tiny placeholder,
        // the full page and neighbour prefetches at the same page at once.
        let _conversion_permit = match animated_conversion_semaphore().acquire_owned().await {
            Ok(permit) => permit,
            Err(_) => return Err("animated conversion semaphore closed".to_string()),
        };

        let converted = lanrurugi_scanner::animation::convert_to_animated_webp(
            raw.clone(),
            content_type,
            effective_quality as u8,
            effective_max_short_edge,
            if preview {
                Some(lanrurugi_scanner::resize::MAX_LONG_EDGE_PREVIEW)
            } else {
                None
            },
        )
        .await;
        return match converted {
            Ok(Some(animated)) => {
                write_page_cache(
                    &cache_path,
                    EncodeFormat::Webp,
                    &animated.bytes,
                    animated.orig_width,
                    animated.orig_height,
                )
                .await;
                let etag = page_file_etag(&cache_path.to_string_lossy(), "webp-anim").await;
                Ok(FetchedPage {
                    content_type: EncodeFormat::Webp.content_type(),
                    body: crate::state::PageBody::Bytes(bytes::Bytes::from(animated.bytes)),
                    resized: true,
                    orig_size: raw.len() as u64,
                    orig_width: animated.orig_width,
                    orig_height: animated.orig_height,
                    etag,
                })
            }
            Ok(None) => Ok(serve_original_page(archive_file, path, raw, content_type).await),
            Err(error) => {
                // A decode failure is the page's own bytes being unreadable; anything else (encoder
                // out of memory, worker gone) is worth retrying on the next request. Only claim the
                // page when the client could not have rendered the original either — otherwise the
                // unchanged bytes are still a better answer than a placeholder.
                if client_cannot_decode_source
                    && matches!(
                        &error,
                        lanrurugi_scanner::animation::AnimationError::GifDecode(_)
                            | lanrurugi_scanner::animation::AnimationError::WebpDecode(_)
                            | lanrurugi_scanner::animation::AnimationError::JxlDecode(_)
                    )
                {
                    mark_page_corrupted(state, id, path).await;
                    return Ok(corrupted_page_placeholder());
                }
                tracing::warn!(
                    %id,
                    path = %path,
                    error = %error,
                    "animated WebP conversion failed; serving original animation"
                );
                Ok(serve_original_page(archive_file, path, raw, content_type).await)
            }
        };
    }

    // The client's preferred codec wins over the source format even below the byte threshold (the
    // reader's `jxl > webp > source` chain) — the threshold only still decides whether an *already
    // matching* page is worth recompressing, since re-encoding a page that is already in the target
    // format could only lose a generation of quality. SVG never reaches this point (see above).
    let already_in_target_format = content_type == output_format.content_type();
    let effective_threshold_for_output = if already_in_target_format {
        effective_threshold
    } else {
        0
    };

    // Formats browsers render natively — BMP included (Chrome/Firefox/Edge all decode it; it just
    // wastes bandwidth, so it still goes through the *threshold-based* resize path like any other
    // renderable format). JXL input is decoded through the registered image hook and then
    // re-encoded into `output_format`. SVG is listed because browsers do render it, but it has
    // already returned as-is above — this pipeline has no decoder for it. Everything else
    // (TIFF/unknown — Safari-only TIFF aside, no mainstream browser) is force-converted under
    // `optimize=1` because serving those bytes as-is would just show a broken image.
    let renderable = matches!(
        content_type,
        "image/jpeg"
            | "image/png"
            | "image/gif"
            | "image/webp"
            | "image/avif"
            | "image/svg+xml"
            | "image/bmp"
    );
    // A format the client cannot render must be converted — and only this server can say whether
    // that is possible at all (`server_can_decode_still`): converting a page we cannot decode
    // would turn a broken-looking image into a 500. The size threshold and the resize switch are
    // bandwidth heuristics and must not apply to this case.
    //
    // A preview of an animated source arrives here too (see the animated branch above): the still
    // pipeline decodes its first frame, which is exactly what a placeholder wants.
    let client_cannot_decode = !client_support.can_decode(content_type, false);
    if client_cannot_decode && !ClientImageSupport::server_can_decode_still(content_type) {
        tracing::warn!(
            %id,
            content_type,
            "client cannot decode this page's format and this server has no decoder for it; serving the original bytes"
        );
    }
    // Never hand a format this server cannot decode to the conversion pipeline: AVIF is the case
    // (there is an AVIF *encoder* in the workspace, but no decoder), and an unknown format is the
    // other. Attempting it would turn a page the browser may well render into a 500.
    if !ClientImageSupport::server_can_decode_still(content_type) {
        return Ok(serve_original_page(archive_file, path, raw, content_type).await);
    }
    let force_convert = !renderable
        || (client_cannot_decode && ClientImageSupport::server_can_decode_still(content_type));

    // `optimize` is the per-request contract (set by `/files`'s own generated URLs); without it,
    // serve the original bytes. A renderable page with resize disabled also passes through.
    if !optimize || (!enable_resize && renderable && !force_convert) {
        return Ok(serve_original_page(archive_file, path, raw, content_type).await);
    }

    // Byte-size check first (no decode needed) — under-threshold *renderable* pages pass through
    // untouched; a forced conversion skips this gate entirely. The `> 0` guard mirrors
    // `resize_if_over_threshold`'s own: a zero threshold means "always convert", and without it
    // this gate would instead read as "anything under 1 KB passes through" (raw bytes are divided
    // by 1024, so a sub-kilobyte page is 0 KB and satisfies `<= 0`) — caught live on a 160-byte
    // JPEG that a JXL-advertising browser was served unconverted.
    if !force_convert
        && effective_threshold_for_output > 0
        && (raw.len() / 1024) as i64 <= effective_threshold_for_output
    {
        return Ok(serve_original_page(archive_file, path, raw, content_type).await);
    }

    let cache_path = resize_cache_path(
        &state.library.temp_dir,
        id,
        path,
        effective_threshold_for_output,
        effective_max_short_edge,
        effective_quality,
        false,
        output_format,
        false,
    );
    // Cache hit: the encoded bytes plus the `.dims` sidecar (original "WxH") written at encode
    // time — no re-decode of the original needed. A missing sidecar (older cache entry) just
    // degrades to zero dims in the headers. The file is streamed rather than read: one page-sized
    // buffer per concurrent reader used to live here.
    if tokio::fs::metadata(&cache_path).await.is_ok() {
        let dims = read_cache_dims(&cache_path, output_format).await;
        let etag =
            page_file_etag(&cache_path.to_string_lossy(), output_format.content_type()).await;
        return Ok(FetchedPage {
            content_type: output_format.content_type(),
            body: crate::state::PageBody::File(cache_path.clone()),
            resized: true,
            orig_size: raw.len() as u64,
            orig_width: dims.map(|d| d.0).unwrap_or(0),
            orig_height: dims.map(|d| d.1).unwrap_or(0),
            etag,
        });
    }

    // `raw` is still needed after this call regardless of which branch runs below (`Ok(Some(_))`
    // reads its length; `Ok(None)` and the error path serve it back as-is). The conversions take
    // their input by value (they `move` it into `run_blocking`), but `Bytes` clones are refcount
    // bumps, not page-sized copies.
    let orig_size = raw.len() as u64;
    let max_long_edge = if preview {
        Some(lanrurugi_scanner::resize::MAX_LONG_EDGE_PREVIEW)
    } else {
        None
    };
    if head_only {
        return Ok(metadata_only(
            output_format.content_type(),
            orig_size,
            source_dims,
            true,
        ));
    }
    // Held only around the conversion, never around a cache hit.
    let _slot = conversion_slots().acquire().await;
    let converted = if force_convert {
        lanrurugi_scanner::resize::convert_to_format_with_jxl_threads(
            raw.clone(),
            effective_quality as u8,
            effective_max_short_edge,
            max_long_edge,
            preview_full_short_edge,
            output_format,
            jxl_threads,
        )
        .await
        .map(Some)
    } else {
        lanrurugi_scanner::resize::resize_if_over_threshold_with_jxl_threads(
            raw.clone(),
            effective_quality as u8,
            effective_threshold_for_output,
            effective_max_short_edge,
            max_long_edge,
            preview_full_short_edge,
            output_format,
            jxl_threads,
        )
        .await
    };
    match converted {
        Ok(Some((resized, orig_width, orig_height))) => {
            write_page_cache(
                &cache_path,
                output_format,
                &resized,
                orig_width,
                orig_height,
            )
            .await;
            let etag =
                page_file_etag(&cache_path.to_string_lossy(), output_format.content_type()).await;
            Ok(FetchedPage {
                content_type: output_format.content_type(),
                body: crate::state::PageBody::Bytes(bytes::Bytes::from(resized)),
                resized: true,
                orig_size,
                orig_width,
                orig_height,
                etag,
            })
        }
        Ok(None) => Ok(serve_original_page(archive_file, path, raw, content_type).await),
        // A page that could not be converted is still a page: a decoder gap or a damaged file must
        // not become an error response when the original bytes are right there (a JPEG 2000 page
        // in the sYCC colour space did exactly that before the JP2 path handled it).
        Err(error) => {
            // A decode failure is the page's own bytes: the thumbnail path already treats the same
            // `image` error as "damaged" (`ThumbnailError::Decode`), so the full-size page answers
            // the same way instead of leaving a broken-image icon — and remembers it, so the
            // overview grid and every later read agree without another attempt.
            if matches!(&error, lanrurugi_scanner::resize::ResizeError::Decode(_)) {
                mark_page_corrupted(state, id, path).await;
                return Ok(corrupted_page_placeholder());
            }
            tracing::warn!(
                %id,
                path = %path,
                error = %error,
                "image conversion failed; serving the original bytes"
            );
            Ok(serve_original_page(archive_file, path, raw, content_type).await)
        }
    }
}

/// A page's metadata without its bytes: what a HEAD response needs, and what tells the reader
/// whether this page is a passthrough or something only this server can turn into a viewable image.
fn metadata_only(
    content_type: &'static str,
    orig_size: u64,
    dims: Option<(u32, u32)>,
    resized: bool,
) -> FetchedPage {
    FetchedPage {
        content_type,
        body: crate::state::PageBody::Bytes(bytes::Bytes::new()),
        resized,
        orig_size,
        orig_width: dims.map(|d| d.0).unwrap_or(0),
        orig_height: dims.map(|d| d.1).unwrap_or(0),
        etag: None,
    }
}

async fn serve_original_page(
    archive_file: &str,
    path: &str,
    raw: bytes::Bytes,
    content_type: &'static str,
) -> FetchedPage {
    let orig_size = raw.len() as u64;
    let dims = lanrurugi_scanner::image_decode::image_reader(std::io::Cursor::new(&raw))
        .with_guessed_format()
        .ok()
        .and_then(|reader| reader.into_dimensions().ok());
    let etag = page_file_etag(archive_file, path).await;
    FetchedPage {
        content_type,
        body: crate::state::PageBody::Bytes(raw),
        resized: false,
        orig_size,
        orig_width: dims.map(|d| d.0).unwrap_or(0),
        orig_height: dims.map(|d| d.1).unwrap_or(0),
        etag,
    }
}

async fn read_cache_dims(cache_path: &std::path::Path, format: EncodeFormat) -> Option<(u32, u32)> {
    tokio::fs::read_to_string(cache_path.with_extension(format!("{}.dims", format.extension())))
        .await
        .ok()
        .and_then(|s| {
            let (w, h) = s.trim().split_once('x')?;
            Some((w.parse().ok()?, h.parse().ok()?))
        })
}

/// Writes a rendered page and its `.dims` sidecar into the resize cache.
///
/// Both files go to a sibling temp path and are renamed into place: a process killed mid-write
/// (this deployment's own OOM restarts are not hypothetical) would otherwise leave a truncated
/// image at a cache key whose read path only checks that the file exists, so the broken bytes
/// would be served for as long as that key lives.
async fn write_page_cache(
    cache_path: &std::path::Path,
    format: EncodeFormat,
    bytes: &[u8],
    orig_width: u32,
    orig_height: u32,
) {
    if let Some(parent) = cache_path.parent() {
        let _ = tokio::fs::create_dir_all(parent).await;
    }
    // Sidecar first: the read path treats a missing sidecar as "zero dims", so it is the safe
    // half to have in place before the image itself appears.
    let dims_path = cache_path.with_extension(format!("{}.dims", format.extension()));
    let _ = write_atomically(&dims_path, format!("{orig_width}x{orig_height}").as_bytes()).await;
    let _ = write_atomically(cache_path, bytes).await;
}

/// Writes `contents` to a sibling temp file, then renames it over `target` — atomic on every
/// filesystem this runs on, since both paths are in the same directory.
async fn write_atomically(target: &std::path::Path, contents: &[u8]) -> std::io::Result<()> {
    let tmp = target.with_extension(format!(
        "{}.{}.tmp",
        target
            .extension()
            .and_then(|e| e.to_str())
            .unwrap_or_default(),
        uuid::Uuid::new_v4().simple()
    ));
    tokio::fs::write(&tmp, contents).await?;
    tokio::fs::rename(&tmp, target).await
}

/// Detects an image's MIME type from its magic bytes so the browser displays it inline rather
/// than triggering a download (issue #62 — `application/octet-stream` causes auto-download in
/// every browser). Falls back to `application/octet-stream` for truly unrecognized content.
///
/// `pub(crate)` — also used by `download_queue.rs`'s own comparison-sample page-image endpoint
/// (issue #77), which needs the exact same "show inline, don't download" behavior for a page
/// pulled from a not-yet-cataloged staged download, not just an already-cataloged archive.
pub(crate) fn image_content_type(raw: &[u8]) -> &'static str {
    // JXL bare codestreams are only two bytes (`FF 0A`), so the old blanket `< 8` guard can no
    // longer be the first thing checked. Each branch below still length-checks only what it
    // actually indexes.
    if raw.len() < 2 {
        return "application/octet-stream";
    }
    // JPEG must be checked before the JXL codestream signature: both start with `FF`, but only
    // JPEG has `D8` as the second byte.
    if &raw[..2] == b"\xFF\xD8" {
        "image/jpeg"
    } else if raw.len() >= 2 && &raw[..2] == b"\xFF\x0A" {
        // Bare JPEG XL codestream signature.
        "image/jxl"
    } else if raw.len() >= 12 && &raw[..12] == b"\x00\x00\x00\x0CJXL \x0D\x0A\x87\x0A" {
        // ISO-BMFF container box signature used by `.jxl` files.
        "image/jxl"
    } else if raw.len() >= 8 && &raw[..8] == b"\x89PNG\r\n\x1A\n" {
        "image/png"
    } else if raw.len() >= 4 && &raw[..4] == b"GIF8" {
        "image/gif"
    } else if raw.len() >= 12 && &raw[..4] == b"RIFF" && &raw[8..12] == b"WEBP" {
        "image/webp"
    } else if raw.len() >= 2 && &raw[..2] == b"BM" {
        "image/bmp"
    } else if raw.len() >= 12
        && &raw[4..8] == b"ftyp"
        && (&raw[8..12] == b"avif" || &raw[8..12] == b"avis")
    {
        "image/avif"
    } else if raw.len() >= 12
        && &raw[4..8] == b"ftyp"
        && matches!(&raw[8..12], b"heic" | b"heix" | b"hevc" | b"mif1" | b"msf1")
    {
        // HEIC/HEIF: only Safari 17+ renders it and this server cannot decode it, so the reader
        // needs the format named to explain itself rather than serve an opaque blob.
        "image/heic"
    } else if raw.len() >= 4 && ((&raw[..4] == b"II*\0") || (&raw[..4] == b"MM\0*")) {
        "image/tiff"
    } else if (raw.len() >= 12 && &raw[..12] == b"\x00\x00\x00\x0CjP  \r\n\x87\n")
        || (raw.len() >= 4 && &raw[..4] == b"\xFF\x4F\xFF\x51")
    {
        // JPEG 2000: the JP2 signature box, or a bare codestream's SOC/SIZ marker pair.
        "image/jp2"
    } else if raw.starts_with(b"<svg") || raw.starts_with(b"<?xml") {
        "image/svg+xml"
    } else {
        "application/octet-stream"
    }
}

/// `GET /archives/{id}/files` — lists page URLs (verified: `api-archive#get_file_list`). Since
/// LANrurugi extracts pages on demand rather than pre-extracting to a cache directory, there's no
/// separate background "extract" job to report here (`job` is always `0`) — pages are simply
/// available immediately via `/archives/{id}/page`.
///
/// Merges in a sidecar `.patch.zip`'s own pages, if one exists (`lanrurugi_scanner::patch`,
/// issue #77's own follow-on design) — a URL for a patch-sourced page carries `&source=patch` so
/// [`get_page`] knows to read it from the patch zip instead of the archive file itself; every
/// other consumer of page URLs (OPDS, `pagecount`, the scan health-check) still calls
/// `archive_format::list_pages` directly and never sees patched pages at all (confirmed design —
/// patches are a reader-facing-only concept, not part of the archive's own catalogued state).
pub(crate) async fn get_files(
    State(state): State<AppState>,
    auth: Option<axum::extract::Extension<crate::auth_context::AuthContext>>,
    Path(id): Path<lanrurugi_core::ids::ArchiveId>,
) -> Response {
    match list_files(&state, auth.as_deref(), &id).await {
        Ok(value) => axum::Json(value).into_response(),
        Err(response) => *response,
    }
}

/// [`get_files`]'s answer for one archive, or the error response it would give. Also what
/// `GET /tankoubons/{id}/files` returns per member (039 follow-up: a reader opening a long
/// tankoubon used to ask for every member separately before showing a page).
pub(crate) async fn list_files(
    state: &AppState,
    auth: Option<&crate::auth_context::AuthContext>,
    id: &lanrurugi_core::ids::ArchiveId,
) -> Result<serde_json::Value, Box<Response>> {
    // A tankoubon has no file of its own; asking for one read its record as an archive and failed
    // with a 500.
    if lanrurugi_storage::repository::is_tank_id(id.as_str()) {
        return Err(Box::new(crate::common::coded_error(
            StatusCode::BAD_REQUEST,
            "get_file_list",
            "tankoubon",
            format!("{id} is a tankoubon: its pages are at /api/tankoubons/{id}/files"),
        )));
    }
    if read_denied(state, auth, id).await {
        return Err(Box::new(not_found(
            "get_file_list",
            format!("{id} does not exist."),
        )));
    }
    let archive = match state.repos.archives.get(id).await {
        Ok(Some(a)) => a,
        Ok(None) => {
            return Err(Box::new(not_found(
                "get_file_list",
                format!("{id} does not exist."),
            )))
        }
        Err(e) => {
            return Err(Box::new(error(
                StatusCode::INTERNAL_SERVER_ERROR,
                "get_file_list",
                e.to_string(),
            )))
        }
    };
    // Same window as `serve_page`: a download/upload is catalogued with an empty `file` and only
    // gets its real path after the move. Answering "still being ingested" beats a 500 whose
    // message ("unsupported archive extension") describes an implementation detail.
    if archive.file.trim().is_empty() {
        return Err(Box::new(error(
            StatusCode::CONFLICT,
            "get_file_list",
            "this archive is still being ingested; try again in a moment".to_string(),
        )));
    }
    let archive_file = archive.file.clone();
    let archive_path = std::path::Path::new(&archive_file);
    // `optimize=1` is stamped on every generated URL — the reader then gets whatever
    // `fetch_page` decides is best for its advertised capabilities (JXL-native passthrough,
    // WebP re-encode, or original bytes), while a caller hitting the same URL without the param
    // gets the original bytes.
    let opt_suffix = "&optimize=1";
    // Reading the archive's directory (and a patch's) blocks: off the async workers, so a batch of
    // listings does not stall every other request.
    let listed = {
        let path = archive_file.clone();
        let blake3 = archive.blake3.clone();
        tokio::task::spawn_blocking(move || {
            let path = std::path::Path::new(&path);
            lanrurugi_scanner::archive_format::list_pages(path).map(|pages| {
                let checked = lanrurugi_scanner::patch::effective_pages_checked(
                    path,
                    &pages,
                    blake3.as_deref(),
                );
                (pages.len(), checked)
            })
        })
        .await
        .map_err(|e| {
            error(
                StatusCode::INTERNAL_SERVER_ERROR,
                "get_file_list",
                e.to_string(),
            )
        })?
    };
    match listed {
        Ok((own_count, (effective, patch_error))) => {
            // Opening an archive is the one moment every read passes through: a file that now lists
            // its pages is no longer damaged, whatever an earlier scan or read concluded. The count
            // is the archive's own — a patch's pages are merged in below, not stored on the record.
            let own_pages = own_count as u32;
            if own_pages == 0 {
                // The container opened but holds nothing: the reader has nothing to show, so this
                // is damage like any other, and the damaged list should say so.
                crate::integrity_scan::note_damage(
                    state,
                    &archive,
                    crate::integrity_scan::Problem::NoPages,
                    "the container lists no pages".to_string(),
                )
                .await;
            } else {
                crate::integrity_scan::note_readable(state, &archive, own_pages).await;
            }
            let pages: Vec<serde_json::Value> = effective
                .iter()
                .map(|p| match p {
                    lanrurugi_scanner::patch::EffectivePage::Original(name) => {
                        json!({ "url": format!("/api/archives/{id}/page?path={name}{opt_suffix}"), "is_patch": false })
                    }
                    lanrurugi_scanner::patch::EffectivePage::Patched(name) => {
                        json!({ "url": format!("/api/archives/{id}/page?path={name}&source=patch{opt_suffix}"), "is_patch": true })
                    }
                })
                .collect();
            // A patch that cannot be read is reported here, once, while the archive itself is
            // untouched: the reader gets the reason and the pages that used to be patched (so it
            // can hide bookmarks/stamps sitting on them), and the record's progress and chapter
            // markers are shifted past the pages that no longer exist.
            let patch_damage = match patch_error {
                Some(error) => {
                    crate::patch_provenance::report_damage(
                        state,
                        &archive,
                        &error,
                        pages.len() as u32,
                    )
                    .await
                }
                None => None,
            };
            Ok(json!({ "job": 0, "pages": pages, "patch_damage": patch_damage }))
        }
        Err(e) => {
            // Likewise the moment damage shows: record it (and clear it again on the next
            // successful listing) so the damaged list, the library badge and `is:damaged` learn
            // about a file nobody has scanned.
            if e.is_permanent() {
                use lanrurugi_scanner::archive_format::ArchiveFormatError;
                let missing = matches!(&e, ArchiveFormatError::Io(io) if io.kind() == std::io::ErrorKind::NotFound)
                    || !archive_path.exists();
                let problem = if missing {
                    crate::integrity_scan::Problem::Missing
                } else {
                    crate::integrity_scan::Problem::Unreadable
                };
                crate::integrity_scan::note_damage(state, &archive, problem, e.to_string()).await;
            }
            Err(Box::new(unreadable_archive_response(
                "get_file_list",
                id,
                archive_path,
                &e,
            )))
        }
    }
}

/// A file that cannot be read the same way however often it is retried (truncated, not an archive,
/// gone) answers 422 with a `code` the reader shows and never retries; only a momentary I/O failure
/// stays a 500 (#290). The cause is logged once, which is also the one diagnostics event.
pub(crate) fn unreadable_archive_response(
    operation: &str,
    id: &lanrurugi_core::ids::ArchiveId,
    path: &std::path::Path,
    e: &lanrurugi_scanner::archive_format::ArchiveFormatError,
) -> Response {
    use lanrurugi_scanner::archive_format::ArchiveFormatError;
    let missing = matches!(e, ArchiveFormatError::Io(io) if io.kind() == std::io::ErrorKind::NotFound)
        || !path.exists();
    let code = if missing {
        "archive_missing"
    } else if e.is_permanent() {
        "archive_corrupted"
    } else {
        return error(StatusCode::INTERNAL_SERVER_ERROR, operation, e.to_string());
    };
    tracing::warn!(archive = %id, file = %path.display(), code, error = %e, "archive cannot be read");
    coded_error(
        StatusCode::UNPROCESSABLE_ENTITY,
        operation,
        code,
        e.to_string(),
    )
}

#[derive(Debug, Deserialize)]
pub struct PageDimensionsParams {
    /// How many pages, from the start of the reader's page list, to answer for.
    count: usize,
}

/// `GET /archives/{id}/page-dimensions?count=N` — natural pixel width/height for the first `N`
/// pages, in the same order as `/files`'s own `pages` array (patch pages included), so the
/// infinite-scroll reader can reserve each unloaded page's height before jumping to a resume
/// position. Additive to `/files` rather than folded into it: its other callers never need sizes.
/// Answered from the cache in [`crate::page_dimensions`]; only pages never measured open the file.
async fn get_page_dimensions(
    State(state): State<AppState>,
    auth: Option<axum::extract::Extension<crate::auth_context::AuthContext>>,
    Path(id): Path<lanrurugi_core::ids::ArchiveId>,
    Query(params): Query<PageDimensionsParams>,
) -> Response {
    if read_denied(&state, auth.as_deref(), &id).await {
        return not_found("get_page_dimensions", format!("{id} does not exist."));
    }
    let archive = match state.repos.archives.get(&id).await {
        Ok(Some(a)) => a,
        Ok(None) => return not_found("get_page_dimensions", format!("{id} does not exist.")),
        Err(e) => {
            return error(
                StatusCode::INTERNAL_SERVER_ERROR,
                "get_page_dimensions",
                e.to_string(),
            )
        }
    };
    match crate::page_dimensions::first_pages(
        &state,
        id.as_str(),
        &archive.file,
        archive.blake3.as_deref(),
        params.count,
    )
    .await
    {
        Ok(dimensions) => {
            let json_dims: Vec<serde_json::Value> = dimensions
                .into_iter()
                .map(|dim| match dim {
                    Some((width, height)) => json!({ "width": width, "height": height }),
                    None => serde_json::Value::Null,
                })
                .collect();
            axum::Json(json!({ "dimensions": json_dims })).into_response()
        }
        Err(e) => error(StatusCode::INTERNAL_SERVER_ERROR, "get_page_dimensions", e),
    }
}

/// `POST /archives/{id}/files/thumbnails` — generates a thumbnail for every page missing one.
/// Pages are decoded on demand rather than cached, so this always completes synchronously
/// (verified contract's `202`/background-job path is for legacy's pre-extraction step, which
/// LANrurugi's on-demand page serving doesn't need).
async fn generate_page_thumbnails(
    State(state): State<AppState>,
    Path(id): Path<lanrurugi_core::ids::ArchiveId>,
) -> Response {
    let archive = match state.repos.archives.get(&id).await {
        Ok(Some(a)) => a,
        Ok(None) => return not_found("generate_page_thumbnails", format!("{id} does not exist.")),
        Err(e) => {
            return error(
                StatusCode::INTERNAL_SERVER_ERROR,
                "generate_page_thumbnails",
                e.to_string(),
            )
        }
    };

    let pages =
        match lanrurugi_scanner::archive_format::list_pages(std::path::Path::new(&archive.file)) {
            Ok(p) => p,
            Err(e) => {
                return error(
                    StatusCode::INTERNAL_SERVER_ERROR,
                    "generate_page_thumbnails",
                    e.to_string(),
                )
            }
        };

    let thumb_settings = match state.redis.config.get().await {
        Ok(mut conn) => lanrurugi_scanner::thumbnail::read_settings(&mut conn).await,
        Err(e) => {
            return error(
                StatusCode::INTERNAL_SERVER_ERROR,
                "generate_page_thumbnails",
                e.to_string(),
            )
        }
    };

    // `ArchiveId` validates nothing, and the id below is joined into `thumb_dir` — derive the
    // path from the rebuilt 40-hex form (see `canonical_archive_id`), never from the request
    // string, so nothing that could carry a separator reaches the filesystem.
    let Some(canonical_id) = canonical_archive_id(id.as_str()) else {
        return not_found("generate_page_thumbnails", "Archive not found.");
    };

    let shard = &canonical_id[0..2];
    // Every missing page's thumbnail is generated in one batch, spread across the shared capped
    // rayon pool, instead of one page at a time each paying its own `spawn_blocking` round-trip
    // (constitution Principle III). The archive is read in a handful of forward passes rather than
    // once per page — `generate_sync` re-lists and rescans from the first entry every time, which
    // made this O(pages²) archive IO on the overview grid.
    let jobs: Vec<lanrurugi_scanner::thumbnail::PageThumbnailJob> = pages
        .iter()
        .enumerate()
        .filter_map(|(i, _)| {
            let output = state
                .library
                .thumb_dir
                .join(shard)
                .join(canonical_id.as_str())
                .join(format!("{}.{}", i + 1, thumb_settings.format.extension()));
            (!output.exists()).then(|| lanrurugi_scanner::thumbnail::PageThumbnailJob {
                page: i + 1,
                output,
            })
        })
        .collect();
    let page_indices: Vec<usize> = jobs.iter().map(|job| job.page).collect();

    let results = match lanrurugi_scanner::thumbnail::generate_batch_in_one_pass(
        std::path::PathBuf::from(&archive.file),
        pages.clone(),
        jobs,
        thumb_settings.format,
        thumb_settings.quality,
    )
    .await
    {
        Ok(results) => results,
        Err(e) => {
            return error(
                StatusCode::INTERNAL_SERVER_ERROR,
                "generate_page_thumbnails",
                e.to_string(),
            )
        }
    };

    // Newly-discovered corrupt pages this pass — collected rather than saved one at a time so a
    // failure partway through doesn't leave `archive` and its persisted record diverging, and so
    // the common case (no corrupt pages found) never touches the archive record at all.
    let mut newly_corrupted: Vec<String> = Vec::new();
    for (page, result) in page_indices.into_iter().zip(results) {
        let Err(e) = result else { continue };
        let entry_name = &pages[page - 1];
        tracing::warn!(%id, page, error = %e, "page thumbnail generation failed");
        // Only an actual image-decode failure means *this page's bytes* are corrupt — an I/O
        // error writing the thumbnail file, a failed blocking-task join, etc. say nothing
        // about the page itself and must not get it wrongly marked corrupted (which would
        // make the reader serve a placeholder for a perfectly good page forever, since
        // `heal`-style fields are sticky by design — see `Archive::corrupted_pages`'s docs).
        if matches!(e, lanrurugi_scanner::thumbnail::ThumbnailError::Decode(_))
            && !archive.corrupted_pages.contains(entry_name)
            && !newly_corrupted.contains(entry_name)
        {
            newly_corrupted.push(entry_name.clone());
        }
    }
    if !newly_corrupted.is_empty() {
        // Added to the list as it is now: the generation above took a while.
        let added = state
            .lifecycle
            .update_archive(&id, |a| {
                for page in newly_corrupted {
                    if !a.corrupted_pages.contains(&page) {
                        a.corrupted_pages.push(page);
                    }
                }
            })
            .await;
        if let Err(e) = added {
            tracing::warn!(%id, error = %e, "failed to persist newly-detected corrupted pages");
        }
    }

    axum::Json(json!({
        "operation": "generate_page_thumbnails",
        "success": 1,
        "message": "Thumbnails generated.",
    }))
    .into_response()
}

/// `GET /api/archives/{id}/thumbnails?from=N&count=M`
///
/// Returns paginated page-metadata so the overview grid can load incrementally
/// instead of rendering every cell at once (issue #71). Each entry carries the
/// resolved `arcId` + `localPage` so the frontend can build the correct thumbnail
/// URL even for a Tankoubon whose pages span multiple member archives, and the page's entry `name`
/// in its archive (patch pages included) for the overview's file-name view.
#[derive(Debug, Deserialize)]
struct PageThumbnailsQuery {
    from: Option<u32>,
    count: Option<u32>,
}

async fn get_page_thumbnails(
    State(state): State<AppState>,
    auth: Option<axum::extract::Extension<crate::auth_context::AuthContext>>,
    Path(id): Path<String>,
    Query(q): Query<PageThumbnailsQuery>,
) -> Response {
    let from = q.from.unwrap_or(1).max(1);
    let count = q.count.unwrap_or(60).min(100);

    // Tankoubon: resolve global pages across member archives
    if id.starts_with("TANK_") {
        let tank_id = TankId(id.clone());
        let tank = match state.repos.groupings.get(&tank_id).await {
            Ok(Some(t)) => t,
            Ok(None) => return not_found("get_page_thumbnails", format!("{id} does not exist.")),
            Err(e) => {
                return error(
                    StatusCode::INTERNAL_SERVER_ERROR,
                    "get_page_thumbnails",
                    e.to_string(),
                )
            }
        };

        let mut total = 0u32;
        let mut member_page_counts: Vec<(ArchiveId, u32, Archive)> = Vec::new();
        for member_id in &tank.archives {
            // A Tankoubon can contain a mix of guest-visible and admin-only members; a guest must
            // not get thumbnails (or even a page-count contribution) for the hidden ones.
            if read_denied(&state, auth.as_deref(), member_id).await {
                continue;
            }
            if let Ok(Some(archive)) = state.repos.archives.get(member_id).await {
                let pc = archive.pagecount;
                member_page_counts.push((member_id.clone(), pc, archive));
                total += pc;
            }
        }

        // `count` is a query parameter, so no `with_capacity` from it — same reasoning as
        // `batch_delete_archives`.
        let mut pages: Vec<serde_json::Value> = Vec::new();
        let end = (from + count - 1).min(total);
        let mut global = 1u32;
        for (arc_id, pc, archive) in &member_page_counts {
            let member_start = global;
            let member_end = global + pc - 1;
            global += pc;

            let overlap_start = member_start.max(from);
            let overlap_end = member_end.min(end);
            if overlap_start > overlap_end {
                continue;
            }
            let names = effective_page_names(archive).await.unwrap_or_default();
            for gp in overlap_start..=overlap_end {
                let local_page = gp - member_start + 1;
                pages.push(serde_json::json!({
                    "page": gp,
                    "arcId": arc_id,
                    "localPage": local_page,
                    "name": names.get(local_page as usize - 1),
                }));
                if pages.len() >= count as usize {
                    break;
                }
            }
            if pages.len() >= count as usize {
                break;
            }
        }

        return axum::Json(serde_json::json!({ "pages": pages, "total": total })).into_response();
    }

    // Regular archive
    let archive_id = ArchiveId(id);
    if read_denied(&state, auth.as_deref(), &archive_id).await {
        return not_found(
            "get_page_thumbnails",
            format!("{archive_id} does not exist."),
        );
    }
    let archive = match state.repos.archives.get(&archive_id).await {
        Ok(Some(a)) => a,
        Ok(None) => {
            return not_found(
                "get_page_thumbnails",
                format!("{archive_id} does not exist."),
            )
        }
        Err(e) => {
            return error(
                StatusCode::INTERNAL_SERVER_ERROR,
                "get_page_thumbnails",
                e.to_string(),
            )
        }
    };

    // The effective (patch-merged) page count, not the raw `pagecount` field — that field is
    // never patch-aware (confirmed design: patches don't touch the archive's own catalogued
    // state), so using it here would under-report the total whenever a sidecar `.patch.zip`
    // exists, leaving the overview grid unable to scroll to the patched-in pages at all. Real
    // disk I/O (`list_pages` + the patch-existence check), so run off the async reactor like every
    // other archive-format read in this file.
    let names = effective_page_names(&archive).await;
    let total = names
        .as_ref()
        .map_or(archive.pagecount, |names| names.len() as u32);
    let end = (from + count - 1).min(total);
    let pages: Vec<serde_json::Value> = (from..=end)
        .map(|p| {
            serde_json::json!({
                "page": p,
                "arcId": archive_id.0,
                "localPage": p,
                "name": names.as_ref().and_then(|names| names.get(p as usize - 1)),
            })
        })
        .collect();

    axum::Json(serde_json::json!({ "pages": pages, "total": total })).into_response()
}

/// Gives every archive stored without a `date_added:` one (its file's modification time), with the
/// search index brought along. Runs on each start: every write fills it in by itself
/// (`ArchiveRepository`), so this only meets records written by an older version or another client.
pub async fn fill_missing_date_added(state: &AppState) {
    let archives = match state.repos.archives.list_all().await {
        Ok(archives) => archives,
        Err(e) => {
            tracing::warn!(error = %e, "could not list archives to fill in date_added");
            return;
        }
    };
    let mut filled = 0usize;
    for archive in archives.iter().filter(|a| !a.tags.has_date_added()) {
        let updated = state.lifecycle.update_archive(&archive.id, |_| {}).await;
        if matches!(updated, Ok(Some(_))) {
            filled += 1;
        }
    }
    if filled > 0 {
        tracing::info!(filled, "gave archives without a date_added one");
    }
}

/// The archive's pages as the reader shows them — patch pages included — by entry name; `None`
/// when the file cannot be listed.
async fn effective_page_names(archive: &Archive) -> Option<Vec<String>> {
    let archive_file = archive.file.clone();
    let blake3 = archive.blake3.clone();
    lanrurugi_core::concurrency::run_blocking(move || {
        let path = std::path::Path::new(&archive_file);
        let original = lanrurugi_scanner::archive_format::list_pages(path).ok()?;
        Some(
            lanrurugi_scanner::patch::effective_pages(path, &original, blake3.as_deref())
                .iter()
                .map(|page| page.entry_name().to_string())
                .collect(),
        )
    })
    .await
    .ok()
    .flatten()
}

#[cfg(test)]
mod tests {
    use super::*;

    #[tokio::test]
    async fn a_followed_repack_delivers_the_whole_finished_file() {
        let dir = tempfile::tempdir().unwrap();
        let member = dir.path().join("member.cbz");
        std::fs::write(&member, vec![7u8; 300 * 1024]).unwrap();
        let cache = dir.path().join("tankoubon-ok.zip");
        let job = Repack::Tankoubon {
            tank: "TANK_follow_ok".into(),
            members: vec![crate::tankoubon_zip::MemberSource::File {
                title: "one".into(),
                path: member,
            }],
        };
        let response = follow_repack(cache.clone(), job, "attachment".into(), "application/zip");
        let body = axum::body::to_bytes(response.into_body(), usize::MAX)
            .await
            .expect("a complete body");
        assert_eq!(body.as_ref(), std::fs::read(&cache).unwrap().as_slice());
    }

    #[tokio::test]
    async fn a_failed_repack_ends_the_body_in_an_error_not_an_empty_success() {
        let dir = tempfile::tempdir().unwrap();
        let cache = dir.path().join("merged-broken.zip");
        let job = Repack::Merged {
            archive: dir.path().join("missing.zip"),
            blake3: None,
            patch: dir.path().join("missing.patch.zip"),
        };
        let started = std::time::Instant::now();
        let response = follow_repack(cache.clone(), job, "attachment".into(), "application/zip");
        let body = axum::body::to_bytes(response.into_body(), usize::MAX).await;
        assert!(
            body.is_err(),
            "a failed build must not look like a finished download"
        );
        assert!(started.elapsed() < std::time::Duration::from_secs(5));
        assert!(!cache.exists());
    }

    #[test]
    fn a_thumbnail_etag_is_stable_quoted_and_payload_dependent() {
        let a = thumbnail_etag(b"one thumbnail");
        assert_eq!(
            a,
            thumbnail_etag(b"one thumbnail"),
            "same bytes, same validator"
        );
        assert_ne!(a, thumbnail_etag(b"another thumbnail"));
        assert!(
            a.starts_with('"') && a.ends_with('"'),
            "RFC 9110 wants it quoted: {a}"
        );
        // 16 hex digits inside the quotes.
        assert_eq!(a.len(), 18);
    }

    #[test]
    fn canonical_archive_id_rebuilds_the_digits_and_rejects_anything_else() {
        let id = "da39a3ee5e6b4b0d3255bfef95601890afd80709";
        assert_eq!(canonical_archive_id(id).as_deref(), Some(id));

        // Uppercase input is normalised: every stored id is produced by our own lowercase hex
        // encoder, so the canonical form is also the one that already exists on disk.
        assert_eq!(
            canonical_archive_id("DA39A3EE5E6B4B0D3255BFEF95601890AFD80709").as_deref(),
            Some(id)
        );

        // The value handed to a path join is built from parsed bytes, so nothing that could
        // traverse (`/`, `..`, a NUL) can survive even as input.
        assert_eq!(canonical_archive_id("../../../../etc/passwd"), None);
        assert_eq!(
            canonical_archive_id("da39a3ee5e6b4b0d3255bfef95601890afd8070"),
            None
        );
    }

    #[test]
    fn is_valid_archive_id_accepts_a_real_sha1_hex_digest() {
        assert!(is_valid_archive_id(
            "da39a3ee5e6b4b0d3255bfef95601890afd80709"
        ));
    }

    #[test]
    fn is_valid_archive_id_rejects_path_traversal_and_malformed_input() {
        // Regression guard: `get_archive_thumbnail` builds a filesystem path directly from `id`
        // with no repository lookup first (unlike every other per-archive endpoint), so an
        // unvalidated `id` containing `/` or `..` could escape `thumb_dir` entirely.
        assert!(!is_valid_archive_id("../../../../etc/passwd"));
        assert!(!is_valid_archive_id("/etc/passwd"));
        assert!(!is_valid_archive_id(""));
        assert!(!is_valid_archive_id("short"));
        assert!(!is_valid_archive_id(
            "da39a3ee5e6b4b0d3255bfef95601890afd8070/"
        ));
    }

    #[test]
    fn served_page_filename_keeps_an_entry_name_that_still_matches_the_served_format() {
        assert_eq!(served_page_filename("000.jpg", "image/jpeg"), "000.jpg");
        assert_eq!(
            served_page_filename("folder/002.PNG", "image/png"),
            "002.PNG"
        );
        assert_eq!(
            served_page_filename("a\\b\\003.webp", "image/webp"),
            "003.webp"
        );
    }

    #[test]
    fn served_page_filename_uses_the_converted_format_extension() {
        // A page re-encoded through the reader's format chain must not keep claiming to be a
        // JPEG — the saved file would then fail to open in viewers that trust the extension.
        assert_eq!(served_page_filename("000.jpg", "image/webp"), "000.webp");
        assert_eq!(served_page_filename("000.jpg", "image/jxl"), "000.jxl");
        assert_eq!(
            served_page_filename("スキャン 001.jpeg", "image/webp"),
            "スキャン 001.webp"
        );
    }

    #[test]
    fn served_page_filename_appends_an_extension_when_the_entry_has_none() {
        assert_eq!(served_page_filename("page", "image/webp"), "page.webp");
    }

    #[test]
    fn served_page_filename_falls_back_to_the_verbatim_basename_for_unknown_formats() {
        assert_eq!(served_page_filename("dir/000.tif", "image/tiff"), "000.tif");
    }

    /// Spec 025 (D3, D5): while an archive is in the pending set every read endpoint answers 404
    /// exactly as for an unknown id, and neither list endpoint includes it; publishing it makes
    /// the same requests succeed at once.
    #[tokio::test]
    async fn a_pending_archive_is_unreadable_and_unlisted_until_published() {
        let Some(state) = crate::plugins::tests::test_state().await else {
            eprintln!("skipping: LANRURUGI_TEST_REDIS_URL not set");
            return;
        };
        let lock = lanrurugi_storage::test_support::RedisTestLock::acquire(
            &state.redis.archive,
            "pending_visibility",
        )
        .await;
        let dir = tempfile::tempdir().unwrap();
        let file = dir.path().join("book.zip");
        std::fs::write(&file, b"not really a zip").unwrap();
        let id = format!("{}00000000", uuid::Uuid::new_v4().simple());
        let mut archive = archive_named(&file.to_string_lossy(), "book.zip", "Pending Gate");
        archive.id = ArchiveId(id.clone());
        archive.pagecount = 1;
        state
            .repos
            .archives
            .create_or_replace(&archive)
            .await
            .unwrap();
        crate::visibility::mark_pending(&state, &id).await.unwrap();

        async fn body(resp: Response) -> String {
            let bytes = axum::body::to_bytes(resp.into_body(), usize::MAX)
                .await
                .unwrap();
            String::from_utf8_lossy(&bytes).into_owned()
        }
        let metadata = |s: &AppState| {
            get_archive_metadata(State(s.clone()), None, Path(ArchiveId(id.clone())))
        };

        let hidden = metadata(&state).await;
        assert_eq!(hidden.status(), StatusCode::NOT_FOUND);
        assert!(!body(hidden).await.contains("Pending Gate"));
        let download = download_archive(
            State(state.clone()),
            Path(ArchiveId(id.clone())),
            Query(DownloadParams { inline: false }),
            HeaderMap::new(),
        )
        .await;
        assert_eq!(download.status(), StatusCode::NOT_FOUND);
        assert!(!body(list_archives(State(state.clone())).await)
            .await
            .contains(&id));
        assert!(!body(untagged_archives(State(state.clone())).await)
            .await
            .contains(&id));

        crate::visibility::publish(&state, &id).await;
        assert_eq!(metadata(&state).await.status(), StatusCode::OK);
        assert!(body(list_archives(State(state.clone())).await)
            .await
            .contains(&id));

        let _ = state.repos.archives.delete(&ArchiveId(id.clone())).await;
        lock.release().await;
    }

    fn archive_named(file: &str, name: &str, title: &str) -> Archive {
        Archive {
            id: lanrurugi_core::ids::ArchiveId("a".repeat(40)),
            name: name.to_string(),
            title: title.to_string(),
            file: file.to_string(),
            tags: lanrurugi_core::entities::TagList::default(),
            summary: String::new(),
            arcsize: 0,
            pagecount: 0,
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

    #[test]
    fn a_hash_named_archive_downloads_under_its_title() {
        // 020 FR-019: the on-disk name is `<id>.<ext>`, and the download is still named after
        // what the user sees — the title, not the (possibly marked-up) original filename.
        let archive = archive_named(
            "/library/ab/aaaa.zip",
            "[Group] The Book [DL版]",
            "The Book",
        );
        let disposition = content_disposition_for(&archive);
        assert!(disposition.contains("filename=\"The Book.zip\""));
        assert!(disposition.contains("filename*=UTF-8''The%20Book.zip"));
    }

    #[test]
    fn a_title_with_a_path_separator_does_not_become_a_directory() {
        let archive = archive_named("/library/ab/aaaa.zip", "Fate stay night", "Fate/stay night");
        assert!(content_disposition_for(&archive).contains("filename=\"Fate_stay night.zip\""));
    }

    #[test]
    fn an_archive_without_a_title_falls_back_to_its_filename() {
        let archive = archive_named("/library/Series/Book.zip", "Book", "");
        assert!(content_disposition_for(&archive).contains("filename=\"Book.zip\""));
    }

    #[test]
    fn attachment_headers_survive_a_non_ascii_filename() {
        // The regression this guards: a hand-built `format!("attachment; filename=\"{name}\"")`
        // is not a valid header value once the name has a non-ASCII character in it, and the whole
        // response fails to build (a 500 on an otherwise fine patch/plugin export).
        let value = attachment_header("[作者] 標題 テスト.patch.zip");
        let rendered = value.to_str().expect("header value must be valid");
        assert!(rendered.starts_with("attachment; "));
        assert!(rendered.contains("filename*="));
    }

    #[test]
    fn page_disposition_is_inline_and_carries_both_filename_forms() {
        let value = page_disposition_for("000.jpg", "image/webp");
        assert!(value.starts_with("inline; "));
        assert!(value.contains("filename=\"000.webp\""));
        assert!(value.contains("filename*=UTF-8''000.webp"));
        let non_ascii = page_disposition_for("スキャン 001.jpg", "image/webp");
        assert!(non_ascii.contains("filename*=UTF-8''"));
        assert!(!non_ascii.contains("スキャン"));
    }

    #[test]
    fn thumbnail_disposition_names_the_cover_and_each_page_separately() {
        assert_eq!(
            thumbnail_disposition_for("Some Title", None, "image/webp"),
            "inline; filename=\"Some Title_t500.webp\"; \
             filename*=UTF-8''Some%20Title_t500.webp"
        );
        assert_eq!(
            thumbnail_disposition_for("Some Title", Some(3), "image/jxl"),
            "inline; filename=\"Some Title_3_t500.jxl\"; \
             filename*=UTF-8''Some%20Title_3_t500.jxl"
        );
    }

    #[test]
    fn image_content_type_detects_jpeg2000_and_heic() {
        assert_eq!(
            image_content_type(b"\x00\x00\x00\x0CjP  \r\n\x87\n\x00\x00\x00\x14ftypjp2 "),
            "image/jp2"
        );
        assert_eq!(image_content_type(b"\xFF\x4F\xFF\x51\x00\x2F"), "image/jp2");
        assert_eq!(
            image_content_type(b"\x00\x00\x00\x18ftypheic\x00\x00\x00\x00heicmif1"),
            "image/heic"
        );
    }

    #[test]
    fn image_content_type_detects_jpeg_from_magic_bytes() {
        assert_eq!(
            image_content_type(b"\xFF\xD8\xFF\xE0\x00\x10JFIF"),
            "image/jpeg"
        );
    }

    #[test]
    fn image_content_type_detects_png_from_magic_bytes() {
        assert_eq!(
            image_content_type(b"\x89PNG\r\n\x1A\n\x00\x00\x00\rIHDR"),
            "image/png"
        );
    }

    #[test]
    fn image_content_type_detects_gif_from_magic_bytes() {
        assert_eq!(image_content_type(b"GIF89a\x00\x00"), "image/gif");
    }

    #[test]
    fn image_content_type_detects_webp_from_magic_bytes() {
        let mut header = vec![0u8; 12];
        header[..4].copy_from_slice(b"RIFF");
        header[8..12].copy_from_slice(b"WEBP");
        assert_eq!(image_content_type(&header), "image/webp");
    }

    #[test]
    fn image_content_type_detects_bmp_from_magic_bytes() {
        assert_eq!(
            image_content_type(b"BM\x00\x00\x00\x00\x00\x00\x00\x00"),
            "image/bmp"
        );
    }

    #[test]
    fn image_content_type_detects_jxl_codestream_and_container() {
        // Bare codestream (`FF 0A`) is only two bytes long, so this also guards the "don't reject
        // everything shorter than the old 8-byte blanket guard" path.
        assert_eq!(image_content_type(b"\xFF\x0A"), "image/jxl");
        assert_eq!(
            image_content_type(b"\x00\x00\x00\x0CJXL \x0D\x0A\x87\x0A"),
            "image/jxl"
        );
    }

    #[test]
    fn image_content_type_prefers_jpeg_over_jxl_when_second_byte_is_d8() {
        // Both signatures begin `FF`; `FF D8` must stay JPEG.
        assert_eq!(image_content_type(b"\xFF\xD8\xFF\xE0"), "image/jpeg");
    }

    #[test]
    fn client_image_support_parses_query_header_cookie_and_accept() {
        assert_eq!(
            ClientImageSupport::from_value("jxl"),
            Some(ClientImageSupport::jxl_and_webp())
        );
        assert_eq!(
            ClientImageSupport::from_value("SOURCE"),
            Some(ClientImageSupport::source())
        );
        assert_eq!(ClientImageSupport::from_value("bogus"), None);

        let mut headers = HeaderMap::new();
        headers.insert("x-lrr-image-support", "source".parse().unwrap());
        assert_eq!(
            ClientImageSupport::from_request(&headers, Some("webp")),
            ClientImageSupport::webp(),
            "explicit query parameter wins"
        );
        assert_eq!(
            ClientImageSupport::from_request(&headers, None),
            ClientImageSupport::source()
        );

        let mut cookie_headers = HeaderMap::new();
        cookie_headers.insert(
            header::COOKIE,
            "theme=modern.css; lrr_img_support=jxl; other=1"
                .parse()
                .unwrap(),
        );
        assert_eq!(
            ClientImageSupport::from_request(&cookie_headers, None),
            ClientImageSupport::jxl_and_webp()
        );

        let mut accept_headers = HeaderMap::new();
        accept_headers.insert(
            header::ACCEPT,
            "image/avif,image/webp,image/apng,image/*,*/*;q=0.8"
                .parse()
                .unwrap(),
        );
        let from_accept = ClientImageSupport::from_request(&accept_headers, None);
        assert!(from_accept.webp, "Accept advertised WebP");
        assert!(from_accept.avif, "Accept advertised AVIF");
        assert!(!from_accept.jxl);

        // Current frontend form: an explicit capability list, authoritative over the legacy
        // "jxl implies webp" shorthand.
        let modern = ClientImageSupport::from_request(
            &HeaderMap::new(),
            Some("jxl,jxl-anim,webp,avif,avif-anim"),
        );
        assert!(modern.jxl && modern.webp && modern.avif && modern.avif_anim && modern.jxl_anim);
        // `jxl-anim` implies still support too, whether it arrives in a list or on its own.
        let jxl_sequences =
            ClientImageSupport::from_request(&HeaderMap::new(), Some("webp,jxl-anim"));
        assert!(jxl_sequences.jxl && jxl_sequences.jxl_anim);
        let jxl_sequences_alone =
            ClientImageSupport::from_request(&HeaderMap::new(), Some("jxl-anim"));
        assert!(jxl_sequences_alone.jxl && jxl_sequences_alone.jxl_anim);
        // `avif-anim` implies still support: a sequence decoder decodes stills too.
        let sequences = ClientImageSupport::from_request(&HeaderMap::new(), Some("webp,avif-anim"));
        assert!(sequences.avif && sequences.avif_anim);
        let webp_only = ClientImageSupport::from_request(&HeaderMap::new(), Some("webp"));
        assert!(!webp_only.jxl && !webp_only.avif && !webp_only.avif_anim);
    }

    #[test]
    fn client_capabilities_decide_which_formats_need_converting() {
        let modern = ClientImageSupport {
            jxl: true,
            webp: true,
            avif: true,
            avif_anim: true,
            jxl_anim: true,
        };
        // Safari: still JXL yes, JXL sequences no.
        let still_jxl_only = ClientImageSupport {
            jxl: true,
            webp: true,
            avif: true,
            avif_anim: true,
            jxl_anim: false,
        };
        // Firefox 93-112 / Safari 16.0-16.3: still AVIF yes, sequences no.
        let still_avif_only = ClientImageSupport {
            jxl: false,
            webp: true,
            avif: true,
            avif_anim: false,
            jxl_anim: false,
        };
        let webp_only = ClientImageSupport::webp();
        let bare = ClientImageSupport::source();

        // Universal formats need no capability signal at all, animated or not.
        for support in [modern, still_avif_only, still_jxl_only, webp_only, bare] {
            for content_type in [
                "image/jpeg",
                "image/png",
                "image/gif",
                "image/svg+xml",
                "image/bmp",
            ] {
                assert!(support.can_decode(content_type, false), "{content_type}");
                assert!(
                    support.can_decode(content_type, true),
                    "{content_type} (animated)"
                );
            }
        }
        assert!(modern.can_decode("image/jxl", false) && modern.can_decode("image/avif", false));
        assert!(
            modern.can_decode("image/jxl", true),
            "Chrome 155+/Firefox 158+ play JXL sequences"
        );
        assert!(!webp_only.can_decode("image/jxl", false));
        assert!(!webp_only.can_decode("image/avif", false));
        assert!(webp_only.can_decode("image/webp", false));
        assert!(
            webp_only.can_decode("image/webp", true),
            "WebP has no still/animated split"
        );
        // The two per-mode splits, in opposite directions: AVIF (old Firefox/Safari) and JXL
        // (Safari). Both are why `can_decode` takes `animated` at all.
        assert!(still_avif_only.can_decode("image/avif", false));
        assert!(!still_avif_only.can_decode("image/avif", true));
        assert!(still_jxl_only.can_decode("image/jxl", false));
        assert!(!still_jxl_only.can_decode("image/jxl", true));
        // TIFF is never renderable in a browser, whatever the client claims.
        assert!(!modern.can_decode("image/tiff", false));

        // This server can decode everything except AVIF (and unknown formats) — that asymmetry is
        // exactly why the forced conversion cannot be unconditional.
        assert!(ClientImageSupport::server_can_decode_still("image/jxl"));
        assert!(ClientImageSupport::server_can_decode_still("image/tiff"));
        assert!(ClientImageSupport::server_can_decode_still("image/jp2"));
        assert!(ClientImageSupport::server_can_decode_still("image/avif"));
        // No decoder exists for these anywhere in the workspace.
        assert!(!ClientImageSupport::server_can_decode_still("image/heic"));
        assert!(!ClientImageSupport::server_can_decode_still(
            "application/x-unknown"
        ));
    }

    #[test]
    fn thumbnail_format_order_follows_client_capabilities() {
        use lanrurugi_scanner::thumbnail::ThumbFormat;
        assert_eq!(
            thumbnail_formats_for(ClientImageSupport::jxl_and_webp()),
            vec![ThumbFormat::Jxl, ThumbFormat::Webp, ThumbFormat::Jpeg]
        );
        assert_eq!(
            thumbnail_formats_for(ClientImageSupport::webp()),
            vec![ThumbFormat::Webp, ThumbFormat::Jpeg]
        );
        assert_eq!(
            thumbnail_formats_for(ClientImageSupport::source()),
            vec![ThumbFormat::Jpeg]
        );
    }

    #[test]
    fn desired_thumbnail_format_prefers_the_configured_format_when_decodable() {
        use lanrurugi_scanner::thumbnail::ThumbFormat;
        assert_eq!(
            desired_thumbnail_format(ClientImageSupport::jxl_and_webp(), ThumbFormat::Jxl),
            ThumbFormat::Jxl
        );
        assert_eq!(
            desired_thumbnail_format(ClientImageSupport::webp(), ThumbFormat::Jxl),
            ThumbFormat::Webp
        );
        assert_eq!(
            desired_thumbnail_format(ClientImageSupport::jxl_and_webp(), ThumbFormat::Webp),
            ThumbFormat::Webp
        );
        assert_eq!(
            desired_thumbnail_format(ClientImageSupport::source(), ThumbFormat::Jpeg),
            ThumbFormat::Jpeg
        );
    }

    #[test]
    fn image_content_type_falls_back_to_octet_stream_for_unrecognized() {
        assert_eq!(
            image_content_type(b"\x00\x00\x00\x00\x00\x00\x00\x00"),
            "application/octet-stream"
        );
    }

    #[test]
    fn image_content_type_falls_back_for_too_short_input() {
        assert_eq!(image_content_type(b"\xFF"), "application/octet-stream");
    }

    #[test]
    fn a_byte_range_is_clamped_to_the_file() {
        assert_eq!(parse_byte_range("bytes=0-9", 100), Some((0, 9)));
        assert_eq!(parse_byte_range("bytes=90-", 100), Some((90, 99)));
        assert_eq!(parse_byte_range("bytes=-10", 100), Some((90, 99)));
        assert_eq!(parse_byte_range("bytes=-500", 100), Some((0, 99)));
        assert_eq!(parse_byte_range("bytes=95-500", 100), Some((95, 99)));
        assert_eq!(parse_byte_range("bytes=100-", 100), None);
        assert_eq!(parse_byte_range("bytes=5-1", 100), None);
        assert_eq!(parse_byte_range("bytes=0-1,4-5", 100), None);
        assert_eq!(parse_byte_range("seconds=0-1", 100), None);
        assert_eq!(parse_byte_range("bytes=0-", 0), None);
    }
}
