//! Folding a recycle-bin record into the library's copy of the same file.
//!
//! The bin keys entries by archive id, so a file deleted and then downloaded or uploaded again
//! comes back as a fresh record while its old bookmarks, categories, stamps and progress sit in the
//! bin. A download folds them in by itself; an upload offers it on its queue row; the bin page
//! offers it on the entry. All three go through [`merge_into_library`].

use lanrurugi_core::entities::Archive;
use lanrurugi_core::ids::ArchiveId;
use lanrurugi_storage::activity::{action_types, ActivityTarget, Outcome};
use lanrurugi_storage::download_queue::{RecycleMatch, RecycleMatchState};
use lanrurugi_storage::recycle::{
    merge_snapshot, remove_entry_dir, RecycleEntry, RecycleMergeSummary, RECYCLE_SCHEMA,
};
use serde_json::json;

use crate::auth_context::AuthContext;
use crate::AppState;

#[derive(Debug)]
pub(crate) enum MergeError {
    /// No bin entry, no live archive, or the two are not the same file.
    NoMatch,
    Failed(String),
}

/// The bin entry for `id` when the library holds that same file again: same id, the same
/// whole-file hash when both sides recorded one, and not a member of a recycled Tankoubon (which
/// restores as a whole).
async fn matching(state: &AppState, id: &ArchiveId) -> Option<(RecycleEntry, Archive)> {
    let repo = crate::recycle::repository(state);
    let entry = repo.get(id).await.ok().flatten()?;
    if entry.schema != RECYCLE_SCHEMA {
        return None;
    }
    let live = state.repos.archives.get(id).await.ok().flatten()?;
    if let (Some(old), Some(new)) = (&entry.snapshot.blake3, &live.blake3)
        && !old.eq_ignore_ascii_case(new)
    {
        return None;
    }
    let in_recycled_tank = repo.list_tanks().await.ok().is_some_and(|tanks| {
        tanks
            .iter()
            .any(|tank| tank.grouping.archives.iter().any(|member| member == id))
    });
    (!in_recycled_tank).then_some((entry, live))
}

/// What [`merge_into_library`] would bring back, without changing anything.
pub(crate) async fn preview(state: &AppState, id: &ArchiveId) -> Option<RecycleMergeSummary> {
    let (entry, mut live) = matching(state, id).await?;
    Some(merge_snapshot(&mut live, &entry))
}

/// Puts the bin entry's record onto the live archive and drops the entry (its file is the same
/// bytes the library already holds).
pub(crate) async fn merge_into_library(
    state: &AppState,
    id: &ArchiveId,
    auth: Option<&AuthContext>,
) -> Result<RecycleMergeSummary, MergeError> {
    let _entry_guard = state.lock_filename(&format!("recycle:{id}")).await;
    let (entry, _) = matching(state, id).await.ok_or(MergeError::NoMatch)?;
    let snap = &entry.snapshot;

    let mut summary = None;
    let merged = state
        .repos
        .archives
        .update_then(
            id,
            |archive| summary = Some(merge_snapshot(archive, &entry)),
            |old, new| async move {
                if old.isnew != new.isnew
                    && let Err(e) = lanrurugi_search::indexer::set_isnew_index(
                        &state.redis.search,
                        new.id.as_str(),
                        new.isnew,
                    )
                    .await
                {
                    tracing::warn!(id = %new.id, error = %e, "failed to update the new flag index");
                }
                crate::archives::reindex_title_and_tags(state, old, new).await;
            },
        )
        .await
        .map_err(|e| MergeError::Failed(e.to_string()))?
        .ok_or(MergeError::NoMatch)?;
    let summary = summary.ok_or(MergeError::NoMatch)?;

    if !snap.version_history.is_empty()
        && state
            .repos
            .archives
            .version_history(id)
            .await
            .ok()
            .flatten()
            .is_none_or(|chain| chain.is_empty())
        && let Err(e) = state
            .repos
            .archives
            .set_version_history(id, &snap.version_history)
            .await
    {
        tracing::warn!(%id, error = %e, "failed to bring back a recycled archive's revision chain");
    }
    for category in &snap.categories {
        if let Err(e) =
            crate::categories::add_archive_to_category(state, category.as_str(), id.as_str()).await
        {
            tracing::warn!(%id, category = %category, error = ?e, "failed to bring back a category membership");
        }
    }
    for bookmark in &snap.bookmarks {
        if let Err(e) = state
            .bookmarks
            .add(id.as_str(), bookmark.page, bookmark.bookmarked_at)
            .await
        {
            tracing::warn!(%id, page = bookmark.page, error = %e, "failed to bring back a bookmark");
            continue;
        }
        if let Some(name) = &bookmark.name {
            let _ = state
                .bookmarks
                .set_name(id.as_str(), bookmark.page, Some(name))
                .await;
        }
    }
    for stamp in &snap.stamps {
        if let Err(e) = state.repos.stamps.restore_raw(stamp).await {
            tracing::warn!(%id, stamp = %stamp.stamp_id, error = %e, "failed to bring back a stamp");
        }
    }
    if summary.patch {
        let destination =
            lanrurugi_scanner::patch::patch_path_for(std::path::Path::new(&merged.file));
        if crate::recycle::take_patch_out_of_bin(state, id, &destination).await {
            let _ = state
                .repos
                .archives
                .update(id, |archive| archive.has_patch = true)
                .await;
        }
    }
    if let Ok(tanks) = state.repos.groupings.for_archive(id).await {
        let joined: Vec<String> = tanks.into_iter().map(|g| g.tankid.0).collect();
        if let Err(e) =
            lanrurugi_search::indexer::sync_tank_membership(&state.redis.search, &joined, &[]).await
        {
            tracing::warn!(%id, error = %e, "failed to index a merged archive's tankoubons");
        }
    }

    if let Err(e) = crate::recycle::repository(state).remove(id).await {
        tracing::warn!(%id, error = %e, "failed to drop a merged entry from the bin inventory");
    }
    let _ = remove_entry_dir(&state.library.archive_dir, id).await;

    let target = ActivityTarget {
        id: Some(id.to_string()),
        label: Some(merged.title.clone()),
        kind: Some("archive".to_string()),
    };
    let after = Some(json!({ "merged_into_library": summary }));
    match auth {
        Some(_) => {
            crate::activity::record_manual(
                state,
                auth,
                action_types::ARCHIVE_RESTORE,
                target,
                Outcome::Success,
                None,
                after,
            )
            .await;
        }
        None => {
            crate::activity::record_automatic(
                state,
                "recycle_bin",
                action_types::ARCHIVE_RESTORE,
                target,
                Outcome::Success,
                after,
                None,
            )
            .await;
        }
    }
    if let Some(source) =
        crate::subscriptions::api::archive_source(snap.primary_source.as_deref(), &snap.tags)
    {
        crate::subscriptions::api::clear_library_deletion(state, &source).await;
    }
    Ok(summary)
}

/// After a file is catalogued: when the bin still holds its record, a download (`apply`) folds it
/// in and an upload records the offer, both noted on the queue row.
pub(crate) async fn after_ingest(
    state: &AppState,
    archive_id: &str,
    queue_item_id: Option<&str>,
    apply: bool,
) {
    let id = ArchiveId(archive_id.to_string());
    let (state_after, summary) = if apply {
        match merge_into_library(state, &id, None).await {
            Ok(summary) => (RecycleMatchState::Restored, summary),
            Err(MergeError::NoMatch) => return,
            Err(MergeError::Failed(e)) => {
                tracing::warn!(%id, error = %e, "could not fold a recycle-bin record into a new download");
                return;
            }
        }
    } else {
        match preview(state, &id).await {
            Some(summary) => (RecycleMatchState::Offered, summary),
            None => return,
        }
    };
    if let Some(item_id) = queue_item_id {
        set_row(
            state,
            item_id,
            Some(RecycleMatch {
                archive_id: archive_id.to_string(),
                state: state_after,
                summary,
            }),
        )
        .await;
    }
}

/// Writes the row's recycle note (or moves it to `state`) and tells open queue pages.
pub(crate) async fn set_row(state: &AppState, item_id: &str, note: Option<RecycleMatch>) {
    let Ok(Some(mut item)) = state.download_queue.get(item_id).await else {
        return;
    };
    item.recycle_match = note;
    if let Err(e) = state.download_queue.update(&item).await {
        tracing::warn!(%item_id, error = %e, "failed to note a recycle-bin match on a queue row");
        return;
    }
    if let Some(tx) = state.download_queue_tx.as_ref() {
        let _ = tx.send(json!({
            "kind": "update",
            "id": item_id,
            "recycle_match": &item.recycle_match,
        }));
    }
}

/// Moves the row's existing note to `to`, keeping its summary.
pub(crate) async fn settle_row(state: &AppState, item_id: &str, to: RecycleMatchState) {
    let Ok(Some(item)) = state.download_queue.get(item_id).await else {
        return;
    };
    if let Some(mut note) = item.recycle_match {
        note.state = to;
        set_row(state, item_id, Some(note)).await;
    }
}
