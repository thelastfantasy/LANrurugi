//! 039: download plugins handing links to each other.
//!
//! A plugin that cannot download a link itself returns `handoff` items; each becomes its own queue
//! row whose plugin is whichever download plugin's `url_pattern` matches the link, so a file host's
//! account only ever reaches that host's own plugin. The rows form one group (an `UploadFolder` of
//! kind `handoff`), headed by the row that was handed off from. A plugin may instead return
//! `options` first: the row waits for a choice (`api`), or one is made from the user's source order
//! (`select`).

pub(crate) mod api;
pub(crate) mod child;
pub(crate) mod owned;
pub(crate) mod select;
pub(crate) mod sources;

use std::collections::{HashMap, HashSet};

use lanrurugi_core::queue_error::QueueError;
use lanrurugi_plugin::protocol::{HandoffItem, HandoffOptions};
use lanrurugi_storage::download_queue::{
    DownloadQueueItem, DownloadQueueState, HandoffChild, HandoffChildPart, NewQueueItem,
    QueueItemOrigin, UploadFolderRef,
};
use lanrurugi_storage::upload_folders::UploadFolderRepository;

use crate::AppState;

/// One hand-off: the items to queue under `parent`.
pub(crate) struct Handoff {
    pub title: String,
    /// The page the items were read from, without a fragment; the archives' sources start with it.
    pub page: String,
    pub items: Vec<HandoffItem>,
    pub make_tankoubon: bool,
    /// Further usable sources per item key, best first (automatic selection only).
    pub fallbacks: HashMap<String, Vec<String>>,
    /// Chosen items that cannot be queued, and why (no longer offered, no usable source).
    pub refused: Vec<(String, QueueError)>,
}

/// The page part of a queue item's URL: a subscription queues `<page>#<item key>`.
pub(crate) fn split_item_url(url: &str) -> (&str, Option<&str>) {
    match url.split_once('#') {
        Some((page, key)) if !key.is_empty() => (page, Some(key)),
        Some((page, _)) => (page, None),
        None => (url, None),
    }
}

/// The `source:` of an archive made from item `key` of `page`.
pub(crate) fn item_source(page: &str, key: &str) -> String {
    format!("{page}#{key}")
}

/// Starts queued rows. Boxed: starting a row can hand off and start rows again, and the boxed
/// future is where that cycle stops for the compiler's `Send` check.
fn start_rows(
    state: AppState,
    ids: Vec<String>,
) -> std::pin::Pin<Box<dyn std::future::Future<Output = ()> + Send>> {
    Box::pin(async move {
        crate::download_queue::start_items_from_subscription(&state, &ids).await;
    })
}

fn folders(state: &AppState) -> UploadFolderRepository {
    UploadFolderRepository::new(state.redis.config.clone())
}

pub(crate) fn broadcast_full(state: &AppState, item: &DownloadQueueItem) {
    if let Some(tx) = &state.download_queue_tx {
        let mut patch = item.for_client();
        if let Some(object) = patch.as_object_mut() {
            object.insert("kind".into(), "update".into());
        }
        let _ = tx.send(patch);
    }
}

fn broadcast_add(state: &AppState, item: &DownloadQueueItem) {
    if let Some(tx) = &state.download_queue_tx {
        let _ = tx.send(serde_json::json!({ "kind": "add", "item": item.for_client() }));
    }
}

/// Rejects an answer whose item keys repeat or whose parts are missing.
fn validate(items: &[HandoffItem]) -> Result<(), String> {
    let mut seen = HashSet::new();
    for item in items {
        if !seen.insert(item.key.as_str()) {
            return Err(format!("item key {:?} appears twice", item.key));
        }
        if item.parts.is_empty() {
            return Err(format!("item {:?} has no parts", item.key));
        }
        if item
            .parts
            .iter()
            .any(|p| !p.url.starts_with("http://") && !p.url.starts_with("https://"))
        {
            return Err(format!(
                "item {:?} has a part that is not an http(s) link",
                item.key
            ));
        }
    }
    Ok(())
}

/// Why a handed-off link cannot be queued: no plugin handles it, or the plugin it would go to is
/// the one handing it off.
fn unusable(resolved: Option<&str>, from: &str, url: &str) -> Option<QueueError> {
    match resolved {
        None => Some(QueueError::NoPluginForUrl {
            url: url.to_string(),
        }),
        Some(ns) if ns == from => Some(QueueError::HandoffTooDeep {
            plugin: from.to_string(),
        }),
        Some(_) => None,
    }
}

/// Queues `handoff`'s items under `parent` as one group, turns `parent` into the group's head and
/// starts the items. Returns the group id and the new rows' ids.
pub(crate) async fn create_children(
    state: &AppState,
    parent_id: &str,
    handoff: Handoff,
) -> Result<(String, Vec<String>), String> {
    validate(&handoff.items)?;
    let mut parent = state
        .download_queue
        .get(parent_id)
        .await
        .map_err(|e| e.to_string())?
        .ok_or("the queue item is gone")?;
    if parent.handoff.is_some() {
        return Err("a handed-off item cannot hand off again".into());
    }
    let added = (handoff.items.len() + handoff.refused.len()) as u32;
    if added == 0 {
        return Err("nothing to hand off".into());
    }
    let folders = folders(state);
    // Picked from again ("pick more"): the new items join the head's group while it still exists.
    let existing = match &parent.upload_folder {
        Some(r) => match folders.get(&r.id).await {
            Ok(Some(f)) if f.kind == "handoff" => Some(f),
            _ => None,
        },
        None => None,
    };
    let (group, first) = match existing {
        Some(folder)
            if folders
                .extend_handoff(&folder.id, added)
                .await
                .unwrap_or(false) =>
        {
            if handoff.make_tankoubon {
                folders.set_make_tankoubon(&folder.id, true).await.ok();
            }
            (folder.id, folder.total)
        }
        _ => {
            let group = uuid::Uuid::new_v4().simple().to_string();
            folders
                .create_handoff(
                    &group,
                    &handoff.title,
                    added,
                    handoff.make_tankoubon,
                    &handoff.page,
                    &parent.plugin_namespace,
                )
                .await
                .map_err(|e| e.to_string())?;
            (group, 0)
        }
    };
    let total = first + added;

    let mut start = Vec::new();
    let mut children = Vec::new();
    let mut index = first;
    for item in handoff.items {
        let url = item.parts[0].url.clone();
        let resolved = crate::plugins::resolve_download_plugin_for_url(state, &url).await;
        let refusal = unusable(
            resolved.as_ref().map(|(ns, _)| ns.as_str()),
            &parent.plugin_namespace,
            &url,
        );
        let namespace = resolved
            .map(|(ns, _)| ns)
            .unwrap_or_else(|| parent.plugin_namespace.clone());
        let child = HandoffChild {
            parent_id: parent.id.clone(),
            source: item_source(&handoff.page, &item.key),
            fallback_sources: handoff
                .fallbacks
                .get(&item.key)
                .cloned()
                .unwrap_or_default(),
            item_key: item.key,
            label: item.label,
            source_id: item.source,
            parts: item
                .parts
                .into_iter()
                .map(|p| HandoffChildPart {
                    url: p.url,
                    mirrors: p.mirrors,
                    mirror_index: 0,
                    size: p.size,
                    staged: None,
                })
                .collect(),
            password: item.password,
        };
        let row = add_child(
            state,
            &parent,
            &group,
            index,
            url,
            namespace,
            child,
            refusal.clone(),
        )
        .await?;
        if refusal.is_some() {
            folders.file_done(&group, index, None).await.ok();
        } else {
            start.push(row.id.clone());
        }
        children.push(row.id);
        index += 1;
    }
    for (key, why) in handoff.refused {
        let child = HandoffChild {
            parent_id: parent.id.clone(),
            source: item_source(&handoff.page, &key),
            item_key: key.clone(),
            label: key.clone(),
            source_id: String::new(),
            parts: Vec::new(),
            password: None,
            fallback_sources: Vec::new(),
        };
        let row = add_child(
            state,
            &parent,
            &group,
            index,
            parent.url.clone(),
            parent.plugin_namespace.clone(),
            child,
            Some(why),
        )
        .await?;
        folders.file_done(&group, index, None).await.ok();
        children.push(row.id);
        index += 1;
    }

    // Rows added in one loop can share a millisecond, and so a position; spread them in page order
    // so the queue (and every line ordered by it) serves them in that order.
    if let Some(Ok(Some(first))) = match children.first() {
        Some(id) => Some(state.download_queue.get(id).await),
        None => None,
    } {
        let positions: Vec<(String, f64)> = children
            .iter()
            .enumerate()
            .map(|(i, id)| (id.clone(), first.position + i as f64 * 0.01))
            .collect();
        state.download_queue.set_positions(&positions).await.ok();
    }
    parent.state = DownloadQueueState::HandedOff;
    parent.upload_folder = Some(UploadFolderRef {
        id: group.clone(),
        index: total,
    });
    // The options stay (no longer shown: the row is not waiting) so "pick more" can ask again
    // without reading the page.
    parent.error = None;
    parent.title = Some(handoff.title);
    parent.finished_at = Some(lanrurugi_core::clock::now_ms());
    state
        .download_queue
        .update(&parent)
        .await
        .map_err(|e| e.to_string())?;
    broadcast_full(state, &parent);

    start_rows(state.clone(), start).await;
    Ok((group, children))
}

#[allow(clippy::too_many_arguments)]
async fn add_child(
    state: &AppState,
    parent: &DownloadQueueItem,
    group: &str,
    index: u32,
    url: String,
    plugin_namespace: String,
    child: HandoffChild,
    refusal: Option<QueueError>,
) -> Result<DownloadQueueItem, String> {
    let mut row = state
        .download_queue
        .add(NewQueueItem {
            origin: QueueItemOrigin::Download,
            subscription_id: parent.subscription_id.clone(),
            url,
            plugin_namespace,
            file_size: child.parts.iter().map(|p| p.size).sum(),
            category: parent.category.clone(),
            metadata_tags: parent.metadata_tags.clone(),
            auto_fetch_metadata: parent.auto_fetch_metadata,
            overwrite_on_duplicate: parent.overwrite_on_duplicate,
            state: DownloadQueueState::Queued,
        })
        .await
        .map_err(|e| e.to_string())?;
    row.title = Some(child.label.clone());
    row.handoff = Some(child);
    row.upload_folder = Some(UploadFolderRef {
        id: group.to_string(),
        index,
    });
    if let Some(error) = refusal {
        row.state = DownloadQueueState::Error;
        row.error = Some(error);
        row.finished_at = Some(lanrurugi_core::clock::now_ms());
    }
    state
        .download_queue
        .update(&row)
        .await
        .map_err(|e| e.to_string())?;
    broadcast_add(state, &row);
    Ok(row)
}

/// What the plugin's `options` become for this row: parked for a choice, or chosen and handed off
/// straight away when the plugin's settings say so. A queue URL naming one item (`#key`, from a
/// subscription) narrows the options to it.
pub(crate) async fn receive_options(
    state: &AppState,
    item_id: &str,
    namespace: &str,
    info: &lanrurugi_plugin::protocol::PluginInfo,
    mut options: HandoffOptions,
) -> Result<(), QueueError> {
    let item = state
        .download_queue
        .get(item_id)
        .await
        .ok()
        .flatten()
        .ok_or(QueueError::Internal)?;
    if item.handoff.is_some() {
        return Err(QueueError::HandoffTooDeep {
            plugin: namespace.to_string(),
        });
    }
    let (page, only) = split_item_url(&item.url);
    if let Some(key) = only {
        options.items.retain(|i| i.key == key);
    }
    let settings = select::Settings::load(state, namespace).await;
    if settings.auto_select {
        let statuses = sources::statuses(state, &options.sources).await;
        let mut owned = owned::owned_items(state, page, &options).await;
        owned.extend(owned::queued_items(state, page, &options).await);
        let order = settings.order(&options);
        let policy = if only.is_some() {
            lanrurugi_storage::plugin_options::HandoffVolumePolicy::All
        } else {
            settings.volume_policy
        };
        let picked = select::auto_select(&options, &order, &statuses, &owned, policy);
        let mut kept = item;
        kept.pending_selection = serde_json::to_value(&options).ok();
        state
            .download_queue
            .update(&kept)
            .await
            .map_err(|_| QueueError::Internal)?;
        return api::hand_off_choices(state, item_id, namespace, info, &options, picked, false)
            .await
            .map(|_| ());
    }
    let mut item = item;
    item.state = DownloadQueueState::AwaitingSelection;
    item.title = Some(options.title.clone());
    item.pending_selection = serde_json::to_value(&options).ok();
    item.error = None;
    state
        .download_queue
        .update(&item)
        .await
        .map_err(|_| QueueError::Internal)?;
    broadcast_full(state, &item);
    Ok(())
}

/// After every mirror of a part failed on its source: the same item from the next usable source,
/// asked of the plugin that handed it off. `false` when there is no other source to try.
pub(crate) async fn switch_source(state: &AppState, item_id: &str) -> bool {
    let Ok(Some(mut row)) = state.download_queue.get(item_id).await else {
        return false;
    };
    let Some(child) = row.handoff.clone() else {
        return false;
    };
    let Some(next) = child.fallback_sources.first().cloned() else {
        return false;
    };
    let Ok(Some(parent)) = state.download_queue.get(&child.parent_id).await else {
        return false;
    };
    let Ok(info) = crate::plugins::info_of(state, &parent.plugin_namespace).await else {
        return false;
    };
    let selection = vec![(child.item_key.clone(), next.clone())];
    let Ok(items) = api::ask_for_items(state, &parent, &info, &selection).await else {
        return false;
    };
    let Some(item) = items.into_iter().find(|i| i.key == child.item_key) else {
        return false;
    };
    let url = item.parts[0].url.clone();
    let Some((namespace, _)) = crate::plugins::resolve_download_plugin_for_url(state, &url).await
    else {
        return false;
    };
    tracing::info!(item = %child.item_key, from = %child.source_id, to = %next, "hand-off: switching source");
    row.url = url;
    row.plugin_namespace = namespace;
    row.handoff = Some(HandoffChild {
        source_id: next,
        fallback_sources: child.fallback_sources[1..].to_vec(),
        parts: item
            .parts
            .into_iter()
            .map(|p| HandoffChildPart {
                url: p.url,
                mirrors: p.mirrors,
                mirror_index: 0,
                size: p.size,
                staged: None,
            })
            .collect(),
        password: item.password.or(child.password),
        ..child
    });
    row.state = DownloadQueueState::Queued;
    row.error = None;
    if state.download_queue.update(&row).await.is_err() {
        return false;
    }
    broadcast_full(state, &row);
    start_rows(state.clone(), vec![row.id.clone()]).await;
    true
}

/// A hand-off row reached a terminal outcome: counts it toward its group (the last one makes the
/// group's tankoubon when asked for).
pub(crate) async fn child_finished(
    state: &AppState,
    auth: Option<&crate::auth_context::AuthContext>,
    item: &DownloadQueueItem,
    archive: Option<&str>,
) {
    if item.handoff.is_none() {
        return;
    }
    if let Some(folder) = &item.upload_folder {
        crate::upload_folders::file_finished(state, auth, folder, archive).await;
    }
}

/// Errors a row is created with when it could never be queued; such a row was counted toward its
/// group already.
fn refused_at_creation(error: Option<&QueueError>) -> bool {
    matches!(
        error,
        Some(
            QueueError::NoPluginForUrl { .. }
                | QueueError::HandoffTooDeep { .. }
                | QueueError::HandoffItemGone { .. }
                | QueueError::HandoffSourceUnusable { .. }
        )
    )
}

/// A deleted queue row: a group head takes its rows that are not running with it; a row deleted
/// before it finished counts toward its group as failed, and its downloaded parts go.
pub(crate) async fn after_delete(
    state: &AppState,
    auth: Option<&crate::auth_context::AuthContext>,
    item: &DownloadQueueItem,
) {
    if item.state == DownloadQueueState::HandedOff {
        let Ok(rows) = state.download_queue.list_all().await else {
            return;
        };
        for row in rows.iter().filter(|r| {
            r.handoff.as_ref().is_some_and(|h| h.parent_id == item.id)
                && !matches!(
                    r.state,
                    DownloadQueueState::Starting
                        | DownloadQueueState::Waiting
                        | DownloadQueueState::Downloading
                )
        }) {
            if state.download_queue.delete(&row.id).await.is_ok() {
                if let Some(tx) = &state.download_queue_tx {
                    let _ = tx.send(serde_json::json!({ "kind": "remove", "id": &row.id }));
                }
                discard_parts(state, row).await;
            }
        }
        return;
    }
    if item.handoff.is_none() {
        return;
    }
    if item.state != DownloadQueueState::Done && !refused_at_creation(item.error.as_ref()) {
        child_finished(state, auth, item, None).await;
    }
    discard_parts(state, item).await;
}

async fn discard_parts(state: &AppState, item: &DownloadQueueItem) {
    let Some(child) = &item.handoff else {
        return;
    };
    let parts: Vec<std::path::PathBuf> = child
        .parts
        .iter()
        .filter_map(|p| p.staged.as_ref().map(|s| s.path.clone().into()))
        .collect();
    let work = crate::download_manager::unpack::work_dir(state, &item.id);
    lanrurugi_unpack::clean_up(&work, &parts).await;
}

#[cfg(test)]
mod tests {
    use super::*;
    use lanrurugi_plugin::protocol::HandoffPart;

    fn item(key: &str, url: &str) -> HandoffItem {
        HandoffItem {
            key: key.into(),
            label: key.into(),
            source: "rg".into(),
            parts: vec![HandoffPart {
                url: url.into(),
                mirrors: vec![],
                size: None,
            }],
            password: None,
        }
    }

    #[test]
    fn repeated_keys_and_bad_links_are_refused() {
        assert!(validate(&[item("a", "https://x/1"), item("b", "https://x/2")]).is_ok());
        assert!(validate(&[item("a", "https://x/1"), item("a", "https://x/2")]).is_err());
        assert!(validate(&[item("a", "ftp://x/1")]).is_err());
        let mut empty = item("a", "https://x/1");
        empty.parts.clear();
        assert!(validate(&[empty]).is_err());
    }

    #[test]
    fn a_link_goes_to_another_plugin_only() {
        assert_eq!(unusable(Some("download/rg"), "download/agg", "u"), None);
        assert_eq!(
            unusable(None, "download/agg", "u"),
            Some(QueueError::NoPluginForUrl { url: "u".into() })
        );
        assert_eq!(
            unusable(Some("download/agg"), "download/agg", "u"),
            Some(QueueError::HandoffTooDeep {
                plugin: "download/agg".into()
            })
        );
    }

    #[test]
    fn an_item_url_splits_into_page_and_key() {
        assert_eq!(
            split_item_url("https://a/b/#v05"),
            ("https://a/b/", Some("v05"))
        );
        assert_eq!(split_item_url("https://a/b/"), ("https://a/b/", None));
        assert_eq!(split_item_url("https://a/b/#"), ("https://a/b/", None));
        assert_eq!(item_source("https://a/b/", "v05"), "https://a/b/#v05");
    }
}
