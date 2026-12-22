//! `tankoubons` endpoint group. Shapes verified against `~/LANraragi/tools/openapi.yaml` and
//! `Model/Tankoubon.pm` (constitution Principle II). As with `archives.rs`, `GET
//! /tankoubons/{id}/progress/{page}` doesn't exist in the legacy contract (PUT-only,
//! `update_tank_progress`) — implemented as PUT only.

use std::collections::HashSet;
use std::time::{SystemTime, UNIX_EPOCH};

use axum::extract::{Path, Query, State};
use axum::http::{header, HeaderMap, StatusCode};
use axum::response::{IntoResponse, Response};
use axum::routing::{get, put};
use axum::Router;
use futures_util::future::join_all;
use lanrurugi_core::entities::Grouping;
use lanrurugi_core::ids::{ArchiveId, TankId};
use serde::Deserialize;
use serde_json::json;

use crate::activity::record_manual;
use crate::archives::ArchiveMetadataJson;
use crate::auth_context::AuthContext;
use crate::common::{error, not_found, ok};
use crate::AppState;
use lanrurugi_storage::activity::{action_types, ActivityTarget, Outcome};

/// Matches legacy's default `archives_per_page` (verified: `ServerInfo` example in
/// `tools/openapi.yaml`).
const DEFAULT_PAGE_SIZE: usize = 100;

/// The stored members whose archive record still exists, in stored order. A recycled member keeps
/// its id in the listing on purpose (a restore puts it back), so every reader that would show or
/// re-save the list has to filter here — otherwise a deleted id is rendered as a bare id, or
/// written back by the edit form and outlives the deletion.
async fn live_members(state: &AppState, ids: &[ArchiveId]) -> Vec<ArchiveId> {
    if ids.is_empty() {
        return Vec::new();
    }
    // Archive records live in the archive database; the config pool has no archive keys at all.
    let Ok(mut conn) = state.redis.archive.get().await else {
        return ids.to_vec();
    };
    let mut pipe = deadpool_redis::redis::pipe();
    for id in ids {
        pipe.exists(id.as_str());
    }
    match pipe.query_async::<Vec<bool>>(&mut conn).await {
        Ok(flags) => ids
            .iter()
            .zip(flags)
            .filter(|(_, live)| *live)
            .map(|(id, _)| id.clone())
            .collect(),
        // Losing the filter is better than refusing the page; the reader skips missing members.
        Err(_) => ids.to_vec(),
    }
}

fn tankoubon_summary_json(g: &Grouping) -> serde_json::Value {
    tankoubon_summary_json_with(g, &g.archives)
}

fn tankoubon_summary_json_with(g: &Grouping, archives: &[ArchiveId]) -> serde_json::Value {
    let keep: std::collections::HashSet<&str> = archives.iter().map(|id| id.as_str()).collect();
    json!({
        "id": g.tankid,
        "name": g.name,
        "summary": g.summary,
        "tags": g.tags,
        "archives": archives,
        "progress": g.progress,
        "chapter_names": g.chapter_names.iter().filter(|c| keep.contains(c.id.as_str())).cloned().collect::<Vec<_>>(),
    })
}

/// The archives a guest visitor may read (spec 007), or `None` for any other caller. Fails closed:
/// a scope that cannot be computed is empty.
async fn guest_scope(state: &AppState, auth: Option<&AuthContext>) -> Option<HashSet<ArchiveId>> {
    if !matches!(
        auth.map(|a| &a.method),
        Some(crate::auth_context::AuthMethod::GuestVisitor)
    ) {
        return None;
    }
    Some(
        crate::search::guest_readable_archive_ids(state)
            .await
            .unwrap_or_default(),
    )
}

/// The `members` a guest may read; `None` when none are, since a guest must not be able to tell
/// such a tankoubon from one that does not exist.
fn visible_members(
    scope: Option<&HashSet<ArchiveId>>,
    members: Vec<ArchiveId>,
) -> Option<Vec<ArchiveId>> {
    let Some(scope) = scope else {
        return Some(members);
    };
    let visible: Vec<ArchiveId> = members.into_iter().filter(|m| scope.contains(m)).collect();
    (!visible.is_empty()).then_some(visible)
}

pub fn router() -> Router<AppState> {
    Router::new()
        .route(
            "/tankoubons",
            get(list_tankoubons).put(create_or_rename_tankoubon),
        )
        .route(
            "/tankoubons/{id}",
            get(get_tankoubon)
                .put(update_tankoubon)
                .delete(delete_tankoubon),
        )
        .route("/tankoubons/{id}/full", get(get_tankoubon_full))
        .route("/tankoubons/{id}/files", get(get_tankoubon_files))
        .route(
            "/tankoubons/{id}/stamped-pages",
            get(get_tankoubon_stamped_pages),
        )
        .route("/tankoubons/{id}/download", get(download_tankoubon))
        .route("/tankoubons/{id}/download-link", get(download_link))
        .route(
            "/tankoubons/{id}/thumbnail",
            get(get_tankoubon_thumbnail).put(update_tankoubon_thumbnail),
        )
        .route(
            "/tankoubons/{id}/progress/{page}",
            put(update_tankoubon_progress),
        )
        .route(
            "/tankoubons/{id}/{archive}",
            put(add_to_tankoubon).delete(remove_from_tankoubon),
        )
        .route(
            "/tankoubons/{id}/ai/rename-suggestions",
            axum::routing::post(ai_rename_suggestions),
        )
        .route(
            "/tankoubons/{id}/ai/rename-chapter",
            axum::routing::post(ai_rename_chapter),
        )
}

/// Creates a new tankoubon with its members in order and indexes it for search, the same way the
/// create-then-set-members flow of the UI ends up. Used by share imports (017 FR-020), which
/// always create a new tankoubon rather than merging into a same-named one.
pub(crate) async fn create_tankoubon_with(
    state: &AppState,
    name: &str,
    summary: &str,
    tags: &str,
    archives: Vec<ArchiveId>,
) -> Result<TankId, String> {
    let now = SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .map(|d| d.as_secs())
        .unwrap_or(0);
    let mut attempt = now;
    let mut tankid = TankId(format!("TANK_{attempt}"));
    while matches!(state.repos.groupings.get(&tankid).await, Ok(Some(_))) {
        attempt += 1;
        tankid = TankId(format!("TANK_{attempt}"));
    }
    let grouping = Grouping {
        tankid: tankid.clone(),
        name: name.to_string(),
        summary: summary.to_string(),
        tags: tags.to_string(),
        progress: 0,
        lastreadtime: None,
        archives,
        thumbnail_manual: false,
        thumbnail_source_archive: None,
        thumbnail_source_page: None,
        chapter_names: Default::default(),
        created_at: Some(now),
        updated_at: Some(now),
    };
    state
        .lifecycle
        .put_tank(&grouping)
        .await
        .map_err(|e| e.to_string())?;
    sync_tankoubon_thumbnail_with_first_archive(state, &grouping, None).await;
    Ok(tankid)
}

/// `GET /tankoubons/{id}/download` — every member archive in one streamed zip (017 US3).
/// `GET /tankoubons/{id}/download-link` — where the browser should go to fetch the bytes.
async fn download_link(State(state): State<AppState>, Path(id): Path<TankId>) -> Response {
    let url = crate::direct_download::link(
        &state,
        &format!("tankoubons:{id}"),
        &format!("/api/dl/tankoubons/{id}"),
        &format!("/api/tankoubons/{id}/download"),
    )
    .await;
    axum::Json(serde_json::json!({ "url": url })).into_response()
}

async fn download_tankoubon(
    State(state): State<AppState>,
    Path(id): Path<TankId>,
    headers: HeaderMap,
) -> Response {
    let range = headers
        .get(axum::http::header::RANGE)
        .and_then(|v| v.to_str().ok());
    match tankoubon_zip_response(&state, &id, range, crate::archives::if_range(&headers)).await {
        Some(response) => response,
        None => not_found("download_tankoubon", format!("{id} does not exist.")),
    }
}

/// The streamed zip for one tankoubon, or `None` when it does not exist. Shared with the share
/// recipient route, which applies its own permission and claim checks first.
pub(crate) async fn tankoubon_zip_response(
    state: &AppState,
    id: &TankId,
    range: Option<&str>,
    if_range: Option<&str>,
) -> Option<Response> {
    let tank = state.repos.groupings.get(id).await.ok().flatten()?;
    let records = join_all(tank.archives.iter().map(|a| state.repos.archives.get(a))).await;
    let members: Vec<crate::tankoubon_zip::MemberSource> = tank
        .archives
        .iter()
        .zip(records)
        .map(|(archive_id, record)| match record {
            Ok(Some(a)) => crate::tankoubon_zip::MemberSource::File {
                title: if a.title.trim().is_empty() {
                    a.name
                } else {
                    a.title
                },
                path: a.file.into(),
            },
            _ => crate::tankoubon_zip::MemberSource::Missing {
                title: archive_id.to_string(),
            },
        })
        .collect();
    let disposition = format!(
        "attachment; {}",
        crate::archives::disposition_filename(&format!("{}.zip", tank.name))
    );
    // Built into a cache file named after the member set rather than streamed: a multi-gigabyte
    // tankoubon that died halfway could only be restarted from zero before, and a range request
    // has to know the final length up front.
    let job = crate::archives::Repack::Tankoubon {
        tank: id.to_string(),
        members: members.clone(),
    };
    let cache =
        crate::archives::repack_cache_path(&format!("tankoubon-{}", id.as_str()), &job.cache_key());
    if !cache.is_file() {
        // A range needs the final length, so it waits for the build instead of failing: a download
        // manager that gets an error here restarts the whole file from zero. Without a range the
        // answer streams the staging file while it is written, so the first byte leaves
        // immediately rather than after the whole archive — that wait is what a gateway times out
        // on.
        if range.is_some() {
            drop(crate::archives::begin_repack(cache.clone(), job));
            if !crate::archives::wait_repack(&cache, std::time::Duration::from_secs(600)).await {
                return Some(crate::archives::repack_pending());
            }
        } else {
            return Some(crate::archives::follow_repack(
                cache,
                job,
                disposition,
                "application/zip",
            ));
        }
    }
    Some(
        crate::archives::serve_download_file(
            &cache,
            disposition,
            "application/zip",
            range,
            if_range,
        )
        .await,
    )
}

#[derive(Debug, Deserialize)]
pub struct PageParam {
    page: Option<i64>,
}

async fn list_tankoubons(
    State(state): State<AppState>,
    auth: Option<axum::extract::Extension<AuthContext>>,
    Query(q): Query<PageParam>,
) -> Response {
    let scope = guest_scope(&state, auth.as_deref()).await;
    match state.repos.groupings.list_all().await {
        Ok(mut groupings) => {
            if let Some(scope) = &scope {
                groupings.retain_mut(|g| {
                    g.archives.retain(|m| scope.contains(m));
                    !g.archives.is_empty()
                });
            }
            groupings.sort_by(|a, b| a.tankid.cmp(&b.tankid));
            let total = groupings.len();
            let page = q.page.unwrap_or(0);
            let items: Vec<_> = if page < 0 {
                groupings.iter().map(tankoubon_summary_json).collect()
            } else {
                let start = (page as usize) * DEFAULT_PAGE_SIZE;
                groupings
                    .iter()
                    .skip(start)
                    .take(DEFAULT_PAGE_SIZE)
                    .map(tankoubon_summary_json)
                    .collect()
            };
            let filtered = items.len();
            axum::Json(json!({ "result": items, "total": total, "filtered": filtered }))
                .into_response()
        }
        Err(e) => error(
            StatusCode::INTERNAL_SERVER_ERROR,
            "get_tankoubon_list",
            e.to_string(),
        ),
    }
}

#[derive(Debug, Deserialize)]
pub struct CreateTankoubonParams {
    /// Blank when creating with `archives` means "name it after the first member"; the batch
    /// drawer's merge does that and leaves the real name to the edit page's AI rename.
    #[serde(default)]
    name: String,
    tankid: Option<String>,
    /// Optional JSON array of archive ids to add while creating a new Tankoubon. Sending this in
    /// the same request as `name` keeps creation + member population (and the common tags they
    /// imply) one atomic write and one activity record.
    archives: Option<String>,
}

async fn create_or_rename_tankoubon(
    State(state): State<AppState>,
    auth: Option<axum::extract::Extension<AuthContext>>,
    axum::Form(params): axum::Form<CreateTankoubonParams>,
) -> Response {
    let now = SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .map(|d| d.as_secs())
        .unwrap_or(0);

    let requested_archives: Option<Vec<ArchiveId>> = match params
        .archives
        .as_deref()
        .map(str::trim)
        .filter(|raw| !raw.is_empty())
    {
        Some(raw) => match serde_json::from_str::<Vec<String>>(raw) {
            Ok(ids) => Some(ids.into_iter().map(ArchiveId).collect()),
            Err(_) => {
                return error(
                    StatusCode::BAD_REQUEST,
                    "create_tankoubon",
                    "archives must be a JSON array of archive ids".to_string(),
                )
            }
        },
        None => None,
    };

    let (tankid, mut grouping, is_new) = match params.tankid {
        Some(id) => {
            let id = TankId(id);
            match state.repos.groupings.get(&id).await {
                Ok(Some(g)) => (id, g, false),
                Ok(None) => {
                    return not_found(
                        "create_tankoubon",
                        format!("{id} doesn't exist in the database!"),
                    )
                }
                Err(e) => {
                    return error(
                        StatusCode::INTERNAL_SERVER_ERROR,
                        "create_tankoubon",
                        e.to_string(),
                    )
                }
            }
        }
        None => {
            let candidate = next_tank_id(&state, now).await;
            (
                candidate.clone(),
                Grouping {
                    tankid: candidate,
                    name: String::new(),
                    summary: String::new(),
                    tags: String::new(),
                    progress: 0,
                    lastreadtime: None,
                    archives: Vec::new(),
                    thumbnail_manual: false,
                    thumbnail_source_archive: None,
                    thumbnail_source_page: None,
                    chapter_names: Default::default(),
                    created_at: Some(now),
                    updated_at: Some(now),
                },
                true,
            )
        }
    };

    if !is_new && requested_archives.is_some() {
        return error(
            StatusCode::BAD_REQUEST,
            "create_tankoubon",
            "archives can only be supplied when creating a new Tankoubon".to_string(),
        );
    }

    let mut old_name = grouping.name.clone();
    let requested_name = params.name.clone();
    let mut created_archives: Vec<ArchiveId> = Vec::new();
    let mut created_member_titles: std::collections::HashMap<String, String> =
        std::collections::HashMap::new();
    let mut created_tags: Vec<String> = Vec::new();
    let saved = if is_new {
        grouping.name = params.name;
        if let Some(ids) = requested_archives {
            let live = live_members(&state, &ids).await;
            if !live.is_empty() {
                let tags = common_member_tags(&state, &live).await;
                grouping.tags = tags.clone();
                created_tags = tags
                    .split(',')
                    .map(str::trim)
                    .filter(|tag| !tag.is_empty())
                    .map(str::to_string)
                    .collect();
                for id in &live {
                    if let Ok(Some(record)) = state.repos.archives.get(id).await {
                        created_member_titles.insert(id.0.clone(), record.title);
                    }
                }
                if grouping.name.trim().is_empty()
                    && let Some(title) = created_member_titles.get(live[0].as_str())
                {
                    grouping.name = title.clone();
                }
            }
            grouping.archives = live;
            created_archives = grouping.archives.clone();
        }
        state
            .lifecycle
            .put_tank(&grouping)
            .await
            .map(|()| Some(grouping))
    } else {
        // A rename of an existing tank changes only its name, onto the tank as it is now.
        state
            .lifecycle
            .update_tank(&tankid, |g| {
                old_name = std::mem::replace(&mut g.name, params.name)
            })
            .await
    };
    match saved {
        Ok(None) => not_found(
            "create_tankoubon",
            format!("{tankid} doesn't exist in the database!"),
        ),
        Ok(Some(grouping)) => {
            let target = ActivityTarget {
                id: Some(tankid.0.clone()),
                label: Some(grouping.name.clone()),
                kind: Some("tankoubon".to_string()),
            };
            if is_new {
                if !created_archives.is_empty() {
                    sync_tankoubon_thumbnail_with_first_archive(&state, &grouping, None).await;
                }
                let creation_payload = if created_archives.is_empty() && created_tags.is_empty() {
                    None
                } else {
                    Some(json!({
                        "members_added": created_archives,
                        "member_titles": created_member_titles,
                        "tags_added": created_tags,
                    }))
                };
                record_manual(
                    &state,
                    auth.as_ref().map(|e| &e.0),
                    action_types::TANKOUBON_CREATE,
                    target,
                    Outcome::Success,
                    None,
                    creation_payload,
                )
                .await;
            } else if old_name != grouping.name {
                record_manual(
                    &state,
                    auth.as_ref().map(|e| &e.0),
                    action_types::TANKOUBON_RENAME,
                    target,
                    Outcome::Success,
                    Some(json!({ "name": old_name })),
                    Some(json!({ "name": grouping.name })),
                )
                .await;
            }
            axum::Json(json!({
                "operation": "create_tankoubon",
                "tankoubon_id": tankid,
                "success": 1,
            }))
            .into_response()
        }
        Err(e) => {
            // A real Redis write failure on the actual create/rename attempt — pick the same
            // action type the success branch above would have used, so a failed create and a
            // failed rename aren't indistinguishable in the log.
            let action_type = if is_new {
                action_types::TANKOUBON_CREATE
            } else {
                action_types::TANKOUBON_RENAME
            };
            record_manual(
                &state,
                auth.as_ref().map(|e| &e.0),
                action_type,
                ActivityTarget {
                    id: Some(tankid.0.clone()),
                    label: Some(requested_name),
                    kind: Some("tankoubon".to_string()),
                },
                Outcome::Failure {
                    reason: e.to_string(),
                },
                None,
                None,
            )
            .await;
            error(
                StatusCode::INTERNAL_SERVER_ERROR,
                "create_tankoubon",
                e.to_string(),
            )
        }
    }
}

async fn get_tankoubon(State(state): State<AppState>, Path(id): Path<TankId>) -> Response {
    match state.repos.groupings.get(&id).await {
        Ok(Some(g)) => {
            let archives = live_members(&state, &g.archives).await;
            axum::Json(tankoubon_summary_json_with(&g, &archives)).into_response()
        }
        Ok(None) => not_found(
            "get_tankoubon",
            format!("{id} doesn't exist in the database!"),
        ),
        Err(e) => error(
            StatusCode::INTERNAL_SERVER_ERROR,
            "get_tankoubon",
            e.to_string(),
        ),
    }
}

/// Members whose pages are listed at once by [`get_tankoubon_files`].
const FILES_AT_ONCE: usize = 8;

/// `GET /tankoubons/{id}/files` — every member's `GET /archives/{id}/files` answer in one response,
/// in member order: `{ members: [{ id, pages, patch_damage } | { id, error, status }] }`. The reader
/// asked each member separately before it could show the first page; a long tankoubon made that
/// a hundred-odd requests.
async fn get_tankoubon_files(
    State(state): State<AppState>,
    auth: Option<axum::extract::Extension<AuthContext>>,
    Path(id): Path<TankId>,
) -> Response {
    use futures_util::stream::{self, StreamExt};
    const OP: &str = "get_tankoubon_files";
    let grouping = match state.repos.groupings.get(&id).await {
        Ok(Some(g)) => g,
        Ok(None) => return not_found(OP, format!("{id} doesn't exist in the database!")),
        Err(e) => return error(StatusCode::INTERNAL_SERVER_ERROR, OP, e.to_string()),
    };
    let scope = guest_scope(&state, auth.as_deref()).await;
    let Some(members) = visible_members(
        scope.as_ref(),
        live_members(&state, &grouping.archives).await,
    ) else {
        return not_found(OP, format!("{id} doesn't exist in the database!"));
    };
    let auth = auth.map(|a| a.0);
    let listed: Vec<serde_json::Value> = stream::iter(members)
        .map(|member| {
            let state = state.clone();
            let auth = auth.clone();
            async move {
                match crate::archives::list_files(&state, auth.as_ref(), &member).await {
                    Ok(mut value) => {
                        if let Some(obj) = value.as_object_mut() {
                            obj.insert("id".into(), json!(member));
                        }
                        value
                    }
                    Err(response) => {
                        let status = response.status().as_u16();
                        let body = axum::body::to_bytes((*response).into_body(), 64 * 1024)
                            .await
                            .ok()
                            .and_then(|b| serde_json::from_slice::<serde_json::Value>(&b).ok())
                            .unwrap_or(serde_json::Value::Null);
                        json!({ "id": member, "status": status, "error": body })
                    }
                }
            }
        })
        .buffered(FILES_AT_ONCE)
        .collect()
        .await;
    axum::Json(json!({ "members": listed })).into_response()
}

/// `GET /tankoubons/{id}/stamped-pages` — each member's `GET /archives/{id}/stamps` list (local
/// page numbers), in member order: `{ members: [{ id, result }] }`. One request instead of one per
/// member when a tankoubon opens.
async fn get_tankoubon_stamped_pages(
    State(state): State<AppState>,
    auth: Option<axum::extract::Extension<AuthContext>>,
    Path(id): Path<TankId>,
) -> Response {
    const OP: &str = "get_tankoubon_stamped_pages";
    let grouping = match state.repos.groupings.get(&id).await {
        Ok(Some(g)) => g,
        Ok(None) => return not_found(OP, format!("{id} doesn't exist in the database!")),
        Err(e) => return error(StatusCode::INTERNAL_SERVER_ERROR, OP, e.to_string()),
    };
    let scope = guest_scope(&state, auth.as_deref()).await;
    let Some(visible) = visible_members(
        scope.as_ref(),
        live_members(&state, &grouping.archives).await,
    ) else {
        return not_found(OP, format!("{id} doesn't exist in the database!"));
    };
    let mut members = Vec::new();
    for member in visible {
        if crate::archives::read_denied(&state, auth.as_deref(), &member).await {
            continue;
        }
        if let Ok(Some(archive)) = state.repos.archives.get(&member).await {
            members.push(
                json!({ "id": member, "result": crate::stamps::stamped_page_list(&archive) }),
            );
        }
    }
    axum::Json(json!({ "members": members })).into_response()
}

async fn get_tankoubon_full(
    State(state): State<AppState>,
    auth: Option<axum::extract::Extension<AuthContext>>,
    Path(id): Path<TankId>,
    Query(q): Query<PageParam>,
) -> Response {
    let grouping = match state.repos.groupings.get(&id).await {
        Ok(Some(g)) => g,
        Ok(None) => {
            return not_found(
                "get_tankoubon_full",
                format!("{id} doesn't exist in the database!"),
            )
        }
        Err(e) => {
            return error(
                StatusCode::INTERNAL_SERVER_ERROR,
                "get_tankoubon_full",
                e.to_string(),
            )
        }
    };

    // The stored list may still name archives that are only in the recycle bin (or whose purge
    // raced the marker); a reader asked for the tank's archives, not for the file ids.
    let scope = guest_scope(&state, auth.as_deref()).await;
    let Some(members) = visible_members(
        scope.as_ref(),
        live_members(&state, &grouping.archives).await,
    ) else {
        return not_found(
            "get_tankoubon_full",
            format!("{id} doesn't exist in the database!"),
        );
    };
    let member_ids: std::collections::HashSet<String> =
        members.iter().map(|id| id.to_string()).collect();
    let total = members.len();
    let page = q.page.unwrap_or(-1);
    let page_ids: Vec<ArchiveId> = if page < 0 {
        members
    } else {
        let start = (page as usize) * DEFAULT_PAGE_SIZE;
        members
            .iter()
            .skip(start)
            .take(DEFAULT_PAGE_SIZE)
            .cloned()
            .collect()
    };

    let mut full_data = Vec::with_capacity(page_ids.len());
    for id in &page_ids {
        if let Ok(Some(a)) = state.repos.archives.get(id).await {
            let mut value = serde_json::to_value(ArchiveMetadataJson::from(a))
                .unwrap_or(serde_json::Value::Null);
            if let Some(obj) = value.as_object_mut() {
                let has_split_suggestion = lanrurugi_storage::archive_split_suggestions::ArchiveSplitSuggestionsRepository::new(
                    state.redis.config.clone(),
                )
                .get(id.as_str())
                .await
                .ok()
                .flatten()
                .is_some();
                obj.insert("has_split_suggestion".into(), json!(has_split_suggestion));
            }
            full_data.push(value);
        }
    }
    let filtered = page_ids.len();

    axum::Json(json!({
        "result": {
            "id": grouping.tankid,
            "name": grouping.name,
            "summary": grouping.summary,
            "tags": grouping.tags,
            "progress": grouping.progress,
            "archives": page_ids,
            "chapter_names": grouping
                .chapter_names
                .iter()
                .filter(|c| member_ids.contains(&c.id))
                .cloned()
                .collect::<Vec<_>>(),
            "full_data": full_data,
        },
        "total": total,
        "filtered": filtered,
    }))
    .into_response()
}

const PLACEHOLDER_THUMBNAIL: &[u8] = include_bytes!("../assets/no_thumb.png");

/// A legitimate tankoubon ID is always `TANK_` followed by exactly 10 ASCII digits
/// (`lanrurugi_storage::repository::GroupingRepository`, verified via its own `TANK_??????????`
/// Redis key-scan glob) — anything else must never be used to build a filesystem path. `pub(crate)`
/// (not private) since `categories.rs` needs the exact same shape check to tell a Tankoubon id
/// apart from an archive id when validating category membership.
pub(crate) fn is_valid_tankoubon_id(id: &str) -> bool {
    id.strip_prefix("TANK_")
        .is_some_and(|rest| rest.len() == 10 && rest.bytes().all(|b| b.is_ascii_digit()))
}

/// Serves the tank cover thumbnail (legacy path `<thumb_dir>/TA/<id>.<ext>`), regenerating it
/// on-demand from the tank's first member archive on a cache miss (a brand-new Tankoubon has never
/// had one written, since nothing calls [`update_tankoubon_thumbnail`] automatically) rather than
/// falling straight back to the placeholder.
///
/// Legacy's own `serve_tankoubon_thumbnail` (`Model/Tankoubon.pm`) handles this same cache-miss
/// case by enqueueing a Minion background job and returning 202 — the caller has to notice the
/// job finished and re-request (in practice: reload the page) before a real thumbnail ever shows
/// up, so a freshly-created Tankoubon visibly shows the gray placeholder until someone happens to
/// reload. This port's single-archive thumbnail endpoint (`archives::get_archive_thumbnail`)
/// already solved the equivalent problem by generating synchronously, in-request, the first time
/// it's needed (bounded via [`AppState::thumbnail_singleflight`]) — mirroring that here is a
/// strictly better user experience than porting legacy's own job-queue-and-202 flow, not just a
/// simplification, since the thumbnail is already correct on the very first paint.
#[derive(Debug, Deserialize)]
pub struct GetTankoubonThumbnailParams {
    /// Optional explicit capability override (`jxl`/`webp`/`source`), same contract as the
    /// archive thumbnail/reader endpoints.
    #[serde(default)]
    format: Option<String>,
    /// The cover version a search result reported, as for archive covers.
    #[serde(default)]
    cv: Option<String>,
}

/// `<thumb_dir>/TA/<id>.<ext>`: where a tankoubon's cover is kept in `format`.
pub(crate) fn tankoubon_cover_path(
    state: &AppState,
    id: &str,
    format: lanrurugi_scanner::thumbnail::ThumbFormat,
) -> std::path::PathBuf {
    state
        .library
        .thumb_dir
        .join("TA")
        .join(format!("{id}.{}", format.extension()))
}

async fn get_tankoubon_thumbnail(
    State(state): State<AppState>,
    auth: Option<axum::extract::Extension<AuthContext>>,
    Path(id): Path<TankId>,
    Query(params): Query<GetTankoubonThumbnailParams>,
    headers: axum::http::HeaderMap,
) -> Response {
    if let Some(scope) = guest_scope(&state, auth.as_deref()).await {
        let members = match state.repos.groupings.get(&id).await {
            Ok(Some(g)) => g.archives,
            _ => Vec::new(),
        };
        if visible_members(Some(&scope), members).is_none() {
            return not_found(
                "get_tankoubon_thumbnail",
                format!("{id} doesn't exist in the database!"),
            );
        }
    }
    // See `is_valid_tankoubon_id`'s docs: this endpoint (like `archives::get_archive_thumbnail`)
    // builds a filesystem path directly from `id` without a repository lookup first, so an
    // unvalidated value containing `/` or `..` would otherwise escape `thumb_dir`.
    const THUMB_CACHE: &str = "private, no-cache";
    let thumb_cache = if params.cv.is_some() {
        crate::archives::THUMB_CACHE_VERSIONED
    } else {
        THUMB_CACHE
    };
    if !is_valid_tankoubon_id(id.as_str()) {
        return (
            [
                (header::CONTENT_TYPE, "image/png"),
                (header::CACHE_CONTROL, THUMB_CACHE),
            ],
            PLACEHOLDER_THUMBNAIL,
        )
            .into_response();
    }
    let client_support =
        crate::archives::ClientImageSupport::from_request(&headers, params.format.as_deref());
    // Same reasoning as `archives::get_archive_thumbnail`'s own name lookup: the URL carries only
    // the opaque ID, so without this a saved cover is named per the URL's last segment.
    let tankoubon_name = match state.repos.groupings.name(&id).await {
        Ok(Some(name)) => name,
        _ => id.to_string(),
    };
    let thumbnail_response = |content_type: &'static str, bytes: bytes::Bytes| {
        crate::archives::thumbnail_http_response(&headers, content_type, bytes, thumb_cache, || {
            crate::archives::disposition_header(&crate::archives::thumbnail_disposition_for(
                &tankoubon_name,
                None,
                content_type,
            ))
        })
    };
    let thumb_settings = crate::archives::thumb_settings(&state).await;
    let desired_format =
        crate::archives::desired_thumbnail_format(client_support, thumb_settings.format);
    if let Some((content_type, bytes)) =
        read_tankoubon_thumbnail_format(&state, id.as_str(), desired_format).await
    {
        return thumbnail_response(content_type, bytes);
    }
    if let Some((content_type, bytes)) = regenerate_tankoubon_thumbnail_on_demand(
        &state,
        &id,
        desired_format,
        thumb_settings.quality,
    )
    .await
    {
        return thumbnail_response(content_type, bytes);
    }
    if let Some((content_type, bytes)) =
        read_tankoubon_thumbnail_from_disk(&state, id.as_str(), client_support).await
    {
        return thumbnail_response(content_type, bytes);
    }
    thumbnail_response(
        "image/png",
        bytes::Bytes::from_static(PLACEHOLDER_THUMBNAIL),
    )
}

async fn read_tankoubon_thumbnail_from_disk(
    state: &AppState,
    id: &str,
    support: crate::archives::ClientImageSupport,
) -> Option<(&'static str, bytes::Bytes)> {
    for format in crate::archives::thumbnail_formats_for(support) {
        let path = tankoubon_cover_path(state, id, format);
        if let Ok(contents) = tokio::fs::read(&path).await {
            return Some((format.content_type(), bytes::Bytes::from(contents)));
        }
    }
    None
}

async fn read_tankoubon_thumbnail_format(
    state: &AppState,
    id: &str,
    format: lanrurugi_scanner::thumbnail::ThumbFormat,
) -> Option<(&'static str, bytes::Bytes)> {
    let path = tankoubon_cover_path(state, id, format);
    if let Ok(contents) = tokio::fs::read(&path).await {
        return Some((format.content_type(), bytes::Bytes::from(contents)));
    }
    None
}

async fn read_tankoubon_thumb_settings(
    state: &AppState,
) -> lanrurugi_scanner::thumbnail::ThumbSettings {
    match state.redis.config.get().await {
        Ok(mut conn) => lanrurugi_scanner::thumbnail::read_settings(&mut conn).await,
        Err(_) => lanrurugi_scanner::thumbnail::ThumbSettings {
            format: lanrurugi_scanner::thumbnail::ThumbFormat::Webp,
            quality: 85,
        },
    }
}

async fn remove_tankoubon_thumbnail_files(state: &AppState, id: &str) {
    for format in lanrurugi_scanner::thumbnail::ThumbFormat::ALL {
        let path = state
            .library
            .thumb_dir
            .join("TA")
            .join(format!("{id}.{}", format.extension()));
        let _ = tokio::fs::remove_file(&path).await;
    }
}

/// Extracts `local_page` of `archive` and writes it straight to the tank's own cover thumbnail
/// path (`<thumb_dir>/TA/<id>.<ext>>`), without touching that archive's own thumbnail — the one
/// piece of work every tank-cover write path (`regenerate_tankoubon_thumbnail_on_demand`,
/// `update_tankoubon_thumbnail`, `sync_tankoubon_thumbnail_with_first_archive`) needs, so it's
/// factored out rather than repeated three times.
async fn generate_tankoubon_cover(
    state: &AppState,
    id: &str,
    archive: &lanrurugi_core::entities::Archive,
    local_page: u32,
    format: lanrurugi_scanner::thumbnail::ThumbFormat,
    quality: u8,
) -> Result<std::path::PathBuf, String> {
    let dir = state.library.thumb_dir.join("TA");
    tokio::fs::create_dir_all(&dir)
        .await
        .map_err(|e| e.to_string())?;
    let output = dir.join(format!("{id}.{}", format.extension()));
    lanrurugi_scanner::thumbnail::generate(
        std::path::PathBuf::from(&archive.file),
        local_page as usize,
        output.clone(),
        format,
        quality,
    )
    .await
    .map_err(|e| e.to_string())?;
    Ok(output)
}

/// Picks the tank's first member archive (reading order — matches legacy's own
/// `zrangebyscore($tank_id, 1, '+inf', 'LIMIT', 0, 1)` in its `tank_thumbnail_task` Minion job) and
/// extracts *its* cover as the tank's own cover. `None` (falls through to the placeholder) for a
/// not-found or empty Tankoubon, or if the picked archive itself can't be read/decoded.
async fn regenerate_tankoubon_thumbnail_on_demand(
    state: &AppState,
    id: &TankId,
    format: lanrurugi_scanner::thumbnail::ThumbFormat,
    quality: u8,
) -> Option<(&'static str, bytes::Bytes)> {
    let grouping = state.repos.groupings.get(id).await.ok().flatten()?;
    let first_arc_id = grouping.archives.first()?;
    let archive = state
        .repos
        .archives
        .get(first_arc_id)
        .await
        .ok()
        .flatten()?;

    state
        .thumbnail_singleflight
        .run(
            format!("tank:{id}:{}:{quality}", format.extension()),
            {
                let state = state.clone();
                let id = id.clone();
                move || async move {
                    match generate_tankoubon_cover(
                        &state,
                        id.as_str(),
                        &archive,
                        1,
                        format,
                        quality,
                    )
                    .await
                    {
                        Ok(_) => read_tankoubon_thumbnail_format(&state, id.as_str(), format).await,
                        Err(e) => {
                            tracing::warn!(%id, error = %e, "on-demand tank thumbnail generation failed");
                            None
                        }
                    }
                }
            },
        )
        .await
}

/// Keeps a tank's cover following its first member archive whenever the archive list changes —
/// but only while [`Grouping::thumbnail_manual`] is still `false`, *and* first validates a manual
/// cover's own source is still real (see [`validate_manual_thumbnail_source`]): a cover someone
/// explicitly picked is sticky across ordinary archive-list edits, but if the specific archive
/// (and page) it was extracted from has itself left the tank — or shrunk past that page on a
/// rescan, or been deleted from the library outright — it isn't a valid cover for *this* tank
/// anymore regardless of the sticky rule, and gets reset the same as if no manual pick had ever
/// been made. An empty Tankoubon (no members left, whether from ordinary edits or from a reset
/// above) has nothing to follow, so any stale cached cover is removed instead, falling back to the
/// placeholder like a brand-new tank would.
///
/// Callers pass the *previous* first archive id so the ordinary (non-reset) path only does work
/// when it actually changed — removing archive #3 out of a 5-member tank doesn't need a cover
/// regen, only a change to `archives[0]` does. A reset always regenerates/clears unconditionally —
/// via [`force_apply_first_archive_cover`], not the `old_first`-gated helper, since a stale-manual
/// reset landing on a tank that's *still* empty (its last member was removed at the same time the
/// stale source was noticed) must not be skipped just because "no first archive" didn't change.
pub(crate) async fn sync_tankoubon_thumbnail_with_first_archive(
    state: &AppState,
    grouping: &Grouping,
    old_first: Option<&ArchiveId>,
) {
    if grouping.thumbnail_manual {
        if validate_manual_thumbnail_source(state, grouping).await {
            return;
        }
        let reset = state
            .lifecycle
            .update_tank(&grouping.tankid, |g| {
                g.thumbnail_manual = false;
                g.thumbnail_source_archive = None;
                g.thumbnail_source_page = None;
            })
            .await;
        let reset = match reset {
            Ok(Some(reset)) => reset,
            Ok(None) => return,
            Err(e) => {
                tracing::warn!(id = %grouping.tankid, error = %e, "failed to reset stale manual tank thumbnail source");
                return;
            }
        };
        force_apply_first_archive_cover(state, &reset, reset.archives.first()).await;
        return;
    }
    apply_first_archive_cover(state, grouping, old_first).await;
}

/// `true` if a manually-picked cover's recorded source (archive + page) still makes sense for
/// `grouping`'s *current* member list — the archive is still a member, it still exists at all, and
/// its own current page count still covers the recorded page (checked live, not against a stored
/// snapshot, since a rescan can shrink a page count out from under an old pick). Only ever called
/// while `grouping.thumbnail_manual` is already `true` (the caller's own gate) — a *missing*
/// `thumbnail_source_archive` in that state means "manual, but not verifiable" rather than
/// "nothing to check": a real, real data state (not just theoretical) for any tank that had a
/// cover set manually before this field existed, which must resolve to `false` here so it
/// self-heals into the fully-tracked shape on its next archive-list edit, not stay permanently
/// un-resettable because there's nothing recorded to invalidate.
async fn validate_manual_thumbnail_source(state: &AppState, grouping: &Grouping) -> bool {
    let Some(source_id) = &grouping.thumbnail_source_archive else {
        return false;
    };
    if !grouping.archives.contains(source_id) {
        return false;
    }
    let Some(archive) = state.repos.archives.get(source_id).await.ok().flatten() else {
        return false;
    };
    grouping
        .thumbnail_source_page
        .is_some_and(|p| p >= 1 && p <= archive.pagecount)
}

/// Skips the work entirely if the first archive didn't actually change — the common case for most
/// archive-list edits (removing archive #3 out of a 5-member tank doesn't touch `archives[0]`).
/// See [`force_apply_first_archive_cover`] for the actual work and for the unconditional variant
/// the stale-manual-reset path needs instead.
async fn apply_first_archive_cover(
    state: &AppState,
    grouping: &Grouping,
    old_first: Option<&ArchiveId>,
) {
    let new_first = grouping.archives.first();
    if old_first == new_first {
        return;
    }
    force_apply_first_archive_cover(state, grouping, new_first).await;
}

/// The actual "generate from the current first member, or clear if there is none" work, with no
/// "did it change" gate of its own — always runs. Shared by [`apply_first_archive_cover`] (which
/// adds that gate back for the ordinary auto-follow path) and the just-reset-a-stale-manual-cover
/// path in [`sync_tankoubon_thumbnail_with_first_archive`], which calls this directly: a reset
/// landing on a tank that's still empty (its last member left at the same moment the stale source
/// was noticed) must still clear the cached file even though "no first archive" technically didn't
/// change from the reset snapshot's own perspective.
async fn force_apply_first_archive_cover(
    state: &AppState,
    grouping: &Grouping,
    new_first: Option<&ArchiveId>,
) {
    match new_first {
        Some(first_arc_id) => {
            let Some(archive) = state.repos.archives.get(first_arc_id).await.ok().flatten() else {
                return;
            };
            let thumb_settings = read_tankoubon_thumb_settings(state).await;
            if let Err(e) = generate_tankoubon_cover(
                state,
                grouping.tankid.as_str(),
                &archive,
                1,
                thumb_settings.format,
                thumb_settings.quality,
            )
            .await
            {
                tracing::warn!(id = %grouping.tankid, error = %e, "failed to sync tank thumbnail with new first archive");
            }
        }
        None => remove_tankoubon_thumbnail_files(state, grouping.tankid.as_str()).await,
    }
}

/// Maps a Tankoubon-wide global page number to the real member archive and that archive's own
/// local page number it falls in — matches legacy's `Model::Tankoubon::translate_global_page`.
/// Thin wrapper over `GroupingRepository::resolve_global_page` (the actual walk-and-sum logic now
/// lives there, shared with `bookmarks.rs`/`stamps.rs`'s own Tankoubon routes) — drops the
/// `archive_index` that method also returns (no caller here needs it) and collapses a storage
/// error into `None`, same "a lookup failure just means no match" tolerance the original private
/// version of this function had via its own `.ok().flatten()`.
async fn resolve_global_page(
    state: &AppState,
    archives: &[ArchiveId],
    global_page: u32,
) -> Option<(ArchiveId, u32)> {
    state
        .repos
        .groupings
        .resolve_global_page(&state.repos.archives, archives, global_page)
        .await
        .ok()
        .flatten()
        .map(|(id, page, _index)| (id, page))
}

/// Resolves a Tankoubon id + Tankoubon-global page number down to the real member archive id and
/// that archive's own local page number, looking the Tankoubon itself up first (unlike
/// [`resolve_global_page`] above, which takes an already-fetched `archives` list) — shared by
/// `bookmarks.rs`/`stamps.rs`'s own Tankoubon-page-addressed routes (`/tankoubons/{id}/bookmarks/
/// {page}`, `/tankoubons/{id}/stamps/{page}`), which need this exact "look up the grouping, then
/// resolve the page" sequence and have no `Grouping` of their own to hand in. Returns the
/// `Response` to send back directly (a `404`/`400`/`500`) on any resolution failure, so call sites
/// can `let (archive_id, local_page) = match resolve_tank_page(...).await { Ok(v) => v, Err(r) =>
/// return r };` without duplicating the same three failure branches at every call site.
// The `Err` type is axum's `Response` — the shape this module's own error helper produces
// and its callers return directly — so boxing it would ripple through every `?` here for
// no gain on a path that has already failed.
#[allow(clippy::result_large_err)]
pub(crate) async fn resolve_tank_page(
    state: &AppState,
    tank_id: &TankId,
    op: &str,
    global_page: u32,
) -> Result<(ArchiveId, u32), Response> {
    let grouping = match state.repos.groupings.get(tank_id).await {
        Ok(Some(g)) => g,
        Ok(None) => {
            return Err(not_found(
                op,
                format!("{tank_id} doesn't exist in the database!"),
            ))
        }
        Err(e) => return Err(error(StatusCode::INTERNAL_SERVER_ERROR, op, e.to_string())),
    };
    match state
        .repos
        .groupings
        .resolve_global_page(&state.repos.archives, &grouping.archives, global_page)
        .await
    {
        Ok(Some((archive_id, local_page, _index))) => Ok((archive_id, local_page)),
        Ok(None) => Err(error(
            StatusCode::BAD_REQUEST,
            op,
            format!("Page {global_page} is out of range for this tankoubon."),
        )),
        Err(e) => Err(error(StatusCode::INTERNAL_SERVER_ERROR, op, e.to_string())),
    }
}

#[derive(Debug, Deserialize)]
pub struct UpdateTankoubonThumbnailParams {
    page: Option<u32>,
}

/// Sets the Tankoubon's own cover thumbnail from a page within one of its member archives,
/// addressed by a *global* (Tankoubon-wide, not per-archive) page number — matches legacy's
/// `Model::Tankoubon::update_tankoubon_thumbnail` exactly: resolve the global page via
/// [`resolve_global_page`] and generate that member archive's own page as the cover ([shared with
/// the on-demand/auto-follow paths via [`generate_tankoubon_cover`]).
///
/// Also marks the tank's cover as manually chosen (`thumbnail_manual = true`) — additive beyond
/// legacy, which has no such flag: from this point on, [`sync_tankoubon_thumbnail_with_first_archive`]
/// leaves this cover alone even if the archive list changes later, since the user picked this
/// specific page on purpose.
async fn update_tankoubon_thumbnail(
    State(state): State<AppState>,
    Path(id): Path<TankId>,
    Query(params): Query<UpdateTankoubonThumbnailParams>,
) -> Response {
    let page = params.page.unwrap_or(1);
    let grouping = match state.repos.groupings.get(&id).await {
        Ok(Some(g)) => g,
        Ok(None) => {
            return not_found(
                "update_tankoubon_thumbnail",
                format!("{id} doesn't exist in the database!"),
            )
        }
        Err(e) => {
            return error(
                StatusCode::INTERNAL_SERVER_ERROR,
                "update_tankoubon_thumbnail",
                e.to_string(),
            )
        }
    };

    let Some((arc_id, local_page)) = resolve_global_page(&state, &grouping.archives, page).await
    else {
        return error(
            StatusCode::BAD_REQUEST,
            "update_tankoubon_thumbnail",
            format!("Page {page} is out of range for this tankoubon."),
        );
    };

    let archive = match state.repos.archives.get(&arc_id).await {
        Ok(Some(a)) => a,
        Ok(None) => {
            return not_found(
                "update_tankoubon_thumbnail",
                format!("{arc_id} does not exist."),
            )
        }
        Err(e) => {
            return error(
                StatusCode::INTERNAL_SERVER_ERROR,
                "update_tankoubon_thumbnail",
                e.to_string(),
            )
        }
    };

    let thumb_settings = read_tankoubon_thumb_settings(&state).await;
    let output = match generate_tankoubon_cover(
        &state,
        id.as_str(),
        &archive,
        local_page,
        thumb_settings.format,
        thumb_settings.quality,
    )
    .await
    {
        Ok(path) => path,
        Err(e) => return error(StatusCode::BAD_REQUEST, "update_tankoubon_thumbnail", e),
    };
    // Same as an archive's cover: another format's file would keep showing the old page, and an
    // on-demand regeneration draws the first member's first page, so every format is written now.
    for other in lanrurugi_scanner::thumbnail::ThumbFormat::ALL {
        if other == thumb_settings.format {
            continue;
        }
        let written = generate_tankoubon_cover(
            &state,
            id.as_str(),
            &archive,
            local_page,
            other,
            thumb_settings.quality,
        )
        .await;
        if let Err(e) = written {
            tracing::warn!(%id, format = other.extension(), error = %e, "could not write the new cover in another format");
            crate::archives::remove_stale_cover(&tankoubon_cover_path(&state, id.as_str(), other))
                .await;
        }
    }
    crate::archives::mark_cover_written(&output).await;

    // The cover render took a while: only these fields, onto the tank as it is now.
    let marked = state
        .lifecycle
        .update_tank(&id, |g| {
            g.thumbnail_manual = true;
            g.thumbnail_source_archive = Some(arc_id);
            g.thumbnail_source_page = Some(local_page);
        })
        .await;
    if let Err(e) = marked {
        tracing::warn!(%id, error = %e, "failed to persist thumbnail_manual flag");
    }

    ok(
        "update_tankoubon_thumbnail",
        [("new_thumbnail", json!(output.display().to_string()))],
    )
}

/// Brings the search index from `old` to `new` (membership, the tank's own tags, its title). Run
/// through `update_then`, under the tank's lock: these are diffs.
/// Drops `date_added:`/`timestamp:` from every tankoubon's own tags, with the search index brought
/// along. Runs on each start; every write already keeps them out (`GroupingRepository`), so this
/// only meets tankoubons written before that or by another client.
pub async fn clean_tankoubon_date_tags(state: &AppState) {
    let Ok(groupings) = state.repos.groupings.list_all().await else {
        return;
    };
    for grouping in groupings
        .into_iter()
        .filter(|g| lanrurugi_core::entities::without_single_valued_tags(&g.tags) != g.tags)
    {
        let id = grouping.tankid.clone();
        let _ = state.lifecycle.update_tank(&id, |_| {}).await;
    }
}

async fn update_tankoubon_progress(
    State(state): State<AppState>,
    Path((id, page)): Path<(TankId, u32)>,
) -> Response {
    let now = SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .map(|d| d.as_secs())
        .unwrap_or(0);
    match state
        .lifecycle
        .update_tank(&id, |g| {
            g.progress = page;
            // `sortby=lastread` (the library's "recently read" panel) ranks a Tankoubon by its own
            // `lastreadtime`: reading a tank says nothing about reading one of its volumes
            // standalone, so the members' own timestamps stay untouched.
            g.lastreadtime = Some(now as i64);
        })
        .await
    {
        Ok(None) => not_found(
            "update_tank_progress",
            format!("{id} doesn't exist in the database!"),
        ),
        Ok(Some(_grouping)) => axum::Json(json!({
            "id": id,
            "operation": "update_tank_progress",
            "page": page,
            "lastreadtime": now,
            "success": 1,
        }))
        .into_response(),
        Err(e) => error(
            StatusCode::INTERNAL_SERVER_ERROR,
            "update_tank_progress",
            e.to_string(),
        ),
    }
}

async fn update_tankoubon(
    State(state): State<AppState>,
    Path(id): Path<TankId>,
    auth: Option<axum::extract::Extension<AuthContext>>,
    axum::Json(body): axum::Json<UpdateTankoubonBody>,
) -> Response {
    // Captured before `body.metadata` is moved out of below.
    let tags_set_explicitly = body.metadata.as_ref().is_some_and(|m| m.tags.is_some());
    // A stale edit page can post ids whose archives are gone; dropping them here keeps a save from
    // resurrecting a dead member in the listing.
    let archive_ids: Option<Vec<ArchiveId>> = match body.archives {
        Some(archives) => {
            let ids: Vec<ArchiveId> = archives.into_iter().map(ArchiveId).collect();
            Some(live_members(&state, &ids).await)
        }
        None => None,
    };
    // Auto-fills the Tankoubon's own tags with whatever's common across all the member archives
    // being set here (e.g. the same `artist:` tag on every volume) — but only when tags haven't
    // been given a real value yet and this same request isn't itself setting them, so this fires
    // once, right after the frontend's create-Tankoubon flow first populates the member list.
    // Read before taking the tank's lock; applied inside it only if the tags are still empty.
    let common_tags = match &archive_ids {
        Some(ids) if !tags_set_explicitly && !ids.is_empty() => {
            Some(common_member_tags(&state, ids).await)
        }
        _ => None,
    };

    let mut old_name = String::new();
    let mut old_summary = String::new();
    let mut old_archives: Vec<ArchiveId> = Vec::new();
    let mut old_chapter_names: Vec<lanrurugi_core::entities::ChapterNameEntry> = Vec::new();
    let mut old_tags = String::new();
    let mut non_rating_change = false;
    let updated = state
        .lifecycle
        .update_tank(&id, |grouping| {
            old_name = grouping.name.clone();
            old_summary = grouping.summary.clone();
            old_archives = grouping.archives.clone();
            old_chapter_names = grouping.chapter_names.clone();
            // `updated_at` is bumped below, but only if something other than a bare rating change
            // actually happened — see that check's own comment for why a rating alone is excluded.
            old_tags = grouping.tags.clone();

            if let Some(metadata) = body.metadata {
                if let Some(name) = metadata.name {
                    non_rating_change = true;
                    grouping.name = name;
                }
                if let Some(summary) = metadata.summary {
                    non_rating_change = true;
                    grouping.summary = summary;
                }
                if let Some(tags) = metadata.tags {
                    grouping.tags = if metadata.append.unwrap_or(false) && !grouping.tags.is_empty()
                    {
                        format!("{},{}", grouping.tags, tags)
                    } else {
                        tags
                    };
                }
                if let Some(chapter_names) = metadata.chapter_names {
                    non_rating_change = true;
                    grouping.chapter_names = chapter_names;
                }
            }
            // Resending the current member list (a merge of a lone Tankoubon into itself) is not
            // an edit: no `updated_at` bump, no activity record.
            if let Some(archive_ids) = archive_ids.filter(|ids| *ids != grouping.archives) {
                non_rating_change = true;
                if grouping.tags.is_empty()
                    && let Some(common_tags) = common_tags
                {
                    grouping.tags = common_tags;
                }
                grouping.archives = archive_ids;
            }

            // A rating-only change (the reader's star widget, right-click-to-clear included) must
            // not bump `updated_at` — rating a Tankoubon you've already read/sorted shouldn't kick
            // it back to the top of a date-sorted library view the way an actual content edit
            // should. Compares the tags with their `rating:` entries stripped, so a request that
            // changes both rating AND another tag still counts as an edit.
            if !non_rating_change && strip_rating_tag(&old_tags) != strip_rating_tag(&grouping.tags)
            {
                non_rating_change = true;
            }
            if non_rating_change {
                grouping.updated_at = Some(
                    SystemTime::now()
                        .duration_since(UNIX_EPOCH)
                        .map(|d| d.as_secs())
                        .unwrap_or(0),
                );
            }
        })
        .await;
    let old_first = old_archives.first().cloned();

    match updated {
        Ok(None) => not_found(
            "update_tankoubon",
            format!("{id} doesn't exist in the database!"),
        ),
        Ok(Some(grouping)) => {
            sync_tankoubon_thumbnail_with_first_archive(&state, &grouping, old_first.as_ref())
                .await;

            // Split the same way `archives.rs::update_archive_metadata` splits
            // `ARCHIVE_RATING_UPDATE` from `ARCHIVE_METADATA_UPDATE` — `non_rating_change` above
            // already carries the exact "was this genuinely more than a rating tweak" signal
            // (computed for the unrelated `updated_at` sort-bump suppression, reused here), so no
            // second detection pass is needed. This endpoint recorded no activity at all before —
            // see `TANKOUBON_METADATA_UPDATE`'s own docs.
            let old_tag_set: std::collections::HashSet<&str> = old_tags
                .split(',')
                .map(str::trim)
                .filter(|t| !t.is_empty())
                .collect();
            let new_tag_set: std::collections::HashSet<&str> = grouping
                .tags
                .split(',')
                .map(str::trim)
                .filter(|t| !t.is_empty())
                .collect();
            let tags_added: Vec<&str> = new_tag_set.difference(&old_tag_set).copied().collect();
            let tags_removed: Vec<&str> = old_tag_set.difference(&new_tag_set).copied().collect();
            let target = ActivityTarget {
                id: Some(id.0.clone()),
                label: Some(grouping.name.clone()),
                kind: Some("tankoubon".to_string()),
            };
            // Diff the member list here: `PUT /tankoubons/{id}` is the batch drawer's own path
            // (merge into a new or existing Tankoubon), which used to leave no per-member trail.
            let old_member_ids: std::collections::HashSet<&ArchiveId> =
                old_archives.iter().collect();
            let new_member_ids: std::collections::HashSet<&ArchiveId> =
                grouping.archives.iter().collect();
            let members_added: Vec<&ArchiveId> = grouping
                .archives
                .iter()
                .filter(|a| !old_member_ids.contains(*a))
                .collect();
            let members_removed: Vec<&ArchiveId> = old_archives
                .iter()
                .filter(|a| !new_member_ids.contains(*a))
                .collect();
            let old_chapter_map: std::collections::HashMap<&str, &str> = old_chapter_names
                .iter()
                .map(|c| (c.id.as_str(), c.name.as_str()))
                .collect();
            let new_chapter_map: std::collections::HashMap<&str, &str> = grouping
                .chapter_names
                .iter()
                .map(|c| (c.id.as_str(), c.name.as_str()))
                .collect();
            let mut chapter_ids: Vec<&str> = old_chapter_map
                .keys()
                .chain(new_chapter_map.keys())
                .copied()
                .collect();
            chapter_ids.sort_unstable();
            chapter_ids.dedup();
            // Record the member archive's own title alongside its id so the activity feed shows
            // a readable name (and keeps it even if the archive is removed later).
            let mut member_titles: std::collections::HashMap<String, String> =
                std::collections::HashMap::new();
            for archive in members_added.iter().chain(members_removed.iter()) {
                if let Ok(Some(record)) = state.repos.archives.get(archive).await {
                    member_titles.insert(archive.0.clone(), record.title);
                }
            }
            for id in &chapter_ids {
                if !member_titles.contains_key(*id)
                    && let Ok(Some(record)) = state
                        .repos
                        .archives
                        .get(&ArchiveId((*id).to_string()))
                        .await
                {
                    member_titles.insert((*id).to_string(), record.title);
                }
            }
            let chapter_names_changed: Vec<serde_json::Value> = chapter_ids
                .into_iter()
                .filter(|key| old_chapter_map.get(key) != new_chapter_map.get(key))
                .map(|key| {
                    json!({
                        "id": key,
                        "title": member_titles.get(key),
                        "from": old_chapter_map.get(key),
                        "to": new_chapter_map.get(key),
                    })
                })
                .collect();
            if !non_rating_change {
                if !tags_added.is_empty() || !tags_removed.is_empty() {
                    record_manual(
                        &state,
                        auth.as_ref().map(|e| &e.0),
                        action_types::TANKOUBON_RATING_UPDATE,
                        target.clone(),
                        Outcome::Success,
                        Some(json!({ "rating": tags_removed.first() })),
                        Some(json!({ "rating": tags_added.first() })),
                    )
                    .await;
                }
            } else {
                record_manual(
                    &state,
                    auth.as_ref().map(|e| &e.0),
                    action_types::TANKOUBON_METADATA_UPDATE,
                    target.clone(),
                    Outcome::Success,
                    Some(json!({ "name": old_name, "summary": old_summary })),
                    Some(json!({
                        "name": grouping.name,
                        "summary": grouping.summary,
                        "tags_added": tags_added,
                        "tags_removed": tags_removed,
                        "members_added": members_added.clone(),
                        "members_removed": members_removed.clone(),
                        "member_titles": member_titles,
                        "chapter_names_changed": chapter_names_changed,
                    })),
                )
                .await;
            }

            axum::Json(json!({ "operation": "update_tankoubon", "success": 1 })).into_response()
        }
        Err(e) => {
            // A real Redis save failure on the actual update attempt — reuse the same
            // rating-vs-metadata split the success branch uses so a failed rating tweak and a
            // failed real edit aren't indistinguishable in the log.
            let action_type = if non_rating_change {
                action_types::TANKOUBON_METADATA_UPDATE
            } else {
                action_types::TANKOUBON_RATING_UPDATE
            };
            record_manual(
                &state,
                auth.as_ref().map(|e| &e.0),
                action_type,
                ActivityTarget {
                    id: Some(id.0.clone()),
                    label: Some(old_name.clone()),
                    kind: Some("tankoubon".to_string()),
                },
                Outcome::Failure {
                    reason: e.to_string(),
                },
                None,
                None,
            )
            .await;
            error(
                StatusCode::INTERNAL_SERVER_ERROR,
                "update_tankoubon",
                e.to_string(),
            )
        }
    }
}

/// The tag set every one of `archive_ids` shares — e.g. all volumes of the same series sharing
/// the same `artist:` tag. Fetches are parallelized (`join_all`), not a sequential loop — see
/// issue #66 for what that anti-pattern costs when it's on a hot page-load path; this one only
/// runs once per Tankoubon (right after its member list is first populated), but there's no
/// reason to write the same mistake twice. An archive that fails to load contributes nothing (its
/// absence doesn't collapse the whole intersection).
///
/// `date_added:`/`timestamp:` tags are filtered out of each archive's own set before the
/// intersection runs — they're auto-generated bookkeeping (scan time / the source site's own
/// upload time), a fresh, real value per archive, so they could never legitimately be "common"
/// tags anyway. That filtering matters beyond just keeping them out of the result: an archive
/// whose only tags happen to be these (e.g. one the metadata-fetch plugin never ran on) would
/// otherwise contribute an *empty* working set to the intersection and collapse the whole
/// computation to nothing, even when every other member archive shares real tags with each other
/// — a real, observed case (a Tankoubon of otherwise-tagged archives plus one bare "just added"
/// one came back with zero common tags). Such an archive is excluded from the intersection
/// entirely instead, the same as if it had never been given any tags at all.
async fn common_member_tags(state: &AppState, archive_ids: &[ArchiveId]) -> String {
    let tag_sets: Vec<HashSet<String>> = join_all(archive_ids.iter().map(|id| async move {
        let tags = state.repos.archives.get(id).await.ok().flatten()?.tags;
        let set: HashSet<String> = tags
            .as_string()
            .split(',')
            .map(|t| t.trim().to_string())
            .filter(|t| !t.is_empty() && !is_bookkeeping_tag(t))
            .collect();
        (!set.is_empty()).then_some(set)
    }))
    .await
    .into_iter()
    .flatten()
    .collect();

    let Some((first, rest)) = tag_sets.split_first() else {
        return String::new();
    };
    let mut common: Vec<&String> = first
        .iter()
        .filter(|t| rest.iter().all(|s| s.contains(*t)))
        .collect();
    common.sort();
    common.into_iter().cloned().collect::<Vec<_>>().join(", ")
}

/// `date_added`/`timestamp` — see `common_member_tags`'s own docs for why these are excluded from
/// its intersection.
fn is_bookkeeping_tag(tag: &str) -> bool {
    let namespace = tag.split(':').next().unwrap_or(tag);
    namespace == "date_added" || namespace == "timestamp"
}

/// Sorted, comma-joined tag list with every `rating:`-namespaced entry removed — used by
/// `update_tankoubon`'s `updated_at` guard to tell "only the rating changed" apart from "some
/// other tag changed too", by comparing this against both the pre- and post-update tag strings.
/// Sorted (order-independent) and re-joined without whitespace variance so two tag strings that
/// are semantically identical but differ only in comma-spacing or tag order don't spuriously
/// register as a change.
fn strip_rating_tag(tags: &str) -> String {
    let mut kept: Vec<String> = tags
        .split(',')
        .map(str::trim)
        .filter(|t| !t.is_empty())
        .filter(|t| t.split(':').next().unwrap_or(t) != "rating")
        .map(str::to_string)
        .collect();
    kept.sort();
    kept.join(",")
}

#[derive(Debug, Deserialize)]
pub struct UpdateTankoubonBody {
    archives: Option<Vec<String>>,
    metadata: Option<UpdateTankoubonMetadata>,
}

#[derive(Debug, Deserialize)]
pub struct UpdateTankoubonMetadata {
    name: Option<String>,
    summary: Option<String>,
    tags: Option<String>,
    append: Option<bool>,
    chapter_names: Option<Vec<lanrurugi_core::entities::ChapterNameEntry>>,
}

#[derive(serde::Deserialize, Default)]
pub struct DeleteTankParams {
    /// `dissolve` (default): delete the grouping only, members stay in the library.
    /// `recycle`: move every member archive into the recycle bin, then delete the grouping, keeping
    /// the whole Tankoubon restorable as one unit.
    #[serde(default)]
    mode: Option<String>,
}

async fn delete_tankoubon(
    State(state): State<AppState>,
    auth: Option<axum::extract::Extension<AuthContext>>,
    Path(id): Path<TankId>,
    Query(params): Query<DeleteTankParams>,
) -> Response {
    let auth_ref = auth.as_ref().map(|e| &e.0);
    if params.mode.as_deref() == Some("recycle") {
        if let Err(e) = crate::recycle::recycle_tankoubon(&state, &id, auth_ref).await {
            return error(StatusCode::INTERNAL_SERVER_ERROR, "delete_tankoubon", e);
        }
        match dissolve_tankoubon(&state, &id, auth_ref, false).await {
            Ok(()) => {
                record_manual(
                    &state,
                    auth_ref,
                    action_types::TANKOUBON_RECYCLE,
                    ActivityTarget {
                        id: Some(id.0.clone()),
                        label: None,
                        kind: Some("tankoubon".to_string()),
                    },
                    Outcome::Success,
                    None,
                    None,
                )
                .await;
                return axum::Json(json!({
                    "operation": "delete_tankoubon",
                    "success": 1,
                    "recycled": true,
                }))
                .into_response();
            }
            Err(e) => {
                // Members are already in the bin; put them back if the grouping could not be
                // dropped, so the tankoubon is not left half deleted.
                let _ = crate::recycle::restore_tankoubon(&state, id.as_str(), None).await;
                return error(StatusCode::INTERNAL_SERVER_ERROR, "delete_tankoubon", e);
            }
        }
    }
    match dissolve_tankoubon(&state, &id, auth_ref, true).await {
        Ok(()) => {
            axum::Json(json!({ "operation": "delete_tankoubon", "success": 1 })).into_response()
        }
        Err(e) => error(StatusCode::INTERNAL_SERVER_ERROR, "delete_tankoubon", e),
    }
}

async fn dissolve_tankoubon(
    state: &AppState,
    id: &TankId,
    auth: Option<&AuthContext>,
    record_activity: bool,
) -> Result<(), String> {
    // For a failure's activity record: the delete itself returns the record only when it worked.
    let name_before = state.repos.groupings.name(id).await.ok().flatten();
    match state.lifecycle.delete_tank(id).await {
        Ok(old) => {
            let old_archives = old.as_ref().map(|g| g.archives.clone()).unwrap_or_default();
            let old_name = old.as_ref().map(|g| g.name.clone()).unwrap_or_default();
            // Push this Tankoubon's translation switch down onto each former member's own key
            // before it's gone — otherwise every member would silently revert to "off" the instant
            // it loses the collection it inherited its setting from.
            let scope_repo = lanrurugi_translate::settings::TranslationScopeRepository::new(
                state.redis.config.clone(),
            );
            if let Err(e) = scope_repo.inherit_from_tankoubon(id, &old_archives).await {
                tracing::warn!(%id, error = %e, "failed to push translation scope down to former tankoubon members");
            }

            if record_activity {
                record_manual(
                    state,
                    auth,
                    action_types::TANKOUBON_DELETE,
                    ActivityTarget {
                        id: Some(id.0.clone()),
                        label: Some(old_name).filter(|n| !n.is_empty()),
                        kind: Some("tankoubon".to_string()),
                    },
                    Outcome::Success,
                    None,
                    None,
                )
                .await;
            }
            Ok(())
        }
        Err(e) => {
            // A real Redis delete failure on the actual delete attempt (not the earlier best-
            // effort lookup) — the user's delete genuinely didn't take effect.
            if record_activity {
                record_manual(
                    state,
                    auth,
                    action_types::TANKOUBON_DELETE,
                    ActivityTarget {
                        id: Some(id.0.clone()),
                        label: name_before.filter(|n| !n.is_empty()),
                        kind: Some("tankoubon".to_string()),
                    },
                    Outcome::Failure {
                        reason: e.to_string(),
                    },
                    None,
                    None,
                )
                .await;
            }
            Err(e.to_string())
        }
    }
}

async fn add_to_tankoubon(
    State(state): State<AppState>,
    auth: Option<axum::extract::Extension<AuthContext>>,
    Path((id, archive)): Path<(TankId, ArchiveId)>,
) -> Response {
    let archive_title = match state.repos.archives.get(&archive).await {
        Ok(Some(record)) => Some(record.title),
        _ => {
            return error(
                StatusCode::BAD_REQUEST,
                "add_to_tankoubon",
                format!("{archive} does not exist in the database."),
            );
        }
    };
    let mut old_first = None;
    let mut newly_added = false;
    let updated = state
        .lifecycle
        .update_tank(&id, |grouping| {
            old_first = grouping.archives.first().cloned();
            newly_added = !grouping.archives.contains(&archive);
            if newly_added {
                grouping.archives.push(archive.clone());
            }
        })
        .await;
    match updated {
        Ok(None) => not_found(
            "add_to_tankoubon",
            format!("{id} doesn't exist in the database!"),
        ),
        Ok(Some(grouping)) => {
            if newly_added {
                sync_tankoubon_thumbnail_with_first_archive(&state, &grouping, old_first.as_ref())
                    .await;
            }
            if newly_added {
                record_manual(
                    &state,
                    auth.as_ref().map(|e| &e.0),
                    action_types::TANKOUBON_MEMBER_ADD,
                    ActivityTarget {
                        id: Some(id.0.clone()),
                        label: Some(grouping.name.clone()).filter(|n| !n.is_empty()),
                        kind: Some("tankoubon".to_string()),
                    },
                    Outcome::Success,
                    None,
                    Some(match &archive_title {
                        Some(title) => json!({ "archive": archive.0, "title": title }),
                        None => json!({ "archive": archive.0 }),
                    }),
                )
                .await;
            }
            axum::Json(json!({ "operation": "add_to_tankoubon", "success": 1 })).into_response()
        }
        Err(e) => {
            // Only worth recording when this was actually a real member-add attempt (`newly_added`
            // — a no-op re-add that failed to save is uninteresting, same triviality reasoning
            // legacy would apply). A real Redis save failure here is a genuine failed add.
            if newly_added {
                record_manual(
                    &state,
                    auth.as_ref().map(|e| &e.0),
                    action_types::TANKOUBON_MEMBER_ADD,
                    ActivityTarget {
                        id: Some(id.0.clone()),
                        label: None,
                        kind: Some("tankoubon".to_string()),
                    },
                    Outcome::Failure {
                        reason: e.to_string(),
                    },
                    None,
                    None,
                )
                .await;
            }
            error(
                StatusCode::INTERNAL_SERVER_ERROR,
                "add_to_tankoubon",
                e.to_string(),
            )
        }
    }
}

async fn remove_from_tankoubon(
    State(state): State<AppState>,
    auth: Option<axum::extract::Extension<AuthContext>>,
    Path((id, archive)): Path<(TankId, ArchiveId)>,
) -> Response {
    let archive_title = state
        .repos
        .archives
        .get(&archive)
        .await
        .ok()
        .flatten()
        .map(|record| record.title);
    let mut old_first = None;
    let mut was_present = false;
    let updated = state
        .lifecycle
        .update_tank(&id, |grouping| {
            old_first = grouping.archives.first().cloned();
            was_present = grouping.archives.contains(&archive);
            grouping.archives.retain(|a| a != &archive);
        })
        .await;
    match updated {
        Ok(None) => not_found(
            "remove_from_tankoubon",
            format!("{id} doesn't exist in the database!"),
        ),
        Ok(Some(grouping)) => {
            if was_present {
                sync_tankoubon_thumbnail_with_first_archive(&state, &grouping, old_first.as_ref())
                    .await;
            }
            if was_present {
                record_manual(
                    &state,
                    auth.as_ref().map(|e| &e.0),
                    action_types::TANKOUBON_MEMBER_REMOVE,
                    ActivityTarget {
                        id: Some(id.0.clone()),
                        label: Some(grouping.name.clone()).filter(|n| !n.is_empty()),
                        kind: Some("tankoubon".to_string()),
                    },
                    Outcome::Success,
                    Some(match &archive_title {
                        Some(title) => json!({ "archive": archive.0, "title": title }),
                        None => json!({ "archive": archive.0 }),
                    }),
                    None,
                )
                .await;
            }
            axum::Json(json!({ "operation": "remove_from_tankoubon", "success": 1 }))
                .into_response()
        }
        Err(e) => {
            // Same "only a real attempted change" gating as `add_to_tankoubon`'s own failure
            // record — `was_present` means the archive really was being removed, not a no-op.
            if was_present {
                record_manual(
                    &state,
                    auth.as_ref().map(|e| &e.0),
                    action_types::TANKOUBON_MEMBER_REMOVE,
                    ActivityTarget {
                        id: Some(id.0.clone()),
                        label: None,
                        kind: Some("tankoubon".to_string()),
                    },
                    Outcome::Failure {
                        reason: e.to_string(),
                    },
                    None,
                    None,
                )
                .await;
            }
            error(
                StatusCode::INTERNAL_SERVER_ERROR,
                "remove_from_tankoubon",
                e.to_string(),
            )
        }
    }
}

/// POST /api/tankoubons/{id}/ai/rename-suggestions
///
/// Sends the tankoubon title, member archive names, and order to DeepSeek and returns
/// AI-generated rename suggestions (tankoubon name + per-archive chapter names).
/// The LLM key must be configured; returns 400 if not.
async fn ai_rename_suggestions(
    State(state): State<AppState>,
    Path(id): Path<lanrurugi_core::ids::TankId>,
) -> Response {
    let tank = match state.repos.groupings.get(&id).await {
        Ok(Some(t)) => t,
        Ok(None) => return not_found("ai_rename", format!("{id} does not exist.")),
        Err(e) => {
            return error(
                StatusCode::INTERNAL_SERVER_ERROR,
                "ai_rename",
                e.to_string(),
            )
        }
    };

    // Collect member archive titles in order
    let mut members: Vec<(String, String)> = Vec::new();
    for member_id in &tank.archives {
        if let Ok(Some(archive)) = state
            .repos
            .archives
            .get(&lanrurugi_core::ids::ArchiveId(member_id.to_string()))
            .await
        {
            members.push((member_id.to_string(), archive.title.clone()));
        }
    }
    if members.is_empty() {
        return error(
            StatusCode::BAD_REQUEST,
            "ai_rename",
            "Tankoubon has no member archives.",
        );
    }

    let outcome = request_rename(&state, &tank.name, &members).await;

    match outcome {
        Ok(response) => axum::Json(serde_json::json!({
            "suggestions": response.suggestions,
            "original_member_names": members.iter().map(|(id, title)|
                serde_json::json!({"id": id, "title": title, "index": members.iter().position(|(mid, _)| mid == id).map(|i| i + 1).unwrap_or(0)})
            ).collect::<Vec<_>>(),
        }))
        .into_response(),
        Err(err) => crate::common::llm_error("ai_rename", &err),
    }
}

/// POST /api/tankoubons/{id}/ai/rename-chapter
///
/// Renames a single member archive's chapter name via AI, given the full series
/// context (other members' titles and any already-set chapter names). Returns a
/// single `{name}` suggestion.
#[derive(Debug, Deserialize)]
struct RenameChapterBody {
    archive_index: usize,
}

async fn ai_rename_chapter(
    State(state): State<AppState>,
    Path(id): Path<TankId>,
    axum::Json(body): axum::Json<RenameChapterBody>,
) -> Response {
    let tank = match state.repos.groupings.get(&id).await {
        Ok(Some(t)) => t,
        Ok(None) => return not_found("ai_rename_chapter", format!("{id} does not exist.")),
        Err(e) => {
            return error(
                StatusCode::INTERNAL_SERVER_ERROR,
                "ai_rename_chapter",
                e.to_string(),
            )
        }
    };

    // Index is 1-based from the frontend (matches `original_member_names[].index`)
    let idx = body.archive_index;
    if idx < 1 || idx > tank.archives.len() {
        return error(
            StatusCode::BAD_REQUEST,
            "ai_rename_chapter",
            format!(
                "archive_index {idx} out of range (1–{})",
                tank.archives.len()
            ),
        );
    }
    let target_id = &tank.archives[idx - 1];

    let target_archive = match state.repos.archives.get(target_id).await {
        Ok(Some(a)) => a,
        Ok(None) => {
            return not_found(
                "ai_rename_chapter",
                format!("member archive {target_id} does not exist."),
            )
        }
        Err(e) => {
            return error(
                StatusCode::INTERNAL_SERVER_ERROR,
                "ai_rename_chapter",
                e.to_string(),
            )
        }
    };

    // Build context: all members with their current chapter names (if any)
    let mut context = String::new();
    for (i, member_id) in tank.archives.iter().enumerate() {
        let title = if member_id == target_id {
            target_archive.title.clone()
        } else if let Ok(Some(a)) = state.repos.archives.get(member_id).await {
            a.title.clone()
        } else {
            continue;
        };
        let cn = tank
            .chapter_names
            .iter()
            .find(|c| c.id == member_id.as_str())
            .map(|c| format!(" → {}", c.name))
            .unwrap_or_default();
        context.push_str(&format!("{}. {}{}\n", i + 1, title, cn));
    }

    let system = crate::llm_prompts::tankoubon_chapter_rename_system();
    let user = format!(
        "单行本：{}

成员列表（第 {idx} 项是目标）：
{context}

请为第 {idx} 项建议章节标题。偏好原始作品语言。",
        tank.name,
    );

    #[derive(serde::Deserialize)]
    struct ChapterSuggestion {
        name: String,
    }

    let check = |s: &ChapterSuggestion| match s.name.trim().chars().count() {
        0 => Err("name 为空".to_string()),
        n if n > 120 => Err(format!("name 太长（{n} 个字符），章节标题应简短")),
        _ => Ok(()),
    };
    match crate::repair::json_chat_checked::<ChapterSuggestion>(
        &state.redis.config,
        &rename_spec(),
        &system,
        &user,
        0.5,
        200,
        check,
    )
    .await
    {
        Ok(suggestion) => {
            axum::Json(serde_json::json!({ "name": suggestion.value.name.trim() })).into_response()
        }
        Err(err) => crate::common::llm_error("ai_rename_chapter", &err),
    }
}

/// One rename suggestion as the validator sees it: the tankoubon name and each chapter's
/// `(original_index, sorted_index, name)`.
type ShapedSuggestion = (String, Vec<(u32, u32, String)>);

/// Every suggestion must name the tankoubon, assign each of the `member_count` members exactly
/// once (`original_index` 1..=n) and use each position exactly once (`sorted_index` 1..=n).
fn check_rename_suggestions(
    member_count: usize,
    suggestions: &[ShapedSuggestion],
) -> Result<(), String> {
    if suggestions.is_empty() {
        return Err("没有返回任何建议".to_string());
    }
    let expected: std::collections::BTreeSet<u32> = (1..=member_count as u32).collect();
    for (i, (tank_name, chapters)) in suggestions.iter().enumerate() {
        let n = i + 1;
        if tank_name.trim().is_empty() {
            return Err(format!("第 {n} 条建议的 tank_name 为空"));
        }
        if chapters.len() != member_count {
            return Err(format!(
                "第 {n} 条建议有 {} 个章节，但成员有 {member_count} 个",
                chapters.len()
            ));
        }
        let originals: std::collections::BTreeSet<u32> = chapters.iter().map(|c| c.0).collect();
        if originals != expected {
            let missing: Vec<u32> = expected.difference(&originals).copied().collect();
            return Err(format!(
                "第 {n} 条建议的 original_index 必须恰好是 1 到 {member_count} 各一次，缺少 {missing:?}"
            ));
        }
        let sorted: std::collections::BTreeSet<u32> = chapters.iter().map(|c| c.1).collect();
        if sorted != expected {
            return Err(format!(
                "第 {n} 条建议的 sorted_index 必须是 1 到 {member_count} 的一个排列"
            ));
        }
        if let Some((o, _, _)) = chapters.iter().find(|c| c.2.trim().is_empty()) {
            return Err(format!("第 {n} 条建议中编号 {o} 的章节名为空"));
        }
    }
    Ok(())
}

/// Both rename suggestions are attributed to the same feature.
#[derive(serde::Deserialize, serde::Serialize)]
pub(crate) struct RenameResponse {
    pub suggestions: Vec<RenameSuggestion>,
}

#[derive(serde::Deserialize, serde::Serialize)]
pub(crate) struct RenameSuggestion {
    pub tank_name: String,
    pub chapters: Vec<ChapterEntry>,
    /// The chapter names are whole archive titles (`[作者] 系列名 Vol.06`), meant to be written
    /// back to the archives rather than kept as short chapter labels.
    #[serde(default)]
    pub full_titles: bool,
}

/// One member's place: `original_index` is its 1-based position in the list the model was given.
#[derive(serde::Deserialize, serde::Serialize)]
pub(crate) struct ChapterEntry {
    pub original_index: u32,
    pub sorted_index: u32,
    pub name: String,
}

/// Asks the model for a tankoubon name, its members' order and chapter names. `members` are
/// `(archive id, title)` in their current order.
pub(crate) async fn request_rename(
    state: &AppState,
    tank_name: &str,
    members: &[(String, String)],
) -> Result<RenameResponse, lanrurugi_llm::LlmError> {
    let member_list: Vec<String> = members
        .iter()
        .enumerate()
        .map(|(i, (_id, title))| format!("{}. {}", i + 1, title))
        .collect();
    let system = crate::llm_prompts::tankoubon_rename_system();
    let user = format!(
        "当前单行本名称：{}\n\n成员档案（编号在前）：\n{}\n\n偏好原始作品语言。",
        tank_name,
        member_list.join("\n"),
    );
    let validate = |r: &RenameResponse| {
        let shaped: Vec<ShapedSuggestion> = r
            .suggestions
            .iter()
            .map(|s| {
                (
                    s.tank_name.clone(),
                    s.chapters
                        .iter()
                        .map(|c| (c.original_index, c.sorted_index, c.name.clone()))
                        .collect(),
                )
            })
            .collect();
        check_rename_suggestions(members.len(), &shaped)?;
        if r.suggestions.iter().any(|s| s.full_titles) {
            Ok(())
        } else {
            Err("必须有一条 full_titles 为 true 的建议，其章节名是完整的档案标题".to_string())
        }
    };
    crate::repair::json_chat_checked::<RenameResponse>(
        &state.redis.config,
        &rename_spec(),
        &system,
        &user,
        0.7,
        4000,
        validate,
    )
    .await
    .map(|c| c.value)
}

/// The first free tankoubon id at or after `now` (unix seconds).
async fn next_tank_id(state: &AppState, now: u64) -> TankId {
    let mut attempt = now;
    loop {
        let candidate = TankId(format!("TANK_{attempt}"));
        if state
            .repos
            .groupings
            .get(&candidate)
            .await
            .ok()
            .flatten()
            .is_none()
        {
            return candidate;
        }
        attempt += 1;
    }
}

/// Creates a tankoubon named `name` holding `members` in that order, the way the Tankoubon pages
/// create one: members that no longer exist dropped, the tags every member shares copied onto it,
/// its cover taken from the first volume, and the creation recorded.
pub(crate) async fn create_with_members(
    state: &AppState,
    auth: Option<&AuthContext>,
    name: &str,
    members: &[ArchiveId],
    chapter_names: Vec<lanrurugi_core::entities::ChapterNameEntry>,
) -> Result<Grouping, String> {
    let now = SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .map(|d| d.as_secs())
        .unwrap_or(0);
    let members = live_members(state, members).await;
    let tags = common_member_tags(state, &members).await;
    let candidate = next_tank_id(state, now).await;
    let grouping = Grouping {
        tankid: candidate,
        name: name.to_string(),
        summary: String::new(),
        tags,
        progress: 0,
        lastreadtime: None,
        archives: members,
        thumbnail_manual: false,
        thumbnail_source_archive: None,
        thumbnail_source_page: None,
        chapter_names,
        created_at: Some(now),
        updated_at: Some(now),
    };
    state
        .lifecycle
        .put_tank(&grouping)
        .await
        .map_err(|e| e.to_string())?;
    sync_tankoubon_thumbnail_with_first_archive(state, &grouping, None).await;
    record_manual(
        state,
        auth,
        action_types::TANKOUBON_CREATE,
        ActivityTarget {
            id: Some(grouping.tankid.0.clone()),
            label: Some(grouping.name.clone()),
            kind: Some("tankoubon".to_string()),
        },
        Outcome::Success,
        None,
        None,
    )
    .await;
    Ok(grouping)
}

fn rename_spec() -> lanrurugi_llm::CallSpec {
    lanrurugi_llm::CallSpec::new(lanrurugi_llm::FeatureId::TANKOUBON_RENAME)
}

#[cfg(test)]
mod tests {
    use super::*;

    fn chapter(o: u32, s: u32, name: &str) -> (u32, u32, String) {
        (o, s, name.to_string())
    }

    #[test]
    fn rename_suggestions_must_map_every_member_once() {
        let good = vec![(
            "Series".to_string(),
            vec![chapter(1, 2, "B"), chapter(2, 1, "A")],
        )];
        assert!(check_rename_suggestions(2, &good).is_ok());

        let duplicate = vec![(
            "Series".to_string(),
            vec![chapter(1, 1, "A"), chapter(1, 2, "B")],
        )];
        assert!(check_rename_suggestions(2, &duplicate)
            .unwrap_err()
            .contains("缺少 [2]"));

        let short = vec![("Series".to_string(), vec![chapter(1, 1, "A")])];
        assert!(check_rename_suggestions(2, &short).is_err());

        let bad_order = vec![(
            "Series".to_string(),
            vec![chapter(1, 1, "A"), chapter(2, 1, "B")],
        )];
        assert!(check_rename_suggestions(2, &bad_order)
            .unwrap_err()
            .contains("sorted_index"));

        assert!(check_rename_suggestions(2, &[]).is_err());
    }

    #[test]
    fn strip_rating_tag_removes_rating_regardless_of_position() {
        assert_eq!(
            strip_rating_tag("category:cosplay,rating:4.5"),
            "category:cosplay"
        );
        assert_eq!(
            strip_rating_tag("rating:4.5,category:cosplay"),
            "category:cosplay"
        );
        assert_eq!(strip_rating_tag("rating:4.5"), "");
        assert_eq!(strip_rating_tag(""), "");
    }

    #[test]
    fn strip_rating_tag_ignores_comma_spacing_and_order() {
        // Order-independent (sorted) and whitespace-independent (trimmed) — a rating-only change
        // submitted with different tag ordering/spacing than what's already stored must still
        // compare as "unchanged" once the rating is stripped from both sides.
        assert_eq!(
            strip_rating_tag("artist:foo, category:cosplay"),
            strip_rating_tag("category:cosplay,artist:foo")
        );
    }

    #[test]
    fn strip_rating_tag_does_not_touch_non_rating_namespaces_with_similar_names() {
        // A namespace like `top_rating:` or a bare tag containing the substring "rating" must
        // NOT be stripped — only an exact `rating` namespace match.
        assert_eq!(strip_rating_tag("top_rating:5"), "top_rating:5");
        assert_eq!(strip_rating_tag("myrating"), "myrating");
    }
}
