//! `/upload-folders` — a dropped folder of local uploads. The upload page records the folder before
//! its files go up and may tick or clear its tankoubon box until the last one is done; each file's
//! completion is counted here (`file_finished`, called from the upload's ingest), and the last one
//! makes the folder's tankoubon on the server, so a closed tab or a reload changes nothing about it.

use axum::extract::{Path, Query, State};
use axum::http::StatusCode;
use axum::response::{IntoResponse, Response};
use axum::routing::{patch, post};
use axum::{Json, Router};
use serde::Deserialize;
use serde_json::json;

use lanrurugi_core::entities::ChapterNameEntry;
use lanrurugi_core::ids::ArchiveId;
use lanrurugi_storage::download_queue::UploadFolderRef;
use lanrurugi_storage::upload_folders::{UploadFolder, UploadFolderRepository};

use crate::auth_context::AuthContext;
use crate::common::error;
use crate::AppState;

/// Files one folder may hold.
const MAX_FILES: u32 = 10_000;

pub fn router() -> Router<AppState> {
    Router::new()
        .route("/upload-folders", post(create).get(list))
        .route("/upload-folders/{id}", patch(update))
        .route("/upload-folders/{id}/skip", post(skip))
}

fn repository(state: &AppState) -> UploadFolderRepository {
    UploadFolderRepository::new(state.redis.config.clone())
}

#[derive(Deserialize)]
struct CreateBody {
    name: String,
    total: u32,
}

/// `POST /upload-folders` — records a folder of `total` files about to go up; its tankoubon box
/// starts ticked. Returns the id each of its files' uploads names.
async fn create(State(state): State<AppState>, Json(body): Json<CreateBody>) -> Response {
    const OP: &str = "create_upload_folder";
    let name = body.name.trim();
    if name.is_empty() || name.chars().count() > 255 || !(2..=MAX_FILES).contains(&body.total) {
        return error(
            StatusCode::BAD_REQUEST,
            OP,
            "a folder needs a name and 2.. files",
        );
    }
    let id = uuid::Uuid::new_v4().to_string();
    match repository(&state).create(&id, name, body.total).await {
        Ok(()) => Json(json!({ "operation": OP, "success": 1, "id": id })).into_response(),
        Err(e) => error(StatusCode::INTERNAL_SERVER_ERROR, OP, e.to_string()),
    }
}

#[derive(Deserialize)]
struct ListQuery {
    /// Comma-separated folder ids.
    ids: String,
}

/// `GET /upload-folders?ids=a,b` — those folders as they are now; unknown or expired ids are left
/// out.
async fn list(State(state): State<AppState>, Query(query): Query<ListQuery>) -> Response {
    let repo = repository(&state);
    let mut folders: Vec<UploadFolder> = Vec::new();
    for id in query
        .ids
        .split(',')
        .map(str::trim)
        .filter(|id| !id.is_empty())
        .take(200)
    {
        match repo.get(id).await {
            Ok(Some(folder)) => folders.push(folder),
            Ok(None) => {}
            Err(e) => {
                return error(
                    StatusCode::INTERNAL_SERVER_ERROR,
                    "list_upload_folders",
                    e.to_string(),
                )
            }
        }
    }
    Json(json!({ "folders": folders })).into_response()
}

#[derive(Deserialize)]
struct UpdateBody {
    make_tankoubon: bool,
}

/// `PATCH /upload-folders/{id}` — ticks or clears the tankoubon box. `409` once every file is done:
/// the folder has been settled and the box no longer changes anything.
async fn update(
    State(state): State<AppState>,
    Path(id): Path<String>,
    Json(body): Json<UpdateBody>,
) -> Response {
    const OP: &str = "update_upload_folder";
    match repository(&state)
        .set_make_tankoubon(&id, body.make_tankoubon)
        .await
    {
        Ok(true) => Json(json!({ "operation": OP, "success": 1 })).into_response(),
        Ok(false) => error(StatusCode::CONFLICT, OP, "the folder is already settled"),
        Err(e) => error(StatusCode::INTERNAL_SERVER_ERROR, OP, e.to_string()),
    }
}

#[derive(Deserialize)]
struct SkipBody {
    index: u32,
}

/// `POST /upload-folders/{id}/skip` — counts a file whose upload failed before reaching the server
/// (it never got this far to be counted), so the folder still settles.
async fn skip(
    State(state): State<AppState>,
    auth: Option<axum::extract::Extension<AuthContext>>,
    Path(id): Path<String>,
    Json(body): Json<SkipBody>,
) -> Response {
    file_finished(
        &state,
        auth.as_deref(),
        &UploadFolderRef {
            id,
            index: body.index,
        },
        None,
    )
    .await;
    Json(json!({ "operation": "skip_upload_folder_file", "success": 1 })).into_response()
}

/// Counts one of a folder's files as done (`archive`: what it became, `None` when it failed); the
/// last one settles the folder.
pub(crate) async fn file_finished(
    state: &AppState,
    auth: Option<&AuthContext>,
    folder: &UploadFolderRef,
    archive: Option<&str>,
) {
    let repo = repository(state);
    let last = match repo.file_done(&folder.id, folder.index, archive).await {
        Ok(last) => last,
        Err(e) => {
            tracing::warn!(error = %e, folder = %folder.id, "upload folder: could not count a finished file");
            return;
        }
    };
    let Some(done) = last else { return };
    if !repo.claim(&done.id).await.unwrap_or(false) {
        return;
    }
    let (state_name, tankoubon, reason) = settle(state, auth, &done).await;
    if let Err(e) = repo
        .settle(
            &done.id,
            state_name,
            tankoubon.as_ref().map(|(i, n)| (i.as_str(), n.as_str())),
            reason.as_deref(),
        )
        .await
    {
        tracing::warn!(error = %e, folder = %done.id, "upload folder: could not record its outcome");
    }
}

/// Makes the folder's tankoubon when its box is ticked and at least two archives came of it: in
/// the model's order with its chapter names when an AI provider is configured, else in the
/// folder's path order. The folder's own name is kept — the user chose it.
async fn settle(
    state: &AppState,
    auth: Option<&AuthContext>,
    folder: &UploadFolder,
) -> (&'static str, Option<(String, String)>, Option<String>) {
    let mut ids: Vec<ArchiveId> = Vec::new();
    for archive in folder.archives.iter().flatten() {
        let id = ArchiveId(archive.clone());
        if !ids.contains(&id) {
            ids.push(id);
        }
    }
    if !folder.make_tankoubon {
        return ("skipped", None, None);
    }
    // 039: a hand-off group picked from again already has its tankoubon; the new volumes join it.
    if let Some(tank) = &folder.tankoubon_id {
        let tank_id = lanrurugi_core::ids::TankId(tank.clone());
        let joined = state
            .lifecycle
            .update_tank(&tank_id, |g| {
                for id in &ids {
                    if !g.archives.contains(id) {
                        g.archives.push(id.clone());
                    }
                }
            })
            .await;
        if let Ok(Some(grouping)) = joined {
            return ("created", Some((grouping.tankid.0, grouping.name)), None);
        }
    }
    if ids.len() < 2 {
        return ("skipped", None, Some("too_few".to_string()));
    }
    // Made at once in the folder's order, so it is there the moment the last file is; the model's
    // order and chapter names follow when they come.
    match crate::tankoubons::create_with_members(state, auth, &folder.name, &ids, Vec::new()).await
    {
        Ok(grouping) => {
            let (state, folder) = (state.clone(), folder.clone());
            let tank = grouping.tankid.clone();
            tokio::spawn(async move { apply_ai_order(&state, &folder, &tank, ids).await });
            ("created", Some((grouping.tankid.0, grouping.name)), None)
        }
        Err(e) => {
            tracing::warn!(error = %e, folder = %folder.id, "upload folder: could not make its tankoubon");
            ("failed", None, Some(e))
        }
    }
}

/// Reorders a just-made tankoubon by the model and names its chapters — unless it was changed in
/// the meantime, when the user's edit wins.
async fn apply_ai_order(
    state: &AppState,
    folder: &UploadFolder,
    tank: &lanrurugi_core::ids::TankId,
    ids: Vec<ArchiveId>,
) {
    let (ordered, names) = ai_order(state, folder, ids.clone()).await;
    if names.is_empty() && ordered == ids {
        return;
    }
    let updated = state
        .lifecycle
        .update_tank(tank, |g| {
            if g.archives == ids && g.chapter_names.is_empty() {
                g.archives = ordered;
                g.chapter_names = names;
            }
        })
        .await;
    if let Ok(Some(grouping)) = updated {
        crate::tankoubons::sync_tankoubon_thumbnail_with_first_archive(state, &grouping, None)
            .await;
    }
}

/// The members in the model's order with its chapter names, or as given (no names) when there is
/// no provider or the model's answer is unusable.
async fn ai_order(
    state: &AppState,
    folder: &UploadFolder,
    ids: Vec<ArchiveId>,
) -> (Vec<ArchiveId>, Vec<ChapterNameEntry>) {
    if lanrurugi_llm::resolve_api_key(&state.redis.config)
        .await
        .is_none()
    {
        return (ids, Vec::new());
    }
    let mut members: Vec<(String, String)> = Vec::with_capacity(ids.len());
    for id in &ids {
        let title = state
            .repos
            .archives
            .get(id)
            .await
            .ok()
            .flatten()
            .map(|a| a.title)
            .unwrap_or_default();
        members.push((id.0.clone(), title));
    }
    let suggestion = match crate::tankoubons::request_rename(state, &folder.name, &members).await {
        // Chapter labels, not the full-title variant: the archives keep their own titles here.
        Ok(response) => {
            let mut suggestions = response.suggestions;
            let short = suggestions.iter().position(|s| !s.full_titles).unwrap_or(0);
            (!suggestions.is_empty()).then(|| suggestions.swap_remove(short))
        }
        Err(e) => {
            tracing::info!(
                class = e.class().as_str(),
                "upload folder: AI ordering fell back to path order"
            );
            None
        }
    };
    let Some(suggestion) = suggestion else {
        return (ids, Vec::new());
    };
    let mut chapters = suggestion.chapters;
    chapters.sort_by_key(|c| c.sorted_index);
    let mut ordered = Vec::with_capacity(ids.len());
    let mut names = Vec::new();
    for chapter in chapters {
        let Some(id) = (chapter.original_index as usize)
            .checked_sub(1)
            .and_then(|i| ids.get(i))
        else {
            continue;
        };
        if ordered.contains(id) {
            continue;
        }
        if !chapter.name.is_empty() {
            names.push(ChapterNameEntry {
                id: id.0.clone(),
                name: chapter.name,
            });
        }
        ordered.push(id.clone());
    }
    // An answer that leaves members out is not a reordering of them.
    if ordered.len() != ids.len() {
        return (ids, Vec::new());
    }
    (ordered, names)
}
