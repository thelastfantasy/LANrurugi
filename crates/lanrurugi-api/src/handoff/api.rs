//! 039: `GET`/`POST /download_queue/{id}/selection` — the choice a waiting row asks for, and
//! handing off what was chosen.

use std::collections::HashMap;

use axum::extract::{Path, State};
use axum::http::StatusCode;
use axum::response::{IntoResponse, Response};
use axum::Json;
use lanrurugi_core::queue_error::QueueError;
use lanrurugi_plugin::protocol::{DownloadResult, HandoffItem, HandoffOptions, PluginInfo};
use lanrurugi_storage::download_queue::{DownloadQueueItem, DownloadQueueState};
use serde::Deserialize;
use serde_json::json;

use super::select::{self, Pick, Settings};
use super::{owned, sources, split_item_url, Handoff};
use crate::common::{coded_error, error};
use crate::AppState;

const GET_OP: &str = "get_selection";
const POST_OP: &str = "post_selection";
const MORE_OP: &str = "pick_more";

fn pending(item: &DownloadQueueItem) -> Option<HandoffOptions> {
    if item.state != DownloadQueueState::AwaitingSelection {
        return None;
    }
    serde_json::from_value(item.pending_selection.clone()?).ok()
}

pub(crate) async fn get_selection(
    State(state): State<AppState>,
    Path(id): Path<String>,
) -> Response {
    let item = match state.download_queue.get(&id).await {
        Ok(Some(item)) => item,
        Ok(None) => return error(StatusCode::NOT_FOUND, GET_OP, "no such queue item"),
        Err(e) => return error(StatusCode::INTERNAL_SERVER_ERROR, GET_OP, e.to_string()),
    };
    let Some(options) = pending(&item) else {
        return error(
            StatusCode::CONFLICT,
            GET_OP,
            "this item is not waiting for a choice",
        );
    };
    let (page, _) = split_item_url(&item.url);
    let settings = Settings::load(&state, &item.plugin_namespace).await;
    let order = settings.order(&options);
    let statuses = sources::statuses(&state, &options.sources).await;
    let owned = owned::owned_items(&state, page, &options).await;
    let queued = owned::queued_items(&state, page, &options).await;
    let have: std::collections::HashSet<String> = owned.union(&queued).cloned().collect();
    let suggested = select::suggest(&options, &order, &statuses, &have);
    let sources: Vec<_> = order.iter().filter_map(|id| statuses.get(id)).collect();
    let items: Vec<_> = options
        .items
        .iter()
        .map(|i| {
            json!({
                "key": i.key,
                "label": i.label,
                "volumes": i.volumes,
                "variant": i.variant,
                "owned": owned.contains(&i.key),
                "queued": queued.contains(&i.key) && !owned.contains(&i.key),
                "sources": i.sources,
                "suggested": suggested.get(&i.key).cloned().flatten(),
            })
        })
        .collect();
    Json(json!({
        "title": options.title,
        "url": page,
        "plugin": item.plugin_namespace,
        "sources": sources,
        "items": items,
        "auto_select": settings.auto_select,
        "volume_policy": settings.volume_policy,
        "make_tankoubon": false,
        "error": item.error,
    }))
    .into_response()
}

/// `POST /download_queue/{id}/selection/more` — choose again from a handed-off group head's page.
/// The head waits for a choice again on the options it was handed off from (no page read); what is
/// chosen joins its group. A head from before those were kept reads the page now, and stays as it
/// was if that fails.
pub(crate) async fn more(State(state): State<AppState>, Path(id): Path<String>) -> Response {
    let mut head = match state.download_queue.get(&id).await {
        Ok(Some(item)) => item,
        Ok(None) => return error(StatusCode::NOT_FOUND, MORE_OP, "no such queue item"),
        Err(e) => return error(StatusCode::INTERNAL_SERVER_ERROR, MORE_OP, e.to_string()),
    };
    if head.state != DownloadQueueState::HandedOff || head.handoff.is_some() {
        return error(
            StatusCode::CONFLICT,
            MORE_OP,
            "only a row that handed off a choice can be asked again",
        );
    }
    let saved = head
        .pending_selection
        .as_ref()
        .is_some_and(|v| serde_json::from_value::<HandoffOptions>(v.clone()).is_ok());
    if !saved {
        // Handed off before the options were kept: read them now, and leave the head as it was
        // if that fails.
        let options = match read_options(&state, &head).await {
            Ok(options) => options,
            Err(queue_error) => {
                let body = json!({
                    "operation": MORE_OP,
                    "success": 0,
                    "code": "plugin_error",
                    "error": format!("{queue_error:?}"),
                    "queue_error": queue_error,
                });
                return (StatusCode::BAD_GATEWAY, Json(body)).into_response();
            }
        };
        head.pending_selection = serde_json::to_value(&options).ok();
    }
    head.state = DownloadQueueState::AwaitingSelection;
    head.error = None;
    if let Err(e) = state.download_queue.update(&head).await {
        return error(StatusCode::INTERNAL_SERVER_ERROR, MORE_OP, e.to_string());
    }
    super::broadcast_full(&state, &head);
    Json(json!({ "id": head.id, "waiting": true })).into_response()
}

/// `DELETE /download_queue/{id}/selection/more` — puts a group head that was asked again back to
/// handed off, its group untouched.
pub(crate) async fn cancel_more(State(state): State<AppState>, Path(id): Path<String>) -> Response {
    let mut head = match state.download_queue.get(&id).await {
        Ok(Some(item)) => item,
        Ok(None) => return error(StatusCode::NOT_FOUND, MORE_OP, "no such queue item"),
        Err(e) => return error(StatusCode::INTERNAL_SERVER_ERROR, MORE_OP, e.to_string()),
    };
    if head.state != DownloadQueueState::AwaitingSelection || head.upload_folder.is_none() {
        return error(
            StatusCode::CONFLICT,
            MORE_OP,
            "this row is not a group head waiting for more",
        );
    }
    head.state = DownloadQueueState::HandedOff;
    head.error = None;
    if let Err(e) = state.download_queue.update(&head).await {
        return error(StatusCode::INTERNAL_SERVER_ERROR, MORE_OP, e.to_string());
    }
    super::broadcast_full(&state, &head);
    Json(json!({ "id": head.id })).into_response()
}

#[derive(Deserialize)]
pub(crate) struct Choice {
    item: String,
    source: String,
}

#[derive(Deserialize)]
pub(crate) struct SelectionBody {
    choices: Vec<Choice>,
    #[serde(default)]
    make_tankoubon: bool,
}

pub(crate) async fn post_selection(
    State(state): State<AppState>,
    Path(id): Path<String>,
    Json(body): Json<SelectionBody>,
) -> Response {
    let mut item = match state.download_queue.get(&id).await {
        Ok(Some(item)) => item,
        Ok(None) => return error(StatusCode::NOT_FOUND, POST_OP, "no such queue item"),
        Err(e) => return error(StatusCode::INTERNAL_SERVER_ERROR, POST_OP, e.to_string()),
    };
    let Some(options) = pending(&item) else {
        return error(
            StatusCode::CONFLICT,
            POST_OP,
            "this item is not waiting for a choice",
        );
    };
    let choices: Vec<(String, String)> = body
        .choices
        .into_iter()
        .map(|c| (c.item, c.source))
        .collect();
    if let Err(message) = select::validate(&options, &choices) {
        return coded_error(StatusCode::BAD_REQUEST, POST_OP, "invalid_choice", message);
    }
    let info = match crate::plugins::info_of(&state, &item.plugin_namespace).await {
        Ok(info) => info,
        Err(e) => return error(StatusCode::NOT_FOUND, POST_OP, e),
    };
    // Taken off the waiting state first, so a second submit cannot hand the same row off twice.
    item.state = DownloadQueueState::Starting;
    if let Err(e) = state.download_queue.update(&item).await {
        return error(StatusCode::INTERNAL_SERVER_ERROR, POST_OP, e.to_string());
    }
    super::broadcast_full(&state, &item);
    let picks = choices
        .into_iter()
        .map(|(key, source)| Pick {
            key,
            source: Some(source),
            fallbacks: Vec::new(),
        })
        .collect();
    let namespace = item.plugin_namespace.clone();
    match hand_off_choices(
        &state,
        &id,
        &namespace,
        &info,
        &options,
        picks,
        body.make_tankoubon,
    )
    .await
    {
        Ok((group, children)) => {
            Json(json!({ "group": group, "children": children })).into_response()
        }
        Err(queue_error) => {
            if let Ok(Some(mut back)) = state.download_queue.get(&id).await {
                back.state = DownloadQueueState::AwaitingSelection;
                back.error = Some(queue_error.clone());
                let _ = state.download_queue.update(&back).await;
                super::broadcast_full(&state, &back);
            }
            coded_error(
                StatusCode::BAD_GATEWAY,
                POST_OP,
                "plugin_error",
                format!("{queue_error:?}"),
            )
        }
    }
}

/// The plugin's `options` for a row's page: the first `execDownload` call, asked again.
async fn read_options(
    state: &AppState,
    row: &DownloadQueueItem,
) -> Result<HandoffOptions, QueueError> {
    let namespace = row.plugin_namespace.as_str();
    let info = crate::plugins::info_of(state, namespace)
        .await
        .map_err(|_| QueueError::Internal)?;
    let (page, _) = split_item_url(&row.url);
    let customargs =
        crate::plugins::get_plugin_customargs(state, namespace, &info.parameters).await;
    let args = json!({ "url": page, "category": row.category, "customargs": customargs });
    let value = crate::plugins::execute_with_login(state, namespace, &info, "exec_download", args)
        .await
        .map_err(|e| crate::plugins::queue_error_from_pool_error(namespace, &e))?;
    let result: DownloadResult =
        serde_json::from_value(value).map_err(|_| QueueError::MalformedPluginResponse {
            plugin: namespace.to_string(),
        })?;
    if let Some(error) = result.error {
        return Err(crate::plugins::queue_error_from_plugin_error(
            namespace, &error,
        ));
    }
    result.options.ok_or(QueueError::EmptyPluginResult {
        plugin: namespace.to_string(),
    })
}

/// The plugin's hand-off for `selection` (item key, source id): the second `execDownload` call.
pub(crate) async fn ask_for_items(
    state: &AppState,
    parent: &DownloadQueueItem,
    info: &PluginInfo,
    selection: &[(String, String)],
) -> Result<Vec<HandoffItem>, QueueError> {
    let namespace = parent.plugin_namespace.as_str();
    let (page, _) = split_item_url(&parent.url);
    let customargs =
        crate::plugins::get_plugin_customargs(state, namespace, &info.parameters).await;
    let selection: Vec<_> = selection
        .iter()
        .map(|(item, source)| json!({ "item": item, "source": source }))
        .collect();
    let args = json!({
        "url": page,
        "category": parent.category,
        "customargs": customargs,
        "selection": selection,
    });
    let value = crate::plugins::execute_with_login(state, namespace, info, "exec_download", args)
        .await
        .map_err(|e| crate::plugins::queue_error_from_pool_error(namespace, &e))?;
    let result: DownloadResult =
        serde_json::from_value(value).map_err(|_| QueueError::MalformedPluginResponse {
            plugin: namespace.to_string(),
        })?;
    if let Some(error) = result.error {
        return Err(crate::plugins::queue_error_from_plugin_error(
            namespace, &error,
        ));
    }
    result.handoff.ok_or(QueueError::EmptyPluginResult {
        plugin: namespace.to_string(),
    })
}

/// Hands off `picks` of `options` for row `item_id`: asks the plugin for the chosen items, then
/// queues them (and a failed row for every chosen item that could not be had).
pub(crate) async fn hand_off_choices(
    state: &AppState,
    item_id: &str,
    namespace: &str,
    info: &PluginInfo,
    options: &HandoffOptions,
    picks: Vec<Pick>,
    make_tankoubon: bool,
) -> Result<(String, Vec<String>), QueueError> {
    let parent = state
        .download_queue
        .get(item_id)
        .await
        .ok()
        .flatten()
        .ok_or(QueueError::Internal)?;
    let mut refused = Vec::new();
    let mut selection = Vec::new();
    let mut fallbacks = HashMap::new();
    for pick in picks {
        match pick.source {
            Some(source) => {
                selection.push((pick.key.clone(), source));
                fallbacks.insert(pick.key, pick.fallbacks);
            }
            None => {
                let listed = options
                    .items
                    .iter()
                    .find(|i| i.key == pick.key)
                    .and_then(|i| i.sources.keys().next().cloned())
                    .unwrap_or_default();
                refused.push((
                    pick.key,
                    QueueError::HandoffSourceUnusable { source: listed },
                ));
            }
        }
    }
    let items = if selection.is_empty() {
        Vec::new()
    } else {
        ask_for_items(state, &parent, info, &selection).await?
    };
    let items: Vec<HandoffItem> = items
        .into_iter()
        .filter(|i| selection.iter().any(|(key, _)| key == &i.key))
        .collect();
    for (key, _) in &selection {
        if !items.iter().any(|i| &i.key == key) {
            refused.push((
                key.clone(),
                QueueError::HandoffItemGone { item: key.clone() },
            ));
        }
    }
    if items.is_empty() && refused.is_empty() {
        return Err(QueueError::EmptyPluginResult {
            plugin: namespace.to_string(),
        });
    }
    let (page, _) = split_item_url(&parent.url);
    super::create_children(
        state,
        item_id,
        Handoff {
            title: options.title.clone(),
            page: page.to_string(),
            items,
            make_tankoubon,
            fallbacks,
            refused,
        },
    )
    .await
    .map_err(|e| {
        tracing::warn!(item_id, error = %e, "hand-off: could not queue the chosen items");
        QueueError::Internal
    })
}
