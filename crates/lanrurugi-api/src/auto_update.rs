//! Automatic updates: an archive the user marked is checked on a schedule (a local time of day in the
//! settings' timezone, every N hours), and a newer revision on its source site is queued and started
//! the way a subscription's download is. The check itself is [`crate::revision_check::check`]; this
//! module only decides when, and what to do with the answer.
//!
//! One record per archive in `LANRURUGI_AUTO_UPDATES` (config database). It follows the archive:
//! a newer revision replacing it takes the record over ([`carry`]), a recycled archive keeps it, and
//! one whose archive is gone for good is dropped on the next tick.

use std::time::Duration;

use axum::extract::{Path, State};
use axum::http::StatusCode;
use axum::response::Response;
use axum::routing::get;
use axum::{Json, Router};
use deadpool_redis::redis::AsyncCommands;
use jiff::civil::{Date, Time};
use jiff::tz::TimeZone;
use jiff::{SignedDuration, Span, Timestamp};
use serde::{Deserialize, Serialize};
use serde_json::{json, Value};

use lanrurugi_storage::activity::{action_types, ActivityTarget, Outcome};

use crate::auth_context::AuthContext;
use crate::common::{error, ok};
use crate::AppState;

const KEY: &str = "LANRURUGI_AUTO_UPDATES";
const TICK: Duration = Duration::from_secs(60);
/// Every interval divides a day or is whole days, so a schedule keeps its clock time across DST.
pub const INTERVALS: [u32; 6] = [6, 12, 24, 48, 72, 168];

#[derive(Debug, Clone, Serialize, Deserialize, PartialEq)]
pub struct AutoUpdate {
    pub archive_id: String,
    /// Local time of day, `HH:MM`, in the settings' timezone.
    pub at: String,
    pub every_hours: u32,
    /// Local date multi-day intervals count from (the day the schedule was set).
    pub since: String,
    pub created_at: i64,
    /// When the schedule was last changed: the next run counts from here, not from a past check.
    #[serde(default)]
    pub rescheduled_at: Option<i64>,
    #[serde(default)]
    pub last_checked_at: Option<i64>,
    /// The check's `state` (`current`, `outdated`, …) or `missing`.
    #[serde(default)]
    pub last_state: Option<String>,
    /// The newest revision this record last queued; it is never queued twice.
    #[serde(default)]
    pub last_queued: Option<String>,
    #[serde(default)]
    pub last_queued_at: Option<i64>,
    /// Why the last queueing failed, if it did.
    #[serde(default)]
    pub last_error: Option<String>,
    /// The queue row of the update still downloading; cleared once it ends.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub pending_item: Option<String>,
    /// The archive's title and the revision's when that download was queued, for the record of how
    /// it ended (the old archive is gone by then).
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub pending_from: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub pending_newest: Option<Value>,
    /// What happened on recent runs, newest first, at most [`HISTORY_LEN`].
    #[serde(default)]
    pub history: Vec<HistoryItem>,
}

/// How many [`HistoryItem`]s an automatic update keeps.
pub const HISTORY_LEN: usize = 10;

/// One thing a run did: a check's answer, a queued download, or how that download ended.
#[derive(Debug, Clone, Serialize, Deserialize, PartialEq)]
pub struct HistoryItem {
    /// Unix seconds; for repeated identical checks, the latest.
    pub at: i64,
    /// `checked`, `missing`, `queued`, `queue_failed`, `done`, `failed` or `cancelled`.
    pub kind: String,
    /// The check's state, the queued revision's title, or why queueing failed.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub detail: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub error: Option<lanrurugi_core::queue_error::QueueError>,
    /// Identical checks in a row are one item; this counts them.
    #[serde(default = "one")]
    pub count: u32,
}

fn one() -> u32 {
    1
}

impl AutoUpdate {
    /// Takes what a run decided (its check, queued download and history) from `run`, keeping this
    /// record's schedule — which the user may have changed while the run was out checking sites.
    fn take_run_state(&mut self, run: &AutoUpdate) {
        self.last_checked_at = run.last_checked_at;
        self.last_state = run.last_state.clone();
        self.last_queued = run.last_queued.clone();
        self.last_queued_at = run.last_queued_at;
        self.last_error = run.last_error.clone();
        self.pending_item = run.pending_item.clone();
        self.pending_from = run.pending_from.clone();
        self.pending_newest = run.pending_newest.clone();
        self.history = run.history.clone();
    }

    /// Adds `kind` to the front of the history; a check repeating the one before only bumps it.
    fn push_history(
        &mut self,
        kind: &str,
        detail: Option<String>,
        error: Option<lanrurugi_core::queue_error::QueueError>,
    ) {
        let at = now();
        if let Some(top) = self.history.first_mut()
            && matches!(kind, "checked" | "missing")
            && top.kind == kind
            && top.detail == detail
        {
            top.at = at;
            top.count = top.count.saturating_add(1);
            return;
        }
        self.history.insert(
            0,
            HistoryItem {
                at,
                kind: kind.to_string(),
                detail,
                error,
                count: 1,
            },
        );
        self.history.truncate(HISTORY_LEN);
    }
}

#[derive(Debug, Deserialize)]
pub struct ScheduleBody {
    pub at: String,
    pub every_hours: u32,
}

pub fn router() -> Router<AppState> {
    Router::new().route("/auto-updates", get(list)).route(
        "/archives/{id}/auto-update",
        get(get_one).put(put_one).delete(delete_one),
    )
}

fn parse_at(at: &str) -> Option<Time> {
    Time::strptime("%H:%M", at).ok()
}

/// A local wall-clock time as an instant; a time skipped by a DST jump moves past the gap.
fn instant(tz: &TimeZone, date: Date, time: Time) -> Option<Timestamp> {
    lanrurugi_core::clock::instant_at(tz, date.to_datetime(time))
}

/// The first scheduled run strictly after `after`.
pub fn next_run(entry: &AutoUpdate, tz: &TimeZone, after: Timestamp) -> Option<Timestamp> {
    let at = parse_at(&entry.at)?;
    let every = entry.every_hours;
    let start = after
        .to_zoned_datetime(tz.clone())
        .date()
        .yesterday()
        .ok()?;
    let day = |n: i64| start.checked_add(Span::new().days(n)).ok();
    if every < 24 {
        let per_day = 24 / every;
        for n in 0..3 {
            let Some(date) = day(n) else {
                continue;
            };
            let mut runs: Vec<Timestamp> = (0..per_day)
                .filter_map(|i| {
                    let time = at.wrapping_add(SignedDuration::from_hours(i64::from(i * every)));
                    instant(tz, date, time)
                })
                .collect();
            runs.sort();
            if let Some(run) = runs.into_iter().find(|r| *r > after) {
                return Some(run);
            }
        }
        None
    } else {
        let days = i64::from(every / 24);
        let since = entry.since.parse::<Date>().ok()?;
        for offset in 0..=days + 2 {
            let Some(date) = day(offset) else {
                continue;
            };
            let elapsed = i64::from(date.since(since).ok()?.get_days());
            if elapsed.rem_euclid(days) != 0 {
                continue;
            }
            if let Some(run) = instant(tz, date, at).filter(|r| *r > after) {
                return Some(run);
            }
        }
        None
    }
}

async fn load_all(state: &AppState) -> Vec<AutoUpdate> {
    let Ok(mut conn) = state.redis.config.get().await else {
        return Vec::new();
    };
    let raw: std::collections::HashMap<String, String> =
        conn.hgetall(KEY).await.unwrap_or_default();
    raw.values()
        .filter_map(|v| serde_json::from_str(v).ok())
        .collect()
}

/// Every archive with an automatic update.
pub(crate) async fn archive_ids(state: &AppState) -> std::collections::HashSet<String> {
    load_all(state)
        .await
        .into_iter()
        .map(|entry| entry.archive_id)
        .collect()
}

async fn load(state: &AppState, id: &str) -> Option<AutoUpdate> {
    let mut conn = state.redis.config.get().await.ok()?;
    let raw: Option<String> = conn.hget(KEY, id).await.ok()?;
    serde_json::from_str(&raw?).ok()
}

/// Whether `item_id` is the download an auto-update queued and is waiting on.
pub(crate) async fn is_pending_item(state: &AppState, item_id: &str) -> bool {
    load_all(state)
        .await
        .iter()
        .any(|entry| entry.pending_item.as_deref() == Some(item_id))
}

/// Serializes every write to [`KEY`]. Only this process writes it, and a scheduled run spends
/// minutes on site checks between reading a record and storing its result: without the lock a
/// schedule changed or turned off in between was overwritten or brought back.
static WRITE_LOCK: tokio::sync::Mutex<()> = tokio::sync::Mutex::const_new(());

/// Re-reads `id` under [`WRITE_LOCK`], applies `change` and stores it. `None` (nothing written)
/// when the record no longer exists.
async fn update(
    state: &AppState,
    id: &str,
    change: impl FnOnce(&mut AutoUpdate),
) -> Option<AutoUpdate> {
    let _guard = WRITE_LOCK.lock().await;
    let mut entry = load(state, id).await?;
    change(&mut entry);
    save(state, &entry).await;
    Some(entry)
}

/// Stores a run's outcome on the current record, if it still exists.
async fn store_run(state: &AppState, run: &AutoUpdate) {
    update(state, &run.archive_id, |fresh| fresh.take_run_state(run)).await;
}

async fn save(state: &AppState, entry: &AutoUpdate) {
    let Ok(mut conn) = state.redis.config.get().await else {
        return;
    };
    if let Ok(raw) = serde_json::to_string(entry) {
        let result: Result<(), _> = conn.hset(KEY, &entry.archive_id, raw).await;
        if let Err(e) = result {
            tracing::warn!(archive = %entry.archive_id, error = %e, "could not save an automatic update");
        }
    }
}

async fn remove(state: &AppState, id: &str) {
    if let Ok(mut conn) = state.redis.config.get().await {
        let _: Result<(), _> = conn.hdel(KEY, id).await;
    }
}

/// A newer revision replaced `old`: its automatic update now belongs to `new`.
pub(crate) async fn carry(state: &AppState, old: &str, new: &str) {
    let _guard = WRITE_LOCK.lock().await;
    let Some(mut entry) = load(state, old).await else {
        return;
    };
    remove(state, old).await;
    entry.archive_id = new.to_string();
    entry.last_queued = None;
    entry.last_queued_at = None;
    entry.last_error = None;
    // Kept: the download that replaced `old` is what the next tick reports on.
    save(state, &entry).await;
}

fn now() -> i64 {
    lanrurugi_core::clock::now_secs()
}

/// What the next run counts from: the latest of the last check, the last schedule change and
/// creation.
fn counted_from(entry: &AutoUpdate) -> i64 {
    [entry.last_checked_at, entry.rescheduled_at]
        .into_iter()
        .flatten()
        .fold(entry.created_at, i64::max)
}

fn view(entry: &AutoUpdate, tz: &TimeZone, title: Option<String>) -> Value {
    let now = Timestamp::now();
    let after = Timestamp::from_second(counted_from(entry))
        .unwrap_or(now)
        .max(now.checked_sub(SignedDuration::from_mins(1)).unwrap_or(now));
    json!({
        "archive_id": entry.archive_id,
        "title": title,
        "at": entry.at,
        "every_hours": entry.every_hours,
        "next_run": next_run(entry, tz, after).map(|t| t.as_second()),
        "last_checked_at": entry.last_checked_at,
        "last_state": entry.last_state,
        "last_queued": entry.last_queued,
        "last_queued_at": entry.last_queued_at,
        "pending": entry.pending_item.is_some(),
        "history": entry.history,
        "last_error": entry.last_error,
    })
}

/// `GET /auto-updates` — every archive with an automatic update, with its title and next run.
async fn list(State(state): State<AppState>) -> Response {
    let tz = crate::settings::read_timezone(&state).await;
    let mut entries = load_all(&state).await;
    entries.sort_by_key(|e| e.created_at);
    let mut out = Vec::with_capacity(entries.len());
    for entry in &entries {
        let title = state
            .repos
            .archives
            .get(&lanrurugi_core::ids::ArchiveId(entry.archive_id.clone()))
            .await
            .ok()
            .flatten()
            .map(|a| a.title);
        out.push(view(entry, &tz, title));
    }
    ok("auto_updates", [("auto_updates", Value::Array(out))])
}

/// `GET /archives/{id}/auto-update` — its automatic update, or `null`.
async fn get_one(State(state): State<AppState>, Path(id): Path<String>) -> Response {
    let tz = crate::settings::read_timezone(&state).await;
    let entry = load(&state, &id).await.map(|e| view(&e, &tz, None));
    ok(
        "auto_update",
        [("auto_update", entry.unwrap_or(Value::Null))],
    )
}

/// `PUT /archives/{id}/auto-update` — turn it on, or change when it runs.
async fn put_one(
    State(state): State<AppState>,
    Path(id): Path<String>,
    auth: Option<axum::extract::Extension<AuthContext>>,
    Json(body): Json<ScheduleBody>,
) -> Response {
    if parse_at(&body.at).is_none() {
        return error(
            StatusCode::BAD_REQUEST,
            "auto_update",
            "`at` must be HH:MM.",
        );
    }
    if !INTERVALS.contains(&body.every_hours) {
        return error(
            StatusCode::BAD_REQUEST,
            "auto_update",
            format!("`every_hours` must be one of {INTERVALS:?}."),
        );
    }
    let archive_id = lanrurugi_core::ids::ArchiveId(id.clone());
    let Ok(Some(archive)) = state.repos.archives.get(&archive_id).await else {
        return error(StatusCode::NOT_FOUND, "auto_update", "No such archive.");
    };
    let tz = crate::settings::read_timezone(&state).await;
    let today = Timestamp::now().to_zoned_datetime(tz.clone()).date();
    let guard = WRITE_LOCK.lock().await;
    let previous = load(&state, &id).await;
    let before = previous
        .as_ref()
        .map(|e| json!({ "at": e.at, "every_hours": e.every_hours }));
    let entry = match previous {
        Some(mut entry) => {
            entry.at = body.at;
            entry.every_hours = body.every_hours;
            entry.since = today.to_string();
            // Counted from now, so the edit does not make a run due at once. The last check and its
            // result stay as they were.
            entry.rescheduled_at = Some(now());
            entry
        }
        None => AutoUpdate {
            archive_id: id,
            at: body.at,
            every_hours: body.every_hours,
            since: today.to_string(),
            created_at: now(),
            rescheduled_at: None,
            last_checked_at: None,
            last_state: None,
            last_queued: None,
            last_queued_at: None,
            last_error: None,
            pending_item: None,
            pending_from: None,
            pending_newest: None,
            history: Vec::new(),
        },
    };
    save(&state, &entry).await;
    drop(guard);
    crate::activity::record_manual(
        &state,
        auth.as_ref().map(|e| &e.0),
        action_types::AUTO_UPDATE_SET,
        archive_target(&entry.archive_id, Some(archive.title)),
        Outcome::Success,
        before,
        Some(json!({ "at": entry.at, "every_hours": entry.every_hours })),
    )
    .await;
    ok("auto_update", [("auto_update", view(&entry, &tz, None))])
}

/// `DELETE /archives/{id}/auto-update` — turn it off.
async fn delete_one(
    State(state): State<AppState>,
    Path(id): Path<String>,
    auth: Option<axum::extract::Extension<AuthContext>>,
) -> Response {
    let previous = {
        let _guard = WRITE_LOCK.lock().await;
        let Some(previous) = load(&state, &id).await else {
            return ok("auto_update", []);
        };
        remove(&state, &id).await;
        previous
    };
    let title = state
        .repos
        .archives
        .get(&lanrurugi_core::ids::ArchiveId(id.clone()))
        .await
        .ok()
        .flatten()
        .map(|a| a.title);
    crate::activity::record_manual(
        &state,
        auth.as_ref().map(|e| &e.0),
        action_types::AUTO_UPDATE_OFF,
        archive_target(&id, title),
        Outcome::Success,
        Some(json!({ "at": previous.at, "every_hours": previous.every_hours })),
        None,
    )
    .await;
    ok("auto_update", [])
}

fn archive_target(id: &str, title: Option<String>) -> ActivityTarget {
    ActivityTarget {
        id: Some(id.to_string()),
        label: title,
        kind: Some("archive".to_string()),
    }
}

/// Runs due automatic updates once a minute, for the life of the server.
pub async fn scheduler_loop(state: AppState) {
    let mut interval = tokio::time::interval(TICK);
    interval.set_missed_tick_behavior(tokio::time::MissedTickBehavior::Skip);
    loop {
        interval.tick().await;
        settle_pending(&state).await;
        run_due(&state).await;
    }
}

/// Reports how each queued update ended, once its queue row reaches a final state.
async fn settle_pending(state: &AppState) {
    use lanrurugi_storage::download_queue::DownloadQueueState;
    for mut entry in load_all(state).await {
        let Some(item_id) = entry.pending_item.clone() else {
            continue;
        };
        // A failed read is retried next tick.
        let Ok(item) = state.download_queue.get(&item_id).await else {
            continue;
        };
        let Some(item) = item else {
            // The row was removed before it ended: nothing to report.
            entry.pending_item = None;
            store_run(state, &entry).await;
            continue;
        };
        let result = match item.state {
            DownloadQueueState::Done => "done",
            DownloadQueueState::Error => "failed",
            DownloadQueueState::Cancelled => "cancelled",
            _ => continue,
        };
        let from = entry.pending_from.take();
        let newest = entry.pending_newest.take();
        entry.pending_item = None;
        entry.push_history(
            result,
            None,
            item.error.clone().filter(|_| result == "failed"),
        );
        store_run(state, &entry).await;

        let archive_id = item
            .archive_ids
            .as_ref()
            .and_then(|ids| ids.first().cloned())
            .filter(|_| result == "done")
            .unwrap_or_else(|| entry.archive_id.clone());
        let title = state
            .repos
            .archives
            .get(&lanrurugi_core::ids::ArchiveId(archive_id.clone()))
            .await
            .ok()
            .flatten()
            .map(|a| a.title);
        let outcome = match result {
            "done" => Outcome::Success,
            "cancelled" => Outcome::Failure {
                reason: "cancelled".to_string(),
            },
            _ => Outcome::Failure {
                reason: item
                    .error
                    .as_ref()
                    .and_then(|e| serde_json::to_value(e).ok())
                    .and_then(|v| v["kind"].as_str().map(str::to_string))
                    .unwrap_or_else(|| "error".to_string()),
            },
        };
        crate::activity::record_automatic(
            state,
            "auto_update",
            action_types::AUTO_UPDATE_FINISH,
            ActivityTarget {
                id: Some(archive_id),
                label: Some(
                    title
                        .or(item.title.clone())
                        .unwrap_or_else(|| item.url.clone()),
                ),
                kind: Some("archive".to_string()),
            },
            outcome,
            Some(json!({
                "auto_update": entry.archive_id,
                "from_title": from,
                "newest": newest,
                "schedule": { "at": entry.at, "every_hours": entry.every_hours },
                "queue_item_id": item.id,
                "url": item.url,
                "plugin_namespace": item.plugin_namespace,
                "started_at": item.started_at,
                "finished_at": item.finished_at,
                "archive_ids": item.archive_ids,
                "error": item.error,
            })),
            None,
        )
        .await;
    }
}

async fn run_due(state: &AppState) {
    let entries = load_all(state).await;
    if entries.is_empty() {
        return;
    }
    let tz = crate::settings::read_timezone(state).await;
    let now_at = Timestamp::now();
    let mut due: Vec<AutoUpdate> = Vec::new();
    for entry in entries {
        let after = Timestamp::from_second(counted_from(&entry)).unwrap_or(now_at);
        if next_run(&entry, &tz, after).is_some_and(|run| run <= now_at) {
            due.push(entry);
        }
    }
    if due.is_empty() {
        return;
    }

    let mut live: Vec<AutoUpdate> = Vec::new();
    for mut entry in due {
        let archive_id = lanrurugi_core::ids::ArchiveId(entry.archive_id.clone());
        if matches!(state.repos.archives.get(&archive_id).await, Ok(Some(_))) {
            live.push(entry);
            continue;
        }
        // In the recycle bin it may come back; gone for good, so is its schedule.
        let recycled =
            lanrurugi_storage::recycle::RecycleRepository::new(state.redis.archive.clone())
                .contains(&archive_id)
                .await
                .unwrap_or(true);
        if recycled {
            entry.last_checked_at = Some(now());
            entry.last_state = Some("missing".into());
            entry.push_history("missing", None, None);
            store_run(state, &entry).await;
        } else {
            let _guard = WRITE_LOCK.lock().await;
            remove(state, &entry.archive_id).await;
        }
    }

    let ids: Vec<String> = live.iter().map(|e| e.archive_id.clone()).collect();
    let mut answers = serde_json::Map::new();
    for chunk in ids.chunks(100) {
        answers.extend(crate::revision_check::check(state, chunk).await);
    }
    for mut entry in live {
        entry.last_checked_at = Some(now());
        let answer = answers.get(&entry.archive_id);
        entry.last_state = Some(
            answer
                .and_then(|a| a["state"].as_str())
                .unwrap_or("unknown")
                .to_string(),
        );
        // A queued download is its own history item; the check that found it is implied.
        let queued = match answer.filter(|a| a["state"] == "outdated") {
            Some(answer) => queue_newest(state, &mut entry, answer).await,
            None => false,
        };
        if !queued {
            entry.push_history("checked", entry.last_state.clone(), None);
        }
        store_run(state, &entry).await;
    }
}

/// Queues and starts the newest revision `answer` names, once per revision. Whether it tried.
async fn queue_newest(state: &AppState, entry: &mut AutoUpdate, answer: &Value) -> bool {
    let (Some(source), Some(url), Some(plugin)) = (
        answer["newest"]["source"].as_str(),
        answer["newest"]["url"].as_str(),
        answer["plugin"].as_str(),
    ) else {
        return false;
    };
    if entry.last_queued.as_deref() == Some(source) {
        return false;
    }
    let overwrite_on_duplicate =
        crate::plugins::resolve_queue_overwrite_on_duplicate(state, plugin).await;
    let queued = state
        .download_queue
        .add(lanrurugi_storage::download_queue::NewQueueItem {
            origin: lanrurugi_storage::download_queue::QueueItemOrigin::Download,
            subscription_id: None,
            url: url.to_string(),
            plugin_namespace: plugin.to_string(),
            file_size: None,
            category: None,
            metadata_tags: Vec::new(),
            auto_fetch_metadata: true,
            overwrite_on_duplicate,
            state: lanrurugi_storage::download_queue::DownloadQueueState::Queued,
        })
        .await;
    let started = match queued {
        Ok(item) => crate::download_queue::start_item_from_subscription(state, &item.id)
            .await
            .map(|job| (item.id, job)),
        Err(e) => Err(e.to_string()),
    };
    // Recorded either way: a failed start is not retried, so the revision is not queued again
    // every run, and the reason is kept for the settings list.
    entry.last_queued = Some(source.to_string());
    entry.last_queued_at = Some(now());
    entry.last_error = started.as_ref().err().cloned();
    entry.pending_item = started.as_ref().ok().map(|(item, _)| item.clone());
    let newest = json!({
        "title": answer["newest"]["title"],
        "posted_at": answer["newest"]["posted_at"],
        "source": source,
    });
    let title = state
        .repos
        .archives
        .get(&lanrurugi_core::ids::ArchiveId(entry.archive_id.clone()))
        .await
        .ok()
        .flatten()
        .map(|a| a.title);
    if started.is_ok() {
        entry.pending_from = title.clone();
        entry.pending_newest = Some(newest.clone());
    }
    match &started {
        Ok(_) => {
            let revision = answer["newest"]["title"]
                .as_str()
                .unwrap_or(source)
                .to_string();
            entry.push_history("queued", Some(revision), None);
        }
        Err(reason) => entry.push_history("queue_failed", Some(reason.clone()), None),
    }
    crate::activity::record_automatic(
        state,
        "auto_update",
        action_types::AUTO_UPDATE_START,
        ActivityTarget {
            id: Some(entry.archive_id.clone()),
            label: Some(title.clone().unwrap_or_else(|| url.to_string())),
            kind: Some("archive".to_string()),
        },
        match &started {
            Ok(_) => Outcome::Success,
            Err(reason) => Outcome::Failure {
                reason: reason.clone(),
            },
        },
        Some(json!({
            "auto_update": entry.archive_id,
            "from_title": title,
            "newest": newest,
            "schedule": { "at": entry.at, "every_hours": entry.every_hours },
            "checked_at": entry.last_checked_at,
            "plugin_namespace": plugin,
            "url": url,
            "queue_item_id": started.as_ref().ok().map(|(item, _)| item),
            "job_id": started.as_ref().ok().map(|(_, job)| job),
        })),
        None,
    )
    .await;
    true
}

#[cfg(test)]
mod tests {
    use super::*;

    fn entry(at: &str, every_hours: u32, since: &str) -> AutoUpdate {
        AutoUpdate {
            archive_id: "a".into(),
            at: at.into(),
            every_hours,
            since: since.into(),
            created_at: 0,
            rescheduled_at: None,
            last_checked_at: None,
            last_state: None,
            last_queued: None,
            last_queued_at: None,
            last_error: None,
            pending_item: None,
            pending_from: None,
            pending_newest: None,
            history: Vec::new(),
        }
    }

    fn utc(s: &str) -> Timestamp {
        s.parse().unwrap()
    }

    #[test]
    fn a_runs_outcome_keeps_a_schedule_changed_during_the_run() {
        let mut run = entry("03:00", 24, "2026-12-01");
        run.last_checked_at = Some(100);
        run.last_state = Some("outdated".into());
        run.pending_item = Some("item".into());
        run.push_history("queued", Some("v2".into()), None);

        let mut fresh = entry("05:30", 6, "2026-12-10");
        fresh.rescheduled_at = Some(90);
        fresh.take_run_state(&run);

        assert_eq!((fresh.at.as_str(), fresh.every_hours), ("05:30", 6));
        assert_eq!(fresh.since, "2026-12-10");
        assert_eq!(fresh.rescheduled_at, Some(90));
        assert_eq!(fresh.last_checked_at, Some(100));
        assert_eq!(fresh.pending_item.as_deref(), Some("item"));
        assert_eq!(fresh.history, run.history);
    }

    #[test]
    fn a_daily_run_is_midnight_in_the_settings_timezone() {
        let tz = lanrurugi_core::clock::time_zone("Asia/Tokyo");
        let e = entry("00:00", 24, "2026-12-01");
        // 2026-12-05 20:00 UTC is 12-06 05:00 in Tokyo: next midnight there is 12-07 00:00 JST.
        assert_eq!(
            next_run(&e, &tz, utc("2026-12-05T20:00:00Z")),
            Some(utc("2026-12-06T15:00:00Z"))
        );
        // Exactly at a run, the next one is a day later.
        assert_eq!(
            next_run(&e, &tz, utc("2026-12-06T15:00:00Z")),
            Some(utc("2026-12-07T15:00:00Z"))
        );
    }

    #[test]
    fn shorter_intervals_repeat_within_the_day() {
        let tz = TimeZone::UTC;
        let e = entry("03:00", 6, "2026-12-01");
        assert_eq!(
            next_run(&e, &tz, utc("2026-12-05T10:00:00Z")),
            Some(utc("2026-12-05T15:00:00Z"))
        );
        assert_eq!(
            next_run(&e, &tz, utc("2026-12-05T22:00:00Z")),
            Some(utc("2026-12-06T03:00:00Z"))
        );
    }

    #[test]
    fn multi_day_intervals_count_from_the_day_they_were_set() {
        let tz = TimeZone::UTC;
        let e = entry("00:00", 72, "2026-12-01");
        // Runs on 12-01, 12-04, 12-07 …
        assert_eq!(
            next_run(&e, &tz, utc("2026-12-02T00:00:00Z")),
            Some(utc("2026-12-04T00:00:00Z"))
        );
        assert_eq!(
            next_run(&e, &tz, utc("2026-12-04T00:00:00Z")),
            Some(utc("2026-12-07T00:00:00Z"))
        );
    }

    #[test]
    fn a_daily_run_keeps_its_clock_time_across_a_dst_change() {
        let tz = lanrurugi_core::clock::time_zone("Europe/Berlin");
        let e = entry("00:00", 24, "2026-10-20");
        // Berlin leaves summer time on 2026-10-25: midnight is 22:00 UTC before, 23:00 UTC after.
        assert_eq!(
            next_run(&e, &tz, utc("2026-10-23T12:00:00Z")),
            Some(utc("2026-10-23T22:00:00Z"))
        );
        assert_eq!(
            next_run(&e, &tz, utc("2026-10-25T12:00:00Z")),
            Some(utc("2026-10-25T23:00:00Z"))
        );
    }

    #[test]
    fn a_malformed_time_has_no_run() {
        assert_eq!(
            next_run(
                &entry("25:00", 24, "2026-12-01"),
                &TimeZone::UTC,
                Timestamp::now()
            ),
            None
        );
    }

    #[test]
    fn a_schedule_change_moves_the_next_run_without_faking_a_check() {
        let mut e = entry("00:00", 24, "2026-12-01");
        e.created_at = 100;
        assert_eq!(counted_from(&e), 100);
        e.last_checked_at = Some(500);
        e.rescheduled_at = Some(300);
        assert_eq!(counted_from(&e), 500);
        e.rescheduled_at = Some(900);
        assert_eq!(counted_from(&e), 900);
        assert_eq!(e.last_checked_at, Some(500));
    }

    #[test]
    fn the_history_folds_repeated_checks_and_keeps_the_newest_ten() {
        let mut e = entry("00:00", 24, "2026-01-01");
        e.push_history("checked", Some("current".into()), None);
        e.push_history("checked", Some("current".into()), None);
        assert_eq!(e.history.len(), 1);
        assert_eq!(e.history[0].count, 2);
        e.push_history("queued", Some("v2".into()), None);
        e.push_history("done", None, None);
        e.push_history("done", None, None);
        assert_eq!(e.history.len(), 4, "only checks fold");
        for _ in 0..20 {
            e.push_history("queued", None, None);
        }
        assert_eq!(e.history.len(), HISTORY_LEN);
        assert_eq!(e.history[0].kind, "queued");
    }
}
