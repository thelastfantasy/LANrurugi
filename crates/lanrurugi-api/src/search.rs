//! `search` endpoint group. Shapes verified against `~/LANraragi/tools/openapi.yaml`.

use axum::extract::{Query, State};
use axum::response::{IntoResponse, Response};
use axum::routing::{delete, get};
use axum::Router;
use deadpool_redis::redis::AsyncCommands;
use futures_util::future::join_all;
use lanrurugi_search::engine::{search, SearchParams};
use serde::Deserialize;
use serde_json::json;

use crate::archives::ArchiveMetadataJson;
use crate::common::error;
use crate::AppState;

/// Resolves one search-result id to its JSON card shape — a real archive via
/// `ArchiveMetadataJson`, or (when `groupby_tanks` left a `TANK_`-prefixed id in the result set) a
/// synthetic aggregate entry shaped the same way, mirroring legacy's own `build_tank_json`
/// (`~/LANraragi/lib/LANraragi/Utils/Database.pm`) — same field names as a real archive
/// (`arcid`/`title`/`tags`/`isnew`/`pagecount`/`lastreadtime`/`size`) plus `archive_count`, so the
/// frontend can render both through one card component. Before this, a `TANK_` id here was passed
/// straight to `state.repos.archives.get`, which always returns `None` for a non-archive key —
/// silently dropping every grouped Tankoubon out of search results entirely.
pub(crate) async fn resolve_search_entry(state: &AppState, id: &str) -> Option<serde_json::Value> {
    let mode = crate::settings::read_new_badge_mode(state).await;
    resolve_search_entry_with_mode(state, id, &mode).await
}

/// [`resolve_search_entry`] for a caller that resolves a whole page of ids in one request and has
/// already read the current `newbadgemode`: reading it per card was one Redis round trip (and one
/// whole-hash lookup) per result for a value that cannot change mid-request.
pub(crate) async fn resolve_search_entry_with_mode(
    state: &AppState,
    id: &str,
    mode: &str,
) -> Option<serde_json::Value> {
    if let Some(tankid) = id.strip_prefix("TANK_").map(|_| id) {
        let grouping = state
            .repos
            .groupings
            .get(&lanrurugi_core::ids::TankId(tankid.to_string()))
            .await
            .ok()??;
        // Fetches every member archive in parallel (`join_all`), not a sequential `await`-per-
        // iteration loop — issue #66: `groupby_tanks` defaults to `true`, so this is on the
        // Library homepage's own default page-load path, and a sequential loop over a library
        // with multiple multi-volume Tankoubons could mean hundreds of serial Redis round trips
        // just to render one page of search results.
        let members = join_all(
            grouping
                .archives
                .iter()
                .map(|archive_id| state.repos.archives.get(archive_id)),
        )
        .await;

        let mut aggregate_names = Vec::new();
        let mut aggregate_isnew = false;
        let mut aggregate_pagecount: u64 = 0;
        let mut aggregate_size: u64 = 0;
        let mut latest_readtime: u64 = 0;
        // Shown when the tankoubon has no tags of its own: the members' tags once each, without
        // their `date_added:`/`timestamp:` (one per member, and not the tankoubon's).
        let mut member_tags = lanrurugi_core::entities::TagList::default();
        for a in members.into_iter().flatten().flatten() {
            aggregate_names.push(a.title.clone());
            // Per-member `effective_isnew` (not the raw flag) so a time-windowed or
            // until-finished mode also governs a Tankoubon's aggregate badge — a tank whose every
            // member's badge has lapsed no longer advertises itself as "new".
            aggregate_isnew = aggregate_isnew || crate::archives::effective_isnew(&a, mode);
            aggregate_pagecount += u64::from(a.pagecount);
            aggregate_size += a.arcsize;
            latest_readtime = latest_readtime.max(a.lastreadtime);
            member_tags.merge_from(&lanrurugi_core::entities::without_single_valued_tags(
                &a.tags.as_string(),
            ));
        }
        let shown = if grouping.tags.trim().is_empty() {
            member_tags.as_string()
        } else {
            grouping.tags.clone()
        };
        // Every tankoubon shows when it arrived, as an archive does.
        let tags = match grouping.added_at() {
            Some(added) if shown.trim().is_empty() => format!("date_added:{added}"),
            Some(added) => format!("date_added:{added}, {shown}"),
            None => shown,
        };
        let cover_format = crate::archives::thumb_settings(state).await.format;
        let cover_version =
            crate::archives::cover_version(state, grouping.tankid.as_str(), cover_format).await;
        return Some(json!({
            "cover_version": cover_version,
            "arcid": grouping.tankid,
            "title": grouping.name,
            "filename": "",
            "tags": tags,
            "summary": format!("Tankoubon containing: {}", aggregate_names.join(", ")),
            "isnew": aggregate_isnew,
            "extension": ".tank",
            "progress": grouping.progress,
            "pagecount": aggregate_pagecount,
            "lastreadtime": latest_readtime,
            "size": aggregate_size,
            "toc": [],
            "archive_count": grouping.archives.len(),
        }));
    }
    let a = state
        .repos
        .archives
        .get(&lanrurugi_core::ids::ArchiveId(id.to_string()))
        .await
        .ok()??;
    // A download or upload is catalogued before its bytes arrive (an empty `file` until the move
    // finishes). Such a record has nothing to open, so it must not appear as a card: the reader
    // would 409 and the thumbnail would fail. `download_manager::ingest` clears this by writing the
    // real path, which makes the card appear on the next query.
    if a.file.trim().is_empty() {
        return None;
    }
    search_entry_json(state, a, id, mode).await
}

/// The body of [`resolve_search_entry`] once the caller already has the archive and the current
/// `newbadgemode` — the search handlers resolve one page of up to 100 results in a row, and reading
/// the same settings field again for every one of them is a Redis round trip and a `HashMap` lookup
/// per card for a value that cannot change mid-request.
async fn search_entry_json(
    state: &AppState,
    a: lanrurugi_core::entities::Archive,
    id: &str,
    mode: &str,
) -> Option<serde_json::Value> {
    let mut json = serde_json::to_value(ArchiveMetadataJson::from(&a)).ok()?;
    let obj = json.as_object_mut()?;
    obj.insert("archive_count".into(), json!(null));
    // `ArchiveMetadataJson` carries the raw stored flag; apply the configured mode on top so the
    // badge rendering sees the *effective* value (see `archives::effective_isnew`'s docs).
    obj.insert(
        "isnew".into(),
        json!(crate::archives::effective_isnew(&a, mode)),
    );
    // Additive, not part of `ArchiveMetadataJson` itself — that struct's own shape is pinned to
    // the legacy-recorded contract (constitution Principle II), so a new field (issue #77's own
    // follow-on design — the library-grid patch badge) goes here instead, same pattern
    // `archive_count` above already established for a LANrurugi-only addition.
    obj.insert("has_patch".into(), json!(a.has_patch));
    obj.insert("has_duplicate_pages".into(), json!(a.has_duplicate_pages));
    // Only when set, so an ordinary card carries nothing extra.
    if a.title_locked {
        obj.insert("title_locked".into(), json!(true));
    }
    // #291: only when set, so an ordinary card carries nothing extra.
    if a.heal_failed_at.is_some() {
        obj.insert("damaged".into(), json!(true));
    }
    // 027: the whole-file BLAKE3, when known. Same additive pattern as `has_patch`.
    if let Some(blake3) = &a.blake3 {
        obj.insert("blake3".into(), json!(blake3));
    }
    let has_split_suggestion =
        lanrurugi_storage::archive_split_suggestions::ArchiveSplitSuggestionsRepository::new(
            state.redis.config.clone(),
        )
        .get(id)
        .await
        .ok()
        .flatten()
        .is_some();
    obj.insert("has_split_suggestion".into(), json!(has_split_suggestion));
    // Additive: which of `tags` a person typed. A card's hover tooltip marks those, and the list
    // payload is the only place it can learn them without a per-card metadata request.
    let manual_tags = a.tags.manual_names().join(", ");
    if !manual_tags.is_empty() {
        obj.insert("manual_tags".into(), json!(manual_tags));
    }
    // Additive: names the cover file, so a card can request it by version and cache it for good
    // (see `archives::cover_version`).
    let cover_format = crate::archives::thumb_settings(state).await.format;
    obj.insert(
        "cover_version".into(),
        json!(crate::archives::cover_version(state, id, cover_format).await),
    );
    Some(json)
}

/// Like [`resolve_search_entry`], but for the additive raw-archive search endpoint: additionally
/// reports the Tankoubon this archive currently belongs to — its `tankid`, its 0-based
/// `archive_index` in that Tankoubon's volume order (plus a 1-based `tank_sequence` convenience
/// alias), and a nested `tankoubon` object with that Tankoubon's own metadata. All four are
/// `null` when the archive is not a member of any Tankoubon, so a caller searching an archive
/// that is already in the library can tell both whether it exists and where it is filed.
///
/// Membership is reverse-index-backed (`GroupingRepository::for_archive`), not a full-library
/// scan. An archive can technically belong to more than one Tankoubon; this picks the
/// lexicographically smallest id so the result is deterministic across requests rather than
/// dependent on Redis set iteration order, and reports the index within that chosen Tankoubon.
async fn resolve_raw_search_entry(
    state: &AppState,
    id: &str,
    mode: &str,
) -> Option<serde_json::Value> {
    let mut entry = resolve_search_entry_with_mode(state, id, mode).await?;

    let mut tankid: Option<String> = None;
    let mut archive_index: Option<usize> = None;
    let mut tankoubon: Option<serde_json::Value> = None;
    match state
        .repos
        .groupings
        .for_archive(&lanrurugi_core::ids::ArchiveId(id.to_string()))
        .await
    {
        Ok(mut groupings) => {
            groupings.sort_by(|a, b| a.tankid.cmp(&b.tankid));
            for grouping in groupings {
                let Some(index) = grouping
                    .archives
                    .iter()
                    .position(|archive_id| archive_id.as_str() == id)
                else {
                    continue;
                };
                tankid = Some(grouping.tankid.to_string());
                archive_index = Some(index);
                tankoubon = Some(json!({
                    "id": grouping.tankid,
                    "name": grouping.name,
                    "summary": grouping.summary,
                    "tags": grouping.tags,
                    "progress": grouping.progress,
                    "archive_count": grouping.archives.len(),
                    "chapter_names": grouping.chapter_names,
                    "archives": grouping.archives,
                }));
                break;
            }
        }
        Err(e) => {
            // A reverse-index read failure must not make the archive itself disappear from the
            // result: report no Tankoubon metadata and keep the archive card, matching this
            // endpoint's primary contract (find the archive) over its secondary metadata (where it
            // is filed). A genuinely grouped archive keeps its standalone fallback rather than
            // turning a transient Redis error into an unexplained empty result.
            tracing::warn!(
                archive_id = id,
                error = %e,
                "failed to resolve Tankoubon membership for raw search result"
            );
        }
    }

    let object = entry.as_object_mut()?;
    object.insert("tankid".into(), json!(tankid));
    object.insert("archive_index".into(), json!(archive_index));
    object.insert(
        "tank_sequence".into(),
        json!(archive_index.map(|index| index + 1)),
    );
    object.insert(
        "tankoubon".into(),
        tankoubon.unwrap_or(serde_json::Value::Null),
    );
    Some(entry)
}

pub fn router() -> Router<AppState> {
    Router::new()
        .route("/search", get(search_archives))
        // Additive raw-archive search: unlike `/search`, this never folds member archives behind
        // a Tankoubon aggregate, so an archive already present inside a Tankoubon is still
        // findable by its own title/tags. Existing `/search` behavior is deliberately unchanged
        // (`groupby_tanks` still defaults to true there); this endpoint exists precisely because
        // changing that default would break every existing grouped-search caller.
        .route("/search/archives", get(search_archives_ungrouped))
        .route("/search/ids", get(search_archive_ids))
        .route("/search/suggest", get(search_suggest))
        .route("/search/random", get(search_random))
        .route("/search/cache", delete(discard_search_cache))
}

#[derive(Debug, Deserialize, Default)]
pub struct SearchQuery {
    category: Option<String>,
    filter: Option<String>,
    start: Option<i64>,
    sortby: Option<String>,
    order: Option<String>,
    newonly: Option<bool>,
    untaggedonly: Option<bool>,
    hidecompleted: Option<bool>,
    groupby_tanks: Option<bool>,
    tankonly: Option<bool>,
}

/// 007-guest-restricted-access: whether *any* archive is actually reachable through the guest
/// scope — used by `procedure.rs`'s eligibility gate, which only needs a yes/no answer, not the
/// full id set `guest_visible_archive_ids` below builds for the search-scoping path. A static
/// category's non-empty `archives` list answers immediately with no Redis round trip beyond the
/// initial `list_all()`; a dynamic category defers to `lanrurugi_search::engine::search_exists`
/// (an existence check written from scratch for exactly this "yes/no, not results" shape — see
/// its own docs for why it isn't just `search()` with the result discarded), and this loop itself
/// still stops at the first category proven non-empty rather than checking every remaining one.
pub(crate) async fn guest_has_any_visible_archive(
    state: &AppState,
) -> Result<bool, lanrurugi_storage::repository::RepositoryError> {
    let categories = state.repos.categories.list_all().await?;
    for category in categories.iter().filter(|c| c.visible_to_guest) {
        match &category.search {
            Some(predicate) if !predicate.is_empty() => {
                if let Ok(true) = lanrurugi_search::engine::search_exists(
                    &state.redis.archive,
                    &state.redis.search,
                    &state.equivalence,
                    &state.bookmarks,
                    predicate,
                    "UTC",
                )
                .await
                {
                    return Ok(true);
                }
            }
            _ => {
                if !category.archives.is_empty() {
                    return Ok(true);
                }
            }
        }
    }
    Ok(false)
}

/// Guest visitors have no reading progress of their own, so the options that depend on it —
/// hiding read archives and the last-read sort orders — are dropped rather than answered from the
/// account's progress.
fn scrub_guest_search_params(params: &mut SearchParams) {
    params.hidecompleted = false;
    if matches!(params.sortby.as_deref(), Some("lastread" | "lastread_all")) {
        params.sortby = Some("date_added".to_string());
        params.order_desc = true;
    }
}

/// 007-guest-restricted-access: the union of archive ids across every `visible_to_guest: true`
/// category — a static category's own `archives` list contributes directly; a dynamic category
/// (has a `search` predicate instead) is resolved by actually running that predicate through the
/// search engine itself (`groupby_tanks: false`, since guest scoping must operate on real archive
/// ids, not `TANK_`-grouped aggregates a caller elsewhere ungroups again) and unioning in whatever
/// ids it matches — computed fresh per call, never cached, matching `procedure.rs`'s own
/// eligibility check (spec FR-015: a config change must take effect on the very next request).
pub(crate) async fn guest_visible_archive_ids(
    state: &AppState,
) -> Result<
    std::collections::HashSet<lanrurugi_core::ids::ArchiveId>,
    lanrurugi_storage::repository::RepositoryError,
> {
    let categories = state.repos.categories.list_all().await?;
    let mut ids = std::collections::HashSet::new();
    for category in categories.iter().filter(|c| c.visible_to_guest) {
        match &category.search {
            Some(predicate) if !predicate.is_empty() => {
                let params = SearchParams {
                    filter: predicate.clone(),
                    groupby_tanks: false,
                    ..SearchParams::default()
                };
                if let Ok(result) = search(
                    &state.redis.archive,
                    &state.redis.search,
                    &state.equivalence,
                    &state.bookmarks,
                    &params,
                )
                .await
                {
                    ids.extend(result.ids.into_iter().map(lanrurugi_core::ids::ArchiveId));
                }
            }
            _ => {
                ids.extend(category.archives.iter().cloned());
            }
        }
    }
    Ok(ids)
}

/// 007: the *read* scope — `guest_visible_archive_ids` plus every member archive of a visible
/// Tankoubon. A `TANK_` id in a guest-visible category marks the whole tank visible, and the
/// reader fetches each member's `/files`/`/page` when reading the tank as one concatenated
/// book — without expanding members here, the tank lists and opens fine but every member-level
/// request 404s ("不存在"), a real mid-read dead end found live in the dev guest session.
/// Deliberately separate from `guest_visible_archive_ids` itself: that narrower set is also the
/// search engine's `restrict_to_archive_ids`, and letting members in there would surface them
/// standalone in the library list next to the tank that already represents them.
pub(crate) async fn guest_readable_archive_ids(
    state: &AppState,
) -> Result<
    std::collections::HashSet<lanrurugi_core::ids::ArchiveId>,
    lanrurugi_storage::repository::RepositoryError,
> {
    let mut ids = guest_visible_archive_ids(state).await?;
    let tank_ids: Vec<String> = ids
        .iter()
        .filter(|id| id.as_str().starts_with("TANK_"))
        .map(|id| id.as_str().to_string())
        .collect();
    for tank in tank_ids {
        if let Ok(Some(grouping)) = state
            .repos
            .groupings
            .get(&lanrurugi_core::ids::TankId(tank))
            .await
        {
            ids.extend(grouping.archives);
        }
    }
    Ok(ids)
}

/// The dynamic (saved-search) categories whose search matches `id` — an archive, or a Tankoubon
/// (`TANK_…`). Each category is one search restricted to that single id, so it costs a few Redis
/// round trips rather than a library scan. A category whose search fails is left out.
pub(crate) async fn matching_dynamic_categories(
    state: &AppState,
    id: &str,
) -> Vec<lanrurugi_core::entities::Category> {
    let Ok(categories) = state.repos.categories.list_all().await else {
        return Vec::new();
    };
    let mut matching = Vec::new();
    for category in categories {
        let Some(filter) = category.search.clone().filter(|s| !s.trim().is_empty()) else {
            continue;
        };
        let q = SearchQuery {
            category: None,
            filter: Some(filter),
            start: None,
            sortby: None,
            order: None,
            newonly: None,
            untaggedonly: None,
            hidecompleted: None,
            groupby_tanks: Some(id.starts_with("TANK_")),
            tankonly: None,
        };
        let Ok(mut params) = build_params(state, &q).await else {
            continue;
        };
        params.restrict_to_archive_ids = Some(std::collections::HashSet::from([
            lanrurugi_core::ids::ArchiveId(id.to_string()),
        ]));
        if let Ok(result) = search(
            &state.redis.archive,
            &state.redis.search,
            &state.equivalence,
            &state.bookmarks,
            &params,
        )
        .await
            && result.ids.iter().any(|hit| hit == id)
        {
            matching.push(category);
        }
    }
    matching
}

async fn build_params(
    state: &AppState,
    q: &SearchQuery,
) -> Result<SearchParams, lanrurugi_storage::repository::RepositoryError> {
    let category = match &q.category {
        Some(id) => {
            state
                .repos
                .categories
                .get(&lanrurugi_core::ids::CategoryId(id.clone()))
                .await?
        }
        None => None,
    };
    // `date_added:YYYY-MM-DD` date-range tokens resolve to a timestamp range in this timezone —
    // read from the same `LRR_CONFIG` hash as the Settings page writes, defaulting to UTC if the
    // field isn't set yet (e.g. a Redis DB written before this feature existed).
    let timezone = match state.redis.config.get().await {
        Ok(mut conn) => conn
            .hget::<_, _, Option<String>>(lanrurugi_storage::keys::CONFIG_KEY, "timezone")
            .await
            .ok()
            .flatten()
            .filter(|s| !s.is_empty())
            .unwrap_or_else(|| "UTC".to_string()),
        Err(_) => "UTC".to_string(),
    };
    let mut params = SearchParams {
        filter: q.filter.clone().unwrap_or_default(),
        category,
        sortby: q.sortby.clone(),
        order_desc: q.order.as_deref() == Some("desc"),
        newonly: q.newonly.unwrap_or(false),
        untaggedonly: q.untaggedonly.unwrap_or(false),
        hidecompleted: q.hidecompleted.unwrap_or(false),
        groupby_tanks: q.groupby_tanks.unwrap_or(true),
        tankonly: q.tankonly.unwrap_or(false),
        timezone,
        new_badge_mode: crate::settings::read_new_badge_mode(state).await,
        // Computed just below, and only when the query mentions the operator.
        split_suggestion_archive_ids: None,
        // 007-guest-restricted-access: populated by the caller (search_archives/
        // search_archive_ids) when the request is from a guest_visitor, not computed here —
        // build_params has no access to the request's AuthContext. See those two handlers' own
        // call sites.
        restrict_to_archive_ids: None,
        // `source:` host equivalences (`e-hentai.org` ≡ `exhentai.org` out of the box) — a search
        // setting rather than a per-query operator, so every entry point that funnels through this
        // builder (search/suggest/random) honors the configured groups.
        source_equivalences: crate::settings::read_source_equivalences(state).await,
    };

    // `has:split-suggestion` is the one operator whose data lives outside the pools the search
    // engine holds: split-suggestion records are in the *config* logical DB, so the caller supplies
    // the id set (`SearchParams::split_suggestion_archive_ids`). Fetched only when the parsed query
    // actually mentions the operator — every other search would otherwise pay a config-DB round
    // trip it never reads. A failure here propagates (a 500) rather than leaving the field `None`,
    // which would silently answer "no archive has a suggestion".
    if lanrurugi_search::engine::mentions_split_suggestion(&params.filter) {
        use lanrurugi_storage::archive_split_suggestions::{
            ArchiveSplitSuggestionsError, ArchiveSplitSuggestionsRepository,
        };
        use lanrurugi_storage::repository::RepositoryError;
        let suggestions = ArchiveSplitSuggestionsRepository::new(state.redis.config.clone())
            .list_all()
            .await
            .map_err(|e| match e {
                ArchiveSplitSuggestionsError::Redis(e) => RepositoryError::from(e),
                ArchiveSplitSuggestionsError::Pool(e) => RepositoryError::from(e),
            })?;
        params.split_suggestion_archive_ids =
            Some(suggestions.into_iter().map(|s| s.archive_id).collect());
    }

    Ok(params)
}

fn paginate(ids: &[String], start: Option<i64>) -> Vec<String> {
    const PAGE_SIZE: usize = 100;
    match start {
        Some(s) if s < 0 => ids.to_vec(),
        Some(s) => ids
            .iter()
            .skip(s as usize)
            .take(PAGE_SIZE)
            .cloned()
            .collect(),
        None => ids.iter().take(PAGE_SIZE).cloned().collect(),
    }
}

async fn search_archives(
    State(state): State<AppState>,
    auth: Option<axum::extract::Extension<crate::auth_context::AuthContext>>,
    Query(q): Query<SearchQuery>,
) -> Response {
    search_archives_with_mode(&state, auth.as_deref(), &q, false, "search").await
}

/// Additive raw-archive search endpoint (`GET /search/archives`), sharing `/search`'s query
/// syntax, filtering, sorting, and pagination but never folding member archives behind a
/// Tankoubon. It is intentionally a separate endpoint rather than a new default on `/search`:
/// existing grouped-search callers keep their exact behavior, while duplicate/library-membership
/// checks can ask for the underlying archive records instead of a `TANK_` aggregate.
async fn search_archives_ungrouped(
    State(state): State<AppState>,
    auth: Option<axum::extract::Extension<crate::auth_context::AuthContext>>,
    Query(q): Query<SearchQuery>,
) -> Response {
    search_archives_with_mode(&state, auth.as_deref(), &q, true, "search_archives").await
}

async fn search_archives_with_mode(
    state: &AppState,
    auth: Option<&crate::auth_context::AuthContext>,
    q: &SearchQuery,
    force_ungrouped: bool,
    operation: &str,
) -> Response {
    let mut params = match build_params(state, q).await {
        Ok(p) => p,
        Err(e) => {
            return error(
                axum::http::StatusCode::INTERNAL_SERVER_ERROR,
                operation,
                e.to_string(),
            )
        }
    };
    if force_ungrouped {
        // Contract guarantee for `/search/archives`: raw archive records only. Both params could
        // otherwise reintroduce the exact behavior this endpoint exists to avoid
        // (`groupby_tanks=true` folds members behind their Tankoubon; `tankonly=true` asks for
        // only those aggregates), so they are forced rather than merely defaulted.
        params.groupby_tanks = false;
        params.tankonly = false;
    }
    if matches!(
        auth.map(|a| &a.method),
        Some(crate::auth_context::AuthMethod::GuestVisitor)
    ) {
        scrub_guest_search_params(&mut params);
        params.restrict_to_archive_ids = match guest_visible_archive_ids(state).await {
            Ok(ids) => Some(ids),
            Err(e) => {
                return error(
                    axum::http::StatusCode::INTERNAL_SERVER_ERROR,
                    operation,
                    e.to_string(),
                )
            }
        };
    }
    match search(
        &state.redis.archive,
        &state.redis.search,
        &state.equivalence,
        &state.bookmarks,
        &params,
    )
    .await
    {
        Ok(result) => {
            let page = paginate(&result.ids, q.start);
            // One settings read for the whole page (see `resolve_search_entry_with_mode`), and the
            // per-card lookups run concurrently: each one is 2-3 Redis commands, so a 100-card
            // page used to serialize several hundred round trips behind each other.
            let mode = crate::settings::read_new_badge_mode(state).await;
            let entries = join_all(page.iter().map(|id| async {
                if force_ungrouped {
                    resolve_raw_search_entry(state, id, &mode).await
                } else {
                    resolve_search_entry_with_mode(state, id, &mode).await
                }
            }))
            .await;
            let mut data: Vec<serde_json::Value> = entries.into_iter().flatten().collect();
            // A Tankoubon folded in because of its members says so: `fold_tanks` already recorded
            // which members matched, and the card shows it as an icon + tooltip ("第 N 卷 因为
            // has:source 命中"). Titles are read here, one HMGET for the whole page.
            if !result.member_matches.is_empty() {
                let mut wanted: Vec<(String, String)> = Vec::new();
                for entry in &data {
                    let id = entry
                        .get("arcid")
                        .and_then(|v| v.as_str())
                        .unwrap_or_default();
                    if let Some(members) = result.member_matches.get(id) {
                        for member in members {
                            wanted.push((id.to_string(), member.clone()));
                        }
                    }
                }
                if !wanted.is_empty() {
                    let ids: Vec<&str> = wanted.iter().map(|(_, m)| m.as_str()).collect();
                    let rows: Vec<Vec<Option<String>>> = match state.redis.archive.get().await {
                        Ok(mut conn) => {
                            let mut pipe = deadpool_redis::redis::pipe();
                            for id in &ids {
                                pipe.hmget(*id, &["name", "title"]);
                            }
                            pipe.query_async(&mut conn).await.unwrap_or_default()
                        }
                        Err(_) => Vec::new(),
                    };
                    let mut titles: std::collections::HashMap<&str, String> =
                        std::collections::HashMap::new();
                    // The title, as the library shows it; the filename only when there is none.
                    for (id, row) in ids.iter().zip(rows) {
                        let name = row
                            .get(1)
                            .and_then(|v| v.as_deref())
                            .filter(|v| !v.is_empty())
                            .or_else(|| row.first().and_then(|v| v.as_deref()))
                            .unwrap_or_default()
                            .to_string();
                        titles.insert(id, name);
                    }
                    // A volume's chapter name in its Tankoubon wins: it is what the tank itself calls
                    // that volume (the edit page shows the same).
                    let mut chapter_names: std::collections::HashMap<(String, String), String> =
                        std::collections::HashMap::new();
                    let tanks: std::collections::HashSet<&String> =
                        wanted.iter().map(|(tank, _)| tank).collect();
                    for tank in tanks {
                        let id = lanrurugi_core::ids::TankId(tank.clone());
                        if let Ok(Some(grouping)) = state.repos.groupings.get(&id).await {
                            for entry in grouping.chapter_names {
                                if !entry.name.trim().is_empty() {
                                    chapter_names.insert((tank.clone(), entry.id), entry.name);
                                }
                            }
                        }
                    }
                    let mut by_tank: std::collections::HashMap<String, Vec<serde_json::Value>> =
                        std::collections::HashMap::new();
                    for (tank, member) in &wanted {
                        // Both halves are reported: a volume whose tankoubon renamed it ("巻の拾")
                        // is unrecognisable on its own, so the card shows "title — 巻の拾".
                        let title = titles.get(member.as_str()).cloned().unwrap_or_default();
                        let chapter = chapter_names
                            .get(&(tank.clone(), member.clone()))
                            .cloned()
                            .filter(|name| !name.trim().is_empty());
                        let name = chapter.clone().unwrap_or_else(|| title.clone());
                        by_tank.entry(tank.clone()).or_default().push(json!({
                            "arcid": member,
                            "title": title,
                            "chapter": chapter,
                            "name": name,
                        }));
                    }
                    for entry in data.iter_mut() {
                        let id = entry
                            .get("arcid")
                            .and_then(|v| v.as_str())
                            .unwrap_or_default();
                        if let Some(members) = by_tank.remove(id)
                            && let Some(object) = entry.as_object_mut()
                        {
                            object.insert(
                                "match_reason".into(),
                                json!({ "kind": "members", "members": members }),
                            );
                        }
                    }
                }
            }
            axum::Json(json!({
                "data": data,
                "recordsFiltered": result.filtered_count,
                "recordsTotal": result.total,
            }))
            .into_response()
        }
        Err(e) => error(
            axum::http::StatusCode::INTERNAL_SERVER_ERROR,
            operation,
            e.to_string(),
        ),
    }
}

async fn search_archive_ids(
    State(state): State<AppState>,
    auth: Option<axum::extract::Extension<crate::auth_context::AuthContext>>,
    Query(q): Query<SearchQuery>,
) -> Response {
    let mut params = match build_params(&state, &q).await {
        Ok(p) => p,
        Err(e) => {
            return error(
                axum::http::StatusCode::INTERNAL_SERVER_ERROR,
                "search_ids",
                e.to_string(),
            )
        }
    };
    if matches!(
        auth.as_deref().map(|a| &a.method),
        Some(crate::auth_context::AuthMethod::GuestVisitor)
    ) {
        scrub_guest_search_params(&mut params);
        params.restrict_to_archive_ids = match guest_visible_archive_ids(&state).await {
            Ok(ids) => Some(ids),
            Err(e) => {
                return error(
                    axum::http::StatusCode::INTERNAL_SERVER_ERROR,
                    "search_ids",
                    e.to_string(),
                )
            }
        };
    }
    match search(
        &state.redis.archive,
        &state.redis.search,
        &state.equivalence,
        &state.bookmarks,
        &params,
    )
    .await
    {
        Ok(result) => {
            let page = paginate(&result.ids, q.start);
            axum::Json(json!({
                "data": page,
                "recordsFiltered": result.filtered_count,
                "recordsTotal": result.total,
            }))
            .into_response()
        }
        Err(e) => error(
            axum::http::StatusCode::INTERNAL_SERVER_ERROR,
            "search_ids",
            e.to_string(),
        ),
    }
}

/// Same filter fields as [`SearchQuery`], spelled out rather than `#[serde(flatten)]`-ed into it:
/// axum's `Query` goes through `serde_urlencoded`, which has no way to feed a flattened inner
/// struct — the outer deserializer then hands every field over as a *string*, so `newonly=true`
/// fails outright ("invalid type: string \"true\", expected a boolean") instead of being parsed.
/// [`RandomQuery`] below duplicates its own subset of these fields for the same reason.
#[derive(Debug, Deserialize, Default)]
pub struct SuggestQuery {
    filter: Option<String>,
    limit: Option<usize>,
    category: Option<String>,
    sortby: Option<String>,
    order: Option<String>,
    newonly: Option<bool>,
    untaggedonly: Option<bool>,
    hidecompleted: Option<bool>,
    groupby_tanks: Option<bool>,
    tankonly: Option<bool>,
}

/// Additive, lightweight endpoint backing the Library search box's title autocomplete. Unlike
/// `/search`, it returns only `arcid` + `title` for the first few matches — no tags, progress, or
/// size — because the frontend calls it on every (debounced) keystroke, where a full `/search`
/// page of 100 archive records would be a few hundred KB of JSON that a suggestion list
/// immediately discards. Same query syntax, same filters, and the same default `title` ordering as
/// `/search` (which is exactly what a suggestion list wants), plus the same guest scoping:
/// `restrict_to_archive_ids` is applied here too, so a `guest_visitor` can never be shown an
/// out-of-scope title through this endpoint that `/search` would refuse to return.
async fn search_suggest(
    State(state): State<AppState>,
    auth: Option<axum::extract::Extension<crate::auth_context::AuthContext>>,
    Query(q): Query<SuggestQuery>,
) -> Response {
    let Some(fragment) = q
        .filter
        .as_deref()
        .map(str::trim)
        .filter(|f| !f.is_empty())
        .map(str::to_string)
    else {
        return axum::Json(json!({ "data": [] })).into_response();
    };
    // Bounded so this can't become an unbounded fan-out of per-id Redis lookups.
    let limit = q.limit.unwrap_or(8).clamp(1, 20);

    let search_q = SearchQuery {
        filter: Some(fragment),
        category: q.category,
        sortby: q.sortby,
        order: q.order,
        start: None,
        newonly: q.newonly,
        untaggedonly: q.untaggedonly,
        hidecompleted: q.hidecompleted,
        groupby_tanks: q.groupby_tanks,
        tankonly: q.tankonly,
    };
    let mut params = match build_params(&state, &search_q).await {
        Ok(p) => p,
        Err(e) => {
            return error(
                axum::http::StatusCode::INTERNAL_SERVER_ERROR,
                "search_suggest",
                e.to_string(),
            )
        }
    };
    if matches!(
        auth.as_deref().map(|a| &a.method),
        Some(crate::auth_context::AuthMethod::GuestVisitor)
    ) {
        scrub_guest_search_params(&mut params);
        params.restrict_to_archive_ids = match guest_visible_archive_ids(&state).await {
            Ok(ids) => Some(ids),
            Err(e) => {
                return error(
                    axum::http::StatusCode::INTERNAL_SERVER_ERROR,
                    "search_suggest",
                    e.to_string(),
                )
            }
        };
    }

    let result = match search(
        &state.redis.archive,
        &state.redis.search,
        &state.equivalence,
        &state.bookmarks,
        &params,
    )
    .await
    {
        Ok(r) => r,
        Err(e) => {
            return error(
                axum::http::StatusCode::INTERNAL_SERVER_ERROR,
                "search_suggest",
                e.to_string(),
            )
        }
    };

    let page: Vec<String> = result.ids.iter().take(limit).cloned().collect();
    let titles = join_all(page.iter().map(|id| suggest_title(&state, id))).await;
    axum::Json(json!({
        "data": titles.into_iter().flatten().collect::<Vec<_>>(),
        "recordsFiltered": result.filtered_count,
    }))
    .into_response()
}

/// One suggestion row's title — a Tankoubon aggregate's own name, or a real archive's `title`.
/// Deliberately *not* [`resolve_search_entry`]: that builds the full card (tags, badges, split
/// suggestions, and for a tank a per-member fan-out), all of which this endpoint exists to avoid
/// paying for on every keystroke.
async fn suggest_title(state: &AppState, id: &str) -> Option<serde_json::Value> {
    if id.starts_with("TANK_") {
        let grouping = state
            .repos
            .groupings
            .get(&lanrurugi_core::ids::TankId(id.to_string()))
            .await
            .ok()??;
        return Some(json!({ "arcid": grouping.tankid, "title": grouping.name }));
    }
    let archive = state
        .repos
        .archives
        .get(&lanrurugi_core::ids::ArchiveId(id.to_string()))
        .await
        .ok()??;
    Some(json!({ "arcid": id, "title": archive.title }))
}

#[derive(Debug, Deserialize)]
pub struct RandomQuery {
    category: Option<String>,
    filter: Option<String>,
    count: Option<usize>,
    newonly: Option<bool>,
    untaggedonly: Option<bool>,
    hidecompleted: Option<bool>,
    groupby_tanks: Option<bool>,
    tankonly: Option<bool>,
}

async fn search_random(
    State(state): State<AppState>,
    auth: Option<axum::extract::Extension<crate::auth_context::AuthContext>>,
    Query(q): Query<RandomQuery>,
) -> Response {
    let search_q = SearchQuery {
        category: q.category,
        filter: q.filter,
        start: Some(-1),
        sortby: None,
        order: None,
        newonly: q.newonly,
        untaggedonly: q.untaggedonly,
        hidecompleted: q.hidecompleted,
        groupby_tanks: q.groupby_tanks,
        tankonly: q.tankonly,
    };
    let mut params = match build_params(&state, &search_q).await {
        Ok(p) => p,
        Err(e) => {
            return error(
                axum::http::StatusCode::INTERNAL_SERVER_ERROR,
                "get_random_archives",
                e.to_string(),
            )
        }
    };
    // 007-guest-restricted-access: not part of T043's own explicit scope (that task names only
    // search_archives/search_archive_ids), but left unguarded this endpoint would otherwise be a
    // real, live way for a guest_visitor to surface out-of-scope archive ids/titles — the same
    // information leakage FR-012 exists to prevent, just via a different endpoint than the two
    // T043 called out by name. Tracked as a spec/tasks.md gap, not a scope-creep addition.
    if matches!(
        auth.as_deref().map(|a| &a.method),
        Some(crate::auth_context::AuthMethod::GuestVisitor)
    ) {
        scrub_guest_search_params(&mut params);
        params.restrict_to_archive_ids = match guest_visible_archive_ids(&state).await {
            Ok(ids) => Some(ids),
            Err(e) => {
                return error(
                    axum::http::StatusCode::INTERNAL_SERVER_ERROR,
                    "get_random_archives",
                    e.to_string(),
                )
            }
        };
    }
    match search(
        &state.redis.archive,
        &state.redis.search,
        &state.equivalence,
        &state.bookmarks,
        &params,
    )
    .await
    {
        Ok(result) => {
            use rand::seq::SliceRandom;
            let mut ids = result.ids;
            ids.shuffle(&mut rand::rng());
            let count = q.count.unwrap_or(5).min(ids.len());
            // `count` is request-controlled; no `with_capacity` from it.
            let mut data = Vec::new();
            // Walks the whole shuffled list, not just the first `count` ids — a search-index
            // entry that outlived its archive (a "ghost" id left behind by an incomplete delete;
            // `remove_archive_index` now prevents new ones, but stale data from before that fix
            // can still exist) is silently skipped here rather than shrinking the result below
            // `count` or, worse, coming back empty when every one of the first `count` picks
            // happens to be a ghost.
            for id in ids.iter() {
                if data.len() == count {
                    break;
                }
                if let Some(entry) = resolve_search_entry(&state, id).await {
                    data.push(entry);
                }
            }
            // Legacy's `get_random_archives` (`~/LANraragi/lib/LANraragi/Controller/Api/Search.pm`)
            // reports the number of ids actually handed back, not the full corpus count.
            let records_total = data.len();
            axum::Json(json!({ "data": data, "recordsTotal": records_total })).into_response()
        }
        Err(e) => error(
            axum::http::StatusCode::INTERNAL_SERVER_ERROR,
            "get_random_archives",
            e.to_string(),
        ),
    }
}

/// No search-results cache is implemented in Phase 1 (see `lanrurugi-search::engine` module
/// docs), so there is nothing to discard — this just returns success, matching the observable
/// contract (a client calling this always gets a fresh/uncached search either way).
async fn discard_search_cache() -> Response {
    axum::Json(json!({ "operation": "clear_cache", "success": 1 })).into_response()
}

#[cfg(test)]
mod tests {

    #[test]
    fn guest_searches_drop_reading_progress_options() {
        let mut last_read = SearchParams {
            sortby: Some("lastread_all".to_string()),
            order_desc: false,
            hidecompleted: true,
            ..SearchParams::default()
        };
        scrub_guest_search_params(&mut last_read);
        assert_eq!(last_read.sortby.as_deref(), Some("date_added"));
        assert!(last_read.order_desc);
        assert!(!last_read.hidecompleted);

        let mut title = SearchParams {
            sortby: Some("title".to_string()),
            order_desc: false,
            hidecompleted: true,
            ..SearchParams::default()
        };
        scrub_guest_search_params(&mut title);
        assert_eq!(title.sortby.as_deref(), Some("title"));
        assert!(!title.order_desc);
        assert!(!title.hidecompleted);
    }
    use super::*;

    /// Pins the one shape `SuggestQuery` cannot take: `#[serde(flatten)]`-ing `SearchQuery` into it.
    /// axum extracts query strings through `serde_urlencoded`, which hands a flattened inner struct
    /// every value as a *string* — so `newonly=true` was rejected outright ("invalid type: string
    /// \"true\", expected a boolean", a 400) rather than parsed. The frontend sends exactly these
    /// booleans whenever a filter selector is active, so the flattened version broke autocomplete
    /// in the "New only"/"Untagged" views. Verified live before this test existed.
    #[test]
    fn suggest_query_parses_the_boolean_filters_it_shares_with_search() {
        let uri: axum::http::Uri = "/api/search/suggest?filter=pink+album&limit=3&category=SET_1&newonly=true&untaggedonly=false&groupby_tanks=false&tankonly=true"
            .parse()
            .expect("valid uri");
        let axum::extract::Query(q): axum::extract::Query<SuggestQuery> =
            axum::extract::Query::try_from_uri(&uri).expect("query string must deserialize");

        assert_eq!(q.filter.as_deref(), Some("pink album"));
        assert_eq!(q.limit, Some(3));
        assert_eq!(q.category.as_deref(), Some("SET_1"));
        assert_eq!(q.newonly, Some(true));
        assert_eq!(q.untaggedonly, Some(false));
        assert_eq!(q.groupby_tanks, Some(false));
        assert_eq!(q.tankonly, Some(true));
    }
}
