//! Archive origins (035): built from the path that catalogues an archive, shown in the overview,
//! and backfilled once for archives catalogued before they were recorded.

use std::collections::HashMap;
use std::future::Future;

use axum::extract::{Path, State};
use axum::response::{IntoResponse, Response};
use axum::routing::get;
use axum::Router;
use deadpool_redis::redis::AsyncCommands;
use lanrurugi_core::ids::{ArchiveId, TankId};
use lanrurugi_core::origin::{ArchiveOrigin, OriginKind};
use lanrurugi_storage::download_queue::{DownloadQueueItem, QueueItemOrigin};
use lanrurugi_storage::keys::ORIGIN_BACKFILL_MARKER_KEY;
use serde_json::json;

use crate::common::{error, not_found};
use crate::AppState;

tokio::task_local! {
    static ORIGIN: ArchiveOrigin;
}

pub fn router() -> Router<AppState> {
    Router::new()
        .route("/archives/{id}/origin", get(archive_origin))
        .route("/tankoubons/{id}/origins", get(tankoubon_origins))
}

fn now_secs() -> u64 {
    lanrurugi_core::clock::now_secs() as u64
}

/// Runs `future` with `origin` as what any archive it catalogues came in as.
pub async fn scoped<F: Future>(origin: ArchiveOrigin, future: F) -> F::Output {
    ORIGIN.scope(origin, future).await
}

/// The origin for an archive catalogued now: the scoped one, else the current download's queue
/// row's, else `None` (the pipeline records a scan).
pub async fn for_catalogue(state: &AppState) -> Option<ArchiveOrigin> {
    if let Ok(origin) = ORIGIN.try_with(Clone::clone) {
        return Some(ArchiveOrigin {
            at: now_secs(),
            ..origin
        });
    }
    let item_id = crate::ingest_clock::queue_item_id()?;
    let item = state.download_queue.get(&item_id).await.ok().flatten()?;
    Some(from_queue_item(state, &item, now_secs()).await)
}

/// What a queue row says about where its archive came from.
pub async fn from_queue_item(state: &AppState, item: &DownloadQueueItem, at: u64) -> ArchiveOrigin {
    let queued_at = (item.created_at > 0).then_some((item.created_at / 1000) as u64);
    let mut origin = match item.origin {
        QueueItemOrigin::LocalUpload => {
            let mut o = ArchiveOrigin::new(OriginKind::Upload, at);
            o.filename = Some(item.url.clone()).filter(|f| !f.is_empty());
            o
        }
        QueueItemOrigin::ShareImport => {
            let mut o = ArchiveOrigin::new(OriginKind::ShareImport, at);
            o.share_import_id = item.share_import_id.clone();
            o
        }
        QueueItemOrigin::Download => {
            let kind = if item.subscription_id.is_some() {
                OriginKind::Subscription
            } else {
                OriginKind::Download
            };
            let mut o = ArchiveOrigin::new(kind, at);
            o.url = Some(item.url.clone()).filter(|u| !u.is_empty());
            o.plugin = Some(item.plugin_namespace.clone()).filter(|p| !p.is_empty());
            o
        }
    };
    origin.queued_at = queued_at;
    if let Some(sub_id) = &item.subscription_id {
        origin.subscription_id = Some(sub_id.clone());
        origin.subscription_name = state
            .subscriptions
            .get(sub_id)
            .await
            .ok()
            .flatten()
            .map(|s| s.name);
    }
    origin
}

/// Where what an origin points at stands now: the archive it was split from (its current title, or
/// gone) and whether its subscription still exists.
async fn refs(state: &AppState, origin: Option<&ArchiveOrigin>) -> serde_json::Value {
    let Some(origin) = origin else {
        return json!({});
    };
    let mut out = serde_json::Map::new();
    if let Some(parent) = &origin.split_from {
        let found = state
            .repos
            .archives
            .get(&ArchiveId(parent.clone()))
            .await
            .ok()
            .flatten();
        out.insert("split_from_exists".into(), json!(found.is_some()));
        if let Some(found) = found {
            out.insert("split_from_title".into(), json!(found.title));
        }
    }
    if let Some(sub) = &origin.subscription_id {
        let exists = state.subscriptions.get(sub).await.ok().flatten().is_some();
        out.insert("subscription_exists".into(), json!(exists));
    }
    serde_json::Value::Object(out)
}

/// `GET /archives/{id}/origin`
async fn archive_origin(State(state): State<AppState>, Path(id): Path<ArchiveId>) -> Response {
    match state.repos.archives.get(&id).await {
        Ok(Some(archive)) => {
            let refs = refs(&state, archive.origin.as_ref()).await;
            axum::Json(json!({ "origin": archive.origin, "refs": refs })).into_response()
        }
        Ok(None) => not_found("archive_origin", format!("{id} doesn't exist")),
        Err(e) => error(
            axum::http::StatusCode::INTERNAL_SERVER_ERROR,
            "archive_origin",
            e.to_string(),
        ),
    }
}

/// `GET /tankoubons/{id}/origins` — every member's origin, in member order.
async fn tankoubon_origins(State(state): State<AppState>, Path(id): Path<TankId>) -> Response {
    let tank = match state.repos.groupings.get(&id).await {
        Ok(Some(tank)) => tank,
        Ok(None) => return not_found("tankoubon_origins", format!("{id} doesn't exist")),
        Err(e) => {
            return error(
                axum::http::StatusCode::INTERNAL_SERVER_ERROR,
                "tankoubon_origins",
                e.to_string(),
            )
        }
    };
    let mut members = Vec::with_capacity(tank.archives.len());
    for member in &tank.archives {
        if let Ok(Some(archive)) = state.repos.archives.get(member).await {
            let refs = refs(&state, archive.origin.as_ref()).await;
            members.push(json!({
                "id": member,
                "title": archive.title,
                "origin": archive.origin,
                "refs": refs,
            }));
        }
    }
    axum::Json(json!({ "members": members })).into_response()
}

/// Gives archives catalogued before 035 the origin their records still tell: a download-queue row
/// that produced them, else their `archive.ingest` activity entry. Runs once; only empty origins
/// are written, so a rerun changes nothing. `true` once it has completed (now or earlier): a read
/// that failed leaves the marker unset, so the next start tries again — and the caller must not
/// delete the activity records it reads until then.
pub async fn backfill_once(state: AppState) -> bool {
    let done = match state.redis.config.get().await {
        Ok(mut conn) => match conn.exists::<_, bool>(ORIGIN_BACKFILL_MARKER_KEY).await {
            Ok(done) => done,
            Err(_) => return false,
        },
        Err(_) => return false,
    };
    if done {
        return true;
    }
    let mut known: HashMap<String, ArchiveOrigin> = HashMap::new();
    let Ok(items) = state.download_queue.list_all().await else {
        tracing::warn!("archive origins: download queue unreadable; will retry next start");
        return false;
    };
    for item in items {
        let Some(ids) = &item.archive_ids else {
            continue;
        };
        let at = item
            .finished_at
            .map(|ms| (ms / 1000) as u64)
            .unwrap_or_else(|| (item.created_at / 1000) as u64);
        let origin = from_queue_item(&state, &item, at).await;
        for id in ids {
            known.entry(id.clone()).or_insert_with(|| ArchiveOrigin {
                backfilled: true,
                ..origin.clone()
            });
        }
    }
    share_import_origins(&state, &mut known).await;
    if !ingest_activity_origins(&state, &mut known).await {
        tracing::warn!("archive origins: activity log unreadable; will retry next start");
        return false;
    }

    let mut written = 0usize;
    for (id, origin) in known {
        let id = ArchiveId(id);
        let result = state
            .lifecycle
            .update_archive(&id, |archive| {
                if archive.origin.is_none() {
                    archive.origin = Some(origin);
                }
            })
            .await;
        if matches!(result, Ok(Some(_))) {
            written += 1;
        }
        tokio::task::yield_now().await;
    }
    let marked = match state.redis.config.get().await {
        Ok(mut conn) => conn
            .set::<_, _, ()>(ORIGIN_BACKFILL_MARKER_KEY, now_secs())
            .await
            .is_ok(),
        Err(_) => false,
    };
    tracing::info!(written, "archive origins backfilled");
    marked
}

/// What the activity log says about how each archive no queue row accounts for came in: the
/// ingest records (upload, download — a subscription's when the scheduler started it — and scan,
/// replacements included), and the archives a split created. The log lists newest first, so the
/// earliest record per archive is the one kept.
/// `false` when a page could not be read (nothing from the log is used then).
async fn ingest_activity_origins(
    state: &AppState,
    known: &mut HashMap<String, ArchiveOrigin>,
) -> bool {
    use lanrurugi_storage::activity::{action_types, ActivityFilter};
    let filter = ActivityFilter {
        action_types: vec![
            action_types::ARCHIVE_INGEST.to_string(),
            action_types::ARCHIVE_REPLACE.to_string(),
            action_types::ARCHIVE_SPLIT_ZIP_CREATED.to_string(),
        ],
        ..ActivityFilter::default()
    };
    let mut from_activity: HashMap<String, ArchiveOrigin> = HashMap::new();
    let mut cursor: Option<String> = None;
    loop {
        let Ok(page) = state
            .activity
            .list_page(&filter, cursor.as_deref(), 500)
            .await
        else {
            return false;
        };
        for entry in &page.entries {
            if !matches!(entry.outcome, lanrurugi_storage::activity::Outcome::Success) {
                continue;
            }
            let Some(id) = entry.target.id.clone() else {
                continue;
            };
            if known.contains_key(&id) {
                continue;
            }
            if let Some(origin) = origin_from_entry(entry) {
                from_activity.insert(id, origin);
            }
        }
        match page.next_cursor {
            Some(next) => cursor = Some(next),
            None => break,
        }
    }
    known.extend(from_activity);
    true
}

/// One activity record as an origin, when it records an archive coming in.
fn origin_from_entry(entry: &lanrurugi_storage::activity::ActivityEntry) -> Option<ArchiveOrigin> {
    use lanrurugi_storage::activity::action_types;
    let after = entry.after.as_ref();
    let field = |name: &str| {
        after
            .and_then(|a| a.get(name))
            .and_then(|v| v.as_str())
            .filter(|v| !v.is_empty())
            .map(str::to_string)
    };
    let at = entry.timestamp.max(0) as u64;
    let mut origin = if entry.action_type.as_str() == action_types::ARCHIVE_SPLIT_ZIP_CREATED {
        let mut o = ArchiveOrigin::new(OriginKind::Split, at);
        o.split_from = field("source_archive_id");
        o
    } else {
        // An ingest that found the bytes already catalogued did not bring this archive in.
        if after
            .and_then(|a| a.get("is_new"))
            .and_then(|v| v.as_bool())
            == Some(false)
        {
            return None;
        }
        let by_subscription = entry.actor.id.as_deref() == Some("subscription");
        let mut o = match field("source").as_deref() {
            Some("upload") => ArchiveOrigin::new(OriginKind::Upload, at),
            Some("download") if by_subscription => ArchiveOrigin::new(OriginKind::Subscription, at),
            Some("download") => ArchiveOrigin::new(OriginKind::Download, at),
            Some("scanner") => ArchiveOrigin::new(OriginKind::Scan, at),
            _ => return None,
        };
        o.filename = field("filename").filter(|_| o.kind == OriginKind::Upload);
        o.url = field("source_url");
        o.plugin = field("plugin_namespace");
        o
    };
    origin.backfilled = true;
    Some(origin)
}

/// Archives a share import brought in, from the imports' own records.
async fn share_import_origins(state: &AppState, known: &mut HashMap<String, ArchiveOrigin>) {
    let imports = lanrurugi_storage::shares::ShareImportRepository::new(state.redis.config.clone());
    let Ok(list) = imports.list().await else {
        return;
    };
    for import in list {
        for archive in &import.archives {
            let Some(local) = &archive.local_archive_id else {
                continue;
            };
            known.entry(local.clone()).or_insert_with(|| {
                let mut o =
                    ArchiveOrigin::new(OriginKind::ShareImport, import.created_at.max(0) as u64);
                o.share_import_id = Some(import.id.to_string());
                o.share_label = Some(import.title.clone()).filter(|t| !t.is_empty());
                o.backfilled = true;
                o
            });
        }
    }
}
