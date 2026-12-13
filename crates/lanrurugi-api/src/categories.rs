//! `categories` endpoint group. Shapes verified against `~/LANraragi/tools/openapi.yaml` and
//! `Model/Category.pm` (constitution Principle II).

use std::time::{SystemTime, UNIX_EPOCH};

use axum::extract::{Path, State};
use axum::http::StatusCode;
use axum::response::{IntoResponse, Response};
use axum::routing::{get, put};
use axum::Router;
use lanrurugi_core::entities::Category;
use lanrurugi_core::ids::{ArchiveId, CategoryId};
use serde::Deserialize;
use serde_json::json;

use crate::activity::record_manual;
use crate::auth_context::AuthContext;
use crate::common::{error, not_found};
use crate::AppState;
use lanrurugi_storage::activity::{action_types, ActivityTarget, Outcome};

fn category_json(c: &Category) -> serde_json::Value {
    json!({
        "id": c.catid,
        "name": c.name,
        "pinned": if c.pinned { 1 } else { 0 },
        "visible_to_guest": if c.visible_to_guest { 1 } else { 0 },
        "search": c.search,
        "archives": c.archives,
    })
}

pub fn router() -> Router<AppState> {
    Router::new()
        .route("/categories", get(list_categories).put(create_category))
        // Ahead of `/categories/{id}`: a literal segment wins over the parameter.
        .route("/categories/order", put(set_category_order))
        .route(
            "/categories/{id}",
            get(get_category)
                .put(update_category)
                .delete(delete_category),
        )
        .route(
            "/categories/{id}/{archive}",
            put(add_to_category).delete(remove_from_category),
        )
}

/// 007-guest-restricted-access: an unauthenticated `guest_visitor` must only ever see categories
/// an administrator has explicitly marked `visible_to_guest` — the Library page's own category
/// bar reads this endpoint directly, so without this filter a guest would see every category name
/// (including ones whose *contents* stay correctly scoped elsewhere, e.g. `search.rs`'s own
/// `guest_visible_archive_ids`), which both leaks category names outside the guest's actual scope
/// and offers a clickable filter into a category that then 404s/empties for every archive in it.
async fn list_categories(
    State(state): State<AppState>,
    auth: Option<axum::extract::Extension<crate::auth_context::AuthContext>>,
) -> Response {
    let order = state.repos.categories.order().await.unwrap_or_default();
    match state.repos.categories.list_all().await {
        Ok(categories) => {
            let is_guest = matches!(
                auth.as_deref().map(|a| &a.method),
                Some(crate::auth_context::AuthMethod::GuestVisitor)
            );
            let json: Vec<_> = categories
                .iter()
                .filter(|c| !is_guest || c.visible_to_guest)
                .map(|c| {
                    let mut value = category_json(c);
                    // Its place in the category bar's arranged order; null until it has one.
                    value["order"] = json!(order.iter().position(|id| *id == c.catid));
                    value
                })
                .collect();
            axum::Json(json).into_response()
        }
        Err(e) => error(
            StatusCode::INTERNAL_SERVER_ERROR,
            "get_category_list",
            e.to_string(),
        ),
    }
}

#[derive(Debug, Deserialize)]
pub struct CategoryOrderBody {
    ids: Vec<String>,
}

/// `PUT /categories/order` — the order the category bar shows categories in, as their ids. An id
/// listed twice is refused; one for a category that no longer exists is kept and simply never
/// matches (a deleted category drops out of the bar by itself).
async fn set_category_order(
    State(state): State<AppState>,
    axum::Json(body): axum::Json<CategoryOrderBody>,
) -> Response {
    const OP: &str = "set_category_order";
    let mut seen = std::collections::HashSet::new();
    if body.ids.len() > 10_000 || !body.ids.iter().all(|id| seen.insert(id.as_str())) {
        return error(
            StatusCode::BAD_REQUEST,
            OP,
            "each category once, at most 10000".to_string(),
        );
    }
    let ids: Vec<CategoryId> = body.ids.into_iter().map(CategoryId).collect();
    match state.repos.categories.set_order(&ids).await {
        Ok(()) => crate::common::ok(OP, []).into_response(),
        Err(e) => error(StatusCode::INTERNAL_SERVER_ERROR, OP, e.to_string()),
    }
}

#[derive(Debug, Deserialize)]
pub struct CreateCategoryParams {
    name: String,
    search: Option<String>,
    #[serde(default)]
    pinned: bool,
    #[serde(default)]
    visible_to_guest: bool,
}

/// A new `SET_<unix seconds>` id. Legacy bumps the timestamp by 1s on collision until a free key
/// is found; mirrored here.
async fn free_category_id(state: &AppState) -> CategoryId {
    let now = SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .map(|d| d.as_secs())
        .unwrap_or(0);
    let mut attempt = now;
    let mut catid = CategoryId(format!("SET_{now}"));
    while state
        .repos
        .categories
        .get(&catid)
        .await
        .ok()
        .flatten()
        .is_some()
    {
        attempt += 1;
        catid = CategoryId(format!("SET_{attempt}"));
    }
    catid
}

/// The static category called `name`, created when there is none (017: a share import keeping
/// the sharer's categories). Serialized, so archives imported side by side never create the same
/// category twice.
pub(crate) async fn static_category_named(
    state: &AppState,
    name: &str,
) -> Result<CategoryId, String> {
    static LOCK: tokio::sync::Mutex<()> = tokio::sync::Mutex::const_new(());
    let _guard = LOCK.lock().await;
    let existing = state
        .repos
        .categories
        .list_all()
        .await
        .map_err(|e| e.to_string())?
        .into_iter()
        .find(|c| !c.is_dynamic() && c.name == name);
    if let Some(category) = existing {
        return Ok(category.catid);
    }
    let category = Category {
        catid: free_category_id(state).await,
        name: name.to_string(),
        search: None,
        archives: Vec::new(),
        pinned: false,
        visible_to_guest: false,
    };
    state
        .repos
        .categories
        .create_or_replace(&category)
        .await
        .map_err(|e| e.to_string())?;
    Ok(category.catid)
}

async fn create_category(
    State(state): State<AppState>,
    auth: Option<axum::extract::Extension<AuthContext>>,
    axum::Form(params): axum::Form<CreateCategoryParams>,
) -> Response {
    let catid = free_category_id(&state).await;

    let category = Category {
        catid: catid.clone(),
        name: params.name,
        search: params.search.filter(|s| !s.is_empty()),
        archives: Vec::new(),
        pinned: params.pinned,
        visible_to_guest: params.visible_to_guest,
    };
    match state.repos.categories.create_or_replace(&category).await {
        Ok(()) => {
            record_manual(
                &state,
                auth.as_ref().map(|e| &e.0),
                action_types::CATEGORY_CREATE,
                ActivityTarget {
                    id: Some(catid.0.clone()),
                    label: Some(category.name.clone()),
                    kind: Some("category".to_string()),
                },
                Outcome::Success,
                None,
                None,
            )
            .await;
            axum::Json(json!({
                "operation": "create_category",
                "category_id": catid,
                "success": 1,
            }))
            .into_response()
        }
        Err(e) => {
            // The category was actually built and a Redis write was attempted (not a validation
            // rejection) — worth recording so a silent Redis failure isn't invisible in the audit
            // trail.
            record_manual(
                &state,
                auth.as_ref().map(|e| &e.0),
                action_types::CATEGORY_CREATE,
                ActivityTarget {
                    id: Some(catid.0.clone()),
                    label: Some(category.name.clone()),
                    kind: Some("category".to_string()),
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
                "create_category",
                e.to_string(),
            )
        }
    }
}

async fn get_category(State(state): State<AppState>, Path(id): Path<CategoryId>) -> Response {
    match state.repos.categories.get(&id).await {
        Ok(Some(c)) => axum::Json(category_json(&c)).into_response(),
        Ok(None) => not_found(
            "get_category",
            format!("{id} doesn't exist in the database!"),
        ),
        Err(e) => error(
            StatusCode::INTERNAL_SERVER_ERROR,
            "get_category",
            e.to_string(),
        ),
    }
}

#[derive(Debug, Deserialize, Default)]
pub struct UpdateCategoryParams {
    name: Option<String>,
    search: Option<String>,
    #[serde(default)]
    pinned: bool,
    #[serde(default)]
    visible_to_guest: bool,
}

async fn update_category(
    State(state): State<AppState>,
    Path(id): Path<CategoryId>,
    axum::Form(params): axum::Form<UpdateCategoryParams>,
) -> Response {
    let updated = state
        .repos
        .categories
        .update(&id, |category| {
            if let Some(name) = params.name {
                category.name = name;
            }
            if let Some(search) = params.search {
                category.search = Some(search).filter(|s| !s.is_empty());
            }
            category.pinned = params.pinned;
            category.visible_to_guest = params.visible_to_guest;
        })
        .await;
    match updated {
        Ok(None) => not_found(
            "update_category",
            format!("{id} doesn't exist in the database!"),
        ),
        Ok(Some(_)) => axum::Json(json!({
            "operation": "update_category",
            "category_id": id,
            "success": 1,
        }))
        .into_response(),
        Err(e) => error(
            StatusCode::INTERNAL_SERVER_ERROR,
            "update_category",
            e.to_string(),
        ),
    }
}

async fn delete_category(
    State(state): State<AppState>,
    auth: Option<axum::extract::Extension<AuthContext>>,
    Path(id): Path<CategoryId>,
) -> Response {
    let existing = state.repos.categories.get(&id).await.ok().flatten();
    match state.repos.categories.delete(&id).await {
        Ok(()) => {
            record_manual(
                &state,
                auth.as_ref().map(|e| &e.0),
                action_types::CATEGORY_DELETE,
                ActivityTarget {
                    id: Some(id.0.clone()),
                    label: existing.map(|c| c.name),
                    kind: Some("category".to_string()),
                },
                Outcome::Success,
                None,
                None,
            )
            .await;
            axum::Json(json!({ "operation": "delete_category", "success": 1 })).into_response()
        }
        Err(e) => {
            // Deletion was actually attempted against a category id that was found (or at least
            // looked up) beforehand — a genuine storage failure, not a not-found/validation
            // rejection, so it belongs in the audit trail.
            record_manual(
                &state,
                auth.as_ref().map(|e| &e.0),
                action_types::CATEGORY_DELETE,
                ActivityTarget {
                    id: Some(id.0.clone()),
                    label: existing.map(|c| c.name),
                    kind: Some("category".to_string()),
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
                "delete_category",
                e.to_string(),
            )
        }
    }
}

async fn add_to_category(
    State(state): State<AppState>,
    Path((id, archive)): Path<(CategoryId, ArchiveId)>,
) -> Response {
    match add_archive_to_category(&state, id.as_str(), archive.as_str()).await {
        Ok(()) => {
            axum::Json(json!({ "operation": "add_to_category", "success": 1 })).into_response()
        }
        Err(AddToCategoryError::CategoryNotFound) => not_found(
            "add_to_category",
            format!("{id} doesn't exist in the database!"),
        ),
        Err(AddToCategoryError::Dynamic) => error(
            StatusCode::BAD_REQUEST,
            "add_to_category",
            format!("{id} is a favorite search/dynamic category, can't add archives to it."),
        ),
        Err(AddToCategoryError::ArchiveNotFound) => error(
            StatusCode::BAD_REQUEST,
            "add_to_category",
            format!("{archive} does not exist in the database."),
        ),
        Err(AddToCategoryError::Storage(e)) => {
            error(StatusCode::INTERNAL_SERVER_ERROR, "add_to_category", e)
        }
    }
}

#[derive(Debug)]
pub enum AddToCategoryError {
    CategoryNotFound,
    Dynamic,
    ArchiveNotFound,
    Storage(String),
}

/// The read-modify-write "add this archive to this category, unless it's already a member"
/// operation itself (spec FR-018: downloaded, un-bundled multi-resource archives all join the
/// same user-selected category) — factored out of [`add_to_category`]'s HTTP handler so
/// `plugins::run_managed_downloads` can call the exact same logic instead of duplicating it.
pub async fn add_archive_to_category(
    state: &AppState,
    catid: &str,
    archive: &str,
) -> Result<(), AddToCategoryError> {
    let category = state
        .repos
        .categories
        .get(&CategoryId(catid.to_string()))
        .await
        .map_err(|e| AddToCategoryError::Storage(e.to_string()))?
        .ok_or(AddToCategoryError::CategoryNotFound)?;
    if category.is_dynamic() {
        return Err(AddToCategoryError::Dynamic);
    }
    let archive_id = ArchiveId(archive.to_string());
    // Legacy's own `Model::Category::add_to_category` (`$redis->exists($arc_id)`) is a generic
    // Redis key-existence test, not "must specifically be an archive hash" — a `TANK_`-prefixed
    // Tankoubon key satisfies it just as well, so legacy genuinely supports adding a Tankoubon to
    // a category. Mirrored here as an explicit branch (rather than a single generic `EXISTS`
    // call) since this port's repositories are already split by entity type; the practical result
    // is the same permissive check.
    let exists = if crate::tankoubons::is_valid_tankoubon_id(archive) {
        state
            .repos
            .groupings
            .get(&lanrurugi_core::ids::TankId(archive.to_string()))
            .await
            .ok()
            .flatten()
            .is_some()
    } else {
        state
            .repos
            .archives
            .get(&archive_id)
            .await
            .ok()
            .flatten()
            .is_some()
    };
    if !exists {
        return Err(AddToCategoryError::ArchiveNotFound);
    }
    // Onto the member list as it is now: two adds to one category at once must both land.
    state
        .repos
        .categories
        .update(&category.catid, |c| {
            if !c.archives.contains(&archive_id) {
                c.archives.push(archive_id);
            }
        })
        .await
        .map_err(|e| AddToCategoryError::Storage(e.to_string()))?
        .ok_or(AddToCategoryError::CategoryNotFound)
        .map(|_| ())
}

async fn remove_from_category(
    State(state): State<AppState>,
    Path((id, archive)): Path<(CategoryId, ArchiveId)>,
) -> Response {
    match state
        .repos
        .categories
        .update(&id, |c| c.archives.retain(|a| a != &archive))
        .await
    {
        Ok(None) => not_found(
            "remove_from_category",
            format!("{id} doesn't exist in the database!"),
        ),
        Ok(Some(_)) => {
            axum::Json(json!({ "operation": "remove_from_category", "success": 1 })).into_response()
        }
        Err(e) => error(
            StatusCode::INTERNAL_SERVER_ERROR,
            "remove_from_category",
            e.to_string(),
        ),
    }
}
