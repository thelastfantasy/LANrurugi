//! Following a replaced archive to the archive(s) that took its place, so a saved reader or edit
//! link to an old revision still opens the work (`lanrurugi_storage::archive_successors`).

use lanrurugi_core::ids::ArchiveId;
use serde::Serialize;

use crate::AppState;

/// How far a lookup follows entries that are themselves gone: the store points straight at the
/// newest ids, so more than one step only happens after a lost or partial write.
const MAX_STEPS: usize = 8;

/// Records that `old` was replaced by `new` (one id, or a split's volumes). Call it only once the
/// old archive is really gone: while it still exists, links to it must keep opening it.
pub(crate) async fn record(state: &AppState, old: &ArchiveId, new: &[ArchiveId]) {
    let new: Vec<String> = new.iter().map(|id| id.as_str().to_string()).collect();
    lanrurugi_storage::archive_successors::record_replacement(
        &state.redis.archive,
        &state.library.archive_dir,
        old.as_str(),
        &new,
    )
    .await;
}

/// Where a missing archive went, for its 404.
#[derive(Debug, Serialize)]
#[serde(tag = "kind", rename_all = "snake_case")]
pub(crate) enum Successor {
    /// One newer archive took its place.
    Replaced { id: String, title: String },
    /// It was split into these volumes.
    Split { volumes: Vec<Volume> },
    /// It was replaced, but what replaced it is gone too.
    Gone,
}

#[derive(Debug, Serialize)]
pub(crate) struct Volume {
    pub id: String,
    pub title: String,
}

/// What replaced the missing `id`, limited to archives `auth` may open. `None` when it was never
/// replaced (or everything it became is outside a guest's scope).
pub(crate) async fn resolve(
    state: &AppState,
    auth: Option<&crate::auth_context::AuthContext>,
    id: &ArchiveId,
) -> Option<Successor> {
    let repo = lanrurugi_storage::archive_successors::ArchiveSuccessorsRepository::new(
        state.redis.archive.clone(),
    );
    let mut pending = repo.successors(id.as_str()).await.ok()?;
    if pending.is_empty() {
        return None;
    }
    let mut seen = std::collections::HashSet::from([id.as_str().to_string()]);
    let mut found: Vec<Volume> = Vec::new();
    let mut hidden = false;
    for _ in 0..MAX_STEPS {
        let mut next = Vec::new();
        for candidate in pending {
            if !seen.insert(candidate.clone()) {
                continue;
            }
            let candidate_id = ArchiveId(candidate.clone());
            match state.repos.archives.get(&candidate_id).await {
                Ok(Some(archive)) => {
                    if crate::archives::read_denied(state, auth, &candidate_id).await {
                        hidden = true;
                    } else {
                        found.push(Volume {
                            id: candidate,
                            title: archive.title,
                        });
                    }
                }
                Ok(None) => next.extend(repo.successors(&candidate).await.unwrap_or_default()),
                Err(_) => {}
            }
        }
        if next.is_empty() {
            break;
        }
        pending = next;
    }
    match found.len() {
        0 if hidden => None,
        0 => Some(Successor::Gone),
        1 => {
            let only = found.remove(0);
            Some(Successor::Replaced {
                id: only.id,
                title: only.title,
            })
        }
        _ => Some(Successor::Split { volumes: found }),
    }
}

/// Copies replacements the activity log recorded before this store existed into it: revisions,
/// duplicate-page rewrites, tankoubon member replacements and splits that deleted their source.
/// Runs once (marker next to the store); `false` when the log could not be read, so the next start
/// tries again. Links whose old archive still exists, or that the store already has, are skipped.
pub async fn backfill_once(state: AppState) -> bool {
    let repo = lanrurugi_storage::archive_successors::ArchiveSuccessorsRepository::new(
        state.redis.archive.clone(),
    );
    match repo.backfilled().await {
        Ok(true) => return true,
        Ok(false) => {}
        Err(_) => return false,
    }
    let Some(mut links) = logged_replacements(&state).await else {
        tracing::warn!("archive successors: activity log unreadable; will retry next start");
        return false;
    };
    // Oldest first, so a chain is replayed in the order it happened.
    links.sort_by_key(|link| link.0);
    let mut seen = std::collections::HashSet::new();
    let mut current = std::collections::BTreeSet::new();
    let mut recorded = 0usize;
    for (_, old, new) in links {
        if new.is_empty() || !seen.insert(old.clone()) {
            continue;
        }
        if !matches!(
            state.repos.archives.get(&ArchiveId(old.clone())).await,
            Ok(None)
        ) {
            continue;
        }
        if !repo.successors(&old).await.unwrap_or_default().is_empty() {
            continue;
        }
        if repo.record(&old, &new).await.is_ok() {
            recorded += 1;
            current.extend(new);
        }
        tokio::task::yield_now().await;
    }
    // The sidecars of the archives that still exist carry their former ids for a rebuild.
    for id in current {
        if !matches!(
            state.repos.archives.get(&ArchiveId(id.clone())).await,
            Ok(Some(_))
        ) {
            continue;
        }
        let former = repo.predecessors(&id).await.unwrap_or_default();
        if former.is_empty() {
            continue;
        }
        if let Err(e) = lanrurugi_storage::sidecar::amend(&state.library.archive_dir, &id, |s| {
            s.former_ids = former
        })
        .await
        {
            tracing::warn!(%id, error = %e, "could not write former ids into the sidecar");
        }
    }
    let marked = repo.mark_backfilled().await.is_ok();
    tracing::info!(
        recorded,
        "archive successors backfilled from the activity log"
    );
    marked
}

/// `(when, old id, what replaced it)` for every successful replacement in the log, live and
/// archived. `None` when a page of it could not be read.
async fn logged_replacements(state: &AppState) -> Option<Vec<(i64, String, Vec<String>)>> {
    use lanrurugi_storage::activity::{action_types, ActivityFilter};
    let filter = ActivityFilter {
        action_types: [
            action_types::ARCHIVE_INGEST,
            action_types::ARCHIVE_REPLACE,
            action_types::ARCHIVE_DELETE,
            action_types::ARCHIVE_DUPLICATE_PAGES_DELETE,
            action_types::TANKOUBON_MEMBER_REPLACE,
            action_types::ARCHIVE_SPLIT_EXECUTE,
        ]
        .map(str::to_string)
        .to_vec(),
        ..ActivityFilter::default()
    };
    let mut links = Vec::new();
    for archived in [false, true] {
        let mut cursor: Option<String> = None;
        loop {
            let page = if archived {
                state
                    .activity
                    .list_archived(&filter, cursor.as_deref(), 500)
                    .await
            } else {
                state
                    .activity
                    .list_page(&filter, cursor.as_deref(), 500)
                    .await
            }
            .ok()?;
            for entry in &page.entries {
                links.extend(replacement_links(entry));
            }
            match page.next_cursor {
                Some(next) => cursor = Some(next),
                None => break,
            }
        }
    }
    Some(links)
}

/// The replacements one activity entry records (see each writer's `after` payload).
fn replacement_links(
    entry: &lanrurugi_storage::activity::ActivityEntry,
) -> Vec<(i64, String, Vec<String>)> {
    use lanrurugi_storage::activity::{action_types as t, Outcome};
    if !matches!(entry.outcome, Outcome::Success) {
        return Vec::new();
    }
    let Some(after) = entry.after.as_ref() else {
        return Vec::new();
    };
    let str_at = |v: &serde_json::Value, key: &str| v.get(key)?.as_str().map(str::to_string);
    let target = entry.target.id.clone();
    let at = entry.timestamp;
    let link = |old: Option<String>, new: Option<String>| match (old, new) {
        (Some(old), Some(new)) if old != new => vec![(at, old, vec![new])],
        _ => Vec::new(),
    };
    match entry.action_type.as_str() {
        t::ARCHIVE_INGEST | t::ARCHIVE_REPLACE => after
            .get("replaced")
            .and_then(|r| r.as_array())
            .into_iter()
            .flatten()
            .flat_map(|r| link(str_at(r, "archive_id"), target.clone()))
            .collect(),
        t::ARCHIVE_DELETE => link(
            target,
            after
                .get("replaced_by")
                .and_then(|r| str_at(r, "archive_id")),
        ),
        t::ARCHIVE_DUPLICATE_PAGES_DELETE => link(str_at(after, "previous_archive_id"), target),
        t::TANKOUBON_MEMBER_REPLACE => link(
            str_at(after, "previous_archive_id"),
            str_at(after, "archive"),
        ),
        t::ARCHIVE_SPLIT_EXECUTE => {
            let deleted = after.get("deleted_original").and_then(|d| d.as_bool()) == Some(true);
            let volumes: Vec<String> = after
                .get("new_archive_ids")
                .and_then(|v| v.as_array())
                .into_iter()
                .flatten()
                .filter_map(|v| v.as_str().map(str::to_string))
                .collect();
            match target {
                Some(old) if deleted && !volumes.is_empty() => vec![(at, old, volumes)],
                _ => Vec::new(),
            }
        }
        _ => Vec::new(),
    }
}
