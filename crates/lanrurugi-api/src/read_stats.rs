//! Reading statistics (035): the write-only event endpoint every reader can call, and the
//! administrator's reads — one archive, one tankoubon, many at once, related archives, export.

use std::collections::{BTreeMap, HashMap, HashSet};

use axum::extract::{Path, Query, State};
use axum::http::StatusCode;
use axum::response::{IntoResponse, Response};
use axum::routing::{delete, get, post};
use axum::{Extension, Router};
use lanrurugi_core::entities::Archive;
use lanrurugi_core::ids::{ArchiveId, TankId};
use lanrurugi_search::engine::{search, SearchParams};
use lanrurugi_storage::read_stats::{Increment, ReadStatsRepository, Totals, Window};
use serde::Deserialize;
use serde_json::{json, Value};

use crate::auth_context::{AuthContext, AuthMethod};
use crate::common::{error, not_found};
use crate::AppState;

mod export;

/// Events one request may carry; a reader sends a few at a time.
const MAX_EVENTS: usize = 32;
/// One page's dwell is capped, so a reader left open overnight does not dominate.
const MAX_DWELL_MS: u64 = 10 * 60 * 1000;
/// Ids one batch read or export may name.
const MAX_BATCH: usize = 2000;
/// Archives listed per related group.
const RELATED_LIMIT: usize = 12;

pub fn repo(state: &AppState) -> ReadStatsRepository {
    ReadStatsRepository::new(state.redis.config.clone())
}

pub fn router() -> Router<AppState> {
    Router::new()
        .route("/archives/{id}/read-events", post(read_events))
        .route("/archives/{id}/stats", get(archive_stats))
        .route("/tankoubons/{id}/stats", get(tankoubon_stats))
        .route("/archives/{id}/related", get(related))
        .route("/stats/archives", post(batch_stats))
        .route("/stats/export", post(export::export))
        .route("/stats/guests", delete(clear_guests))
}

#[derive(Deserialize)]
struct EventsBody {
    #[serde(default)]
    visitor: Option<String>,
    events: Vec<Event>,
}

#[derive(Deserialize)]
#[serde(tag = "kind", rename_all = "snake_case")]
enum Event {
    Open,
    Page { page: u32 },
    Dwell { page: u32, ms: u64 },
}

/// A guest's self-made id: 16 lowercase letters or digits.
fn valid_visitor(id: &str) -> bool {
    id.len() == 16
        && id
            .bytes()
            .all(|b| b.is_ascii_lowercase() || b.is_ascii_digit())
}

/// Who an event is recorded under, and whether it is a guest. `None`: not recorded.
fn actor_for(auth: Option<&AuthContext>, visitor: Option<&str>) -> Option<(String, bool)> {
    match &auth?.method {
        AuthMethod::Session => Some((
            format!(
                "s:{}",
                auth?.session_family_id.as_deref().unwrap_or("unknown")
            ),
            false,
        )),
        AuthMethod::Token { id, .. } => Some((format!("t:{id}"), false)),
        AuthMethod::GuestVisitor => visitor
            .filter(|v| valid_visitor(v))
            .map(|v| (format!("g:{v}"), true)),
        AuthMethod::Anonymous => None,
    }
}

/// Folds events into one increment; pages outside `1..=pagecount` are dropped.
fn increment(events: &[Event], pagecount: u32) -> Increment {
    let in_range = |page: u32| page >= 1 && (pagecount == 0 || page <= pagecount);
    let mut pages: BTreeMap<u32, u64> = BTreeMap::new();
    let mut dwell: BTreeMap<u32, u64> = BTreeMap::new();
    let mut opens = 0;
    for event in events.iter().take(MAX_EVENTS) {
        match *event {
            Event::Open => opens += 1,
            Event::Page { page } if in_range(page) => *pages.entry(page).or_default() += 1,
            Event::Dwell { page, ms } if in_range(page) && ms > 0 => {
                *dwell.entry(page).or_default() += ms.min(MAX_DWELL_MS)
            }
            _ => {}
        }
    }
    Increment {
        opens,
        pages: pages.into_iter().collect(),
        dwell: dwell.into_iter().collect(),
    }
}

/// `POST /archives/{id}/read-events` — counts only; never touches progress or the global counters.
async fn read_events(
    State(state): State<AppState>,
    Path(id): Path<ArchiveId>,
    auth: Option<Extension<AuthContext>>,
    axum::Json(body): axum::Json<EventsBody>,
) -> Response {
    let auth = auth.map(|Extension(a)| a);
    if crate::archives::guest_scope_denies(&state, auth.as_ref(), &id).await {
        return not_found("read_events", format!("{id} doesn't exist"));
    }
    let Some((actor, is_guest)) = actor_for(auth.as_ref(), body.visitor.as_deref()) else {
        return StatusCode::NO_CONTENT.into_response();
    };
    if is_guest && !crate::settings::read_guest_read_stats(&state).await {
        return StatusCode::NO_CONTENT.into_response();
    }
    let archive = match state.repos.archives.get(&id).await {
        Ok(Some(a)) => a,
        Ok(None) => return not_found("read_events", format!("{id} doesn't exist")),
        Err(e) => {
            return error(
                StatusCode::INTERNAL_SERVER_ERROR,
                "read_events",
                e.to_string(),
            )
        }
    };
    let inc = increment(&body.events, archive.pagecount);
    if inc.is_empty() {
        return StatusCode::NO_CONTENT.into_response();
    }
    let date = today(&state).await;
    let repo = repo(&state);
    match repo
        .record(id.as_str(), &date, &actor, is_guest, &inc)
        .await
    {
        Ok(_) => {
            // Kept so the row still has a name after the token is revoked or the device signs out.
            if !is_guest {
                let name = Identities::new(&state).describe(&actor).await["label"]
                    .as_str()
                    .map(str::to_string);
                if let Some(name) = name {
                    let _ = repo.remember_name(id.as_str(), &actor, &name).await;
                }
            }
            StatusCode::NO_CONTENT.into_response()
        }
        Err(e) => error(
            StatusCode::INTERNAL_SERVER_ERROR,
            "read_events",
            e.to_string(),
        ),
    }
}

async fn today(state: &AppState) -> String {
    let tz = crate::settings::read_timezone(state).await;
    jiff::Timestamp::now()
        .to_zoned_datetime(tz)
        .strftime("%Y-%m-%d")
        .to_string()
}

#[derive(Deserialize, Default)]
struct WindowQuery {
    #[serde(default)]
    window: Option<String>,
}

/// `7d`, `30d` (the default) or `all`.
fn window_days(window: Option<&str>) -> (String, Option<i64>) {
    match window {
        Some("7d") => ("7d".into(), Some(7)),
        Some("all") => ("all".into(), None),
        _ => ("30d".into(), Some(30)),
    }
}

/// The dates (`YYYY-MM-DD`, configured timezone) of the last `days` days, today included.
fn dates_back(today: jiff::civil::Date, days: i64) -> Vec<String> {
    (0..days)
        .filter_map(|n| today.checked_sub(jiff::Span::new().days(n)).ok())
        .map(|d| d.to_string())
        .collect()
}

async fn resolve_window(state: &AppState, window: Option<&str>) -> (String, Window) {
    let (name, days) = window_days(window);
    let window = match days {
        None => Window::All,
        Some(days) => {
            let tz = crate::settings::read_timezone(state).await;
            Window::Days(dates_back(
                jiff::Timestamp::now().to_zoned_datetime(tz).date(),
                days,
            ))
        }
    };
    (name, window)
}

/// Display data for actor keys, looked up once per request.
struct Identities<'a> {
    state: &'a AppState,
    cache: HashMap<String, Value>,
}

impl<'a> Identities<'a> {
    fn new(state: &'a AppState) -> Self {
        Self {
            state,
            cache: HashMap::new(),
        }
    }

    /// `{key, kind, label, status}` for one actor key.
    async fn describe(&mut self, key: &str) -> Value {
        if let Some(found) = self.cache.get(key) {
            return found.clone();
        }
        let (kind, label, status) = if key == lanrurugi_storage::read_stats::OTHER_GUESTS {
            ("guest_other", None, "active")
        } else if let Some(family) = key.strip_prefix("s:") {
            match self
                .state
                .refresh_tokens
                .get_family_meta(family)
                .await
                .ok()
                .flatten()
            {
                Some(meta) => {
                    let label = meta.custom_name.clone().or_else(|| {
                        meta.device_info
                            .as_ref()
                            .and_then(|d| d.user_agent.as_ref())
                            .map(|ua| format!("{} / {}", ua.browser, ua.os))
                    });
                    ("session", label, "active")
                }
                None => ("session", None, "gone"),
            }
        } else if let Some(token) = key.strip_prefix("t:") {
            match self.state.api_tokens.get(token).await.ok().flatten() {
                Some(record) => ("token", Some(record.name), "active"),
                None => ("token", None, "revoked"),
            }
        } else {
            (
                "guest",
                key.strip_prefix("g:")
                    .map(|v| v[..8.min(v.len())].to_string()),
                "active",
            )
        };
        let value = json!({ "key": key, "kind": kind, "label": label, "status": status });
        self.cache.insert(key.to_string(), value.clone());
        value
    }

    async fn list(&mut self, totals: &Totals) -> Vec<Value> {
        let keys: HashSet<&String> = totals
            .opens
            .keys()
            .chain(totals.actor_dwell.keys())
            .collect();
        let mut rows = Vec::with_capacity(keys.len());
        for key in keys {
            let mut row = self.describe(key).await;
            if row["label"].is_null()
                && let Some(name) = totals.names.get(key.as_str())
            {
                row["label"] = json!(name);
            }
            row["views"] = json!(totals.opens.get(key).copied().unwrap_or(0));
            row["dwell_ms"] = json!(totals.actor_dwell.get(key).copied().unwrap_or(0));
            rows.push(row);
        }
        rows.sort_by(|a, b| {
            b["views"]
                .as_u64()
                .cmp(&a["views"].as_u64())
                .then(b["dwell_ms"].as_u64().cmp(&a["dwell_ms"].as_u64()))
        });
        rows
    }
}

fn page_rows(totals: &Totals) -> Vec<Value> {
    let pages: std::collections::BTreeSet<u32> = totals
        .page_views
        .keys()
        .chain(totals.page_dwell.keys())
        .copied()
        .collect();
    pages
        .into_iter()
        .map(|page| {
            json!({
                "page": page,
                "views": totals.page_views.get(&page).copied().unwrap_or(0),
                "dwell_ms": totals.page_dwell.get(&page).copied().unwrap_or(0),
            })
        })
        .collect()
}

/// `totals` with every page moved by `offset`: a member's pages as the tankoubon numbers them.
fn shifted(totals: &Totals, offset: u32) -> Totals {
    Totals {
        opens: totals.opens.clone(),
        actor_dwell: totals.actor_dwell.clone(),
        page_views: totals
            .page_views
            .iter()
            .map(|(p, n)| (p + offset, *n))
            .collect(),
        page_dwell: totals
            .page_dwell
            .iter()
            .map(|(p, n)| (p + offset, *n))
            .collect(),
        names: totals.names.clone(),
    }
}

/// Sums by actor kind: `session`, `token`, `guest`.
fn by_kind(totals: &Totals) -> Value {
    let mut sums: BTreeMap<&str, u64> = BTreeMap::new();
    for (actor, n) in &totals.opens {
        let kind = match actor.as_bytes().first() {
            Some(b's') => "session",
            Some(b't') => "token",
            _ => "guest",
        };
        *sums.entry(kind).or_default() += n;
    }
    json!(sums)
}

/// `namespace:<unix seconds>` out of an archive's tags.
fn tag_seconds(archive: &Archive, namespace: &str) -> Option<u64> {
    let prefix = format!("{namespace}:");
    archive
        .tags
        .iter()
        .find_map(|t| t.tag.trim().strip_prefix(&prefix)?.trim().parse().ok())
}

/// The file's own facts: format, size, times, and what is inside it. Reads the file's metadata and
/// its entry list (a zip's central directory, nothing decompressed); either may be unavailable.
async fn archive_info(archive: &Archive) -> Value {
    let path = std::path::PathBuf::from(&archive.file);
    let (meta, entries, images) = lanrurugi_core::concurrency::run_blocking(move || {
        let meta = std::fs::metadata(&path).ok();
        let entries = lanrurugi_scanner::archive_format::list_all_entries(&path).ok();
        let images = lanrurugi_scanner::archive_format::page_directory(&path).ok();
        (meta, entries, images)
    })
    .await
    .unwrap_or((None, None, None));
    let image_types = images.as_deref().map(image_types);
    let image_bytes: Option<u64> = images
        .as_deref()
        .and_then(|list| list.iter().map(|e| e.size).sum());
    let secs = |t: std::io::Result<std::time::SystemTime>| {
        t.ok()
            .and_then(|t| t.duration_since(std::time::UNIX_EPOCH).ok())
            .map(|d| d.as_secs())
    };
    let (files, pages, folders) = match &entries {
        Some(list) => (
            Some(list.iter().filter(|e| e.is_regular_file).count()),
            Some(list.iter().filter(|e| e.is_page).count()),
            Some(list.iter().filter(|e| !e.is_regular_file).count()),
        ),
        None => (None, None, None),
    };
    json!({
        "format": archive.extension(),
        "file_size": meta.as_ref().map(|m| m.len()).unwrap_or(archive.arcsize),
        "file_created": meta.as_ref().and_then(|m| secs(m.created())),
        "file_modified": meta.as_ref().and_then(|m| secs(m.modified())),
        "date_added": archive.date_added(),
        "published": tag_seconds(archive, "timestamp"),
        "replaced_at": archive.replaced_at,
        "last_read": (archive.lastreadtime > 0).then_some(archive.lastreadtime),
        "entries": files,
        "image_entries": pages,
        "other_entries": files.zip(pages).map(|(f, p)| f - p),
        "folders": folders,
        "image_bytes": image_bytes,
        "image_types": image_types,
    })
}

/// Every type [`image_type`] names.
const IMAGE_MIMES: &[&str] = &[
    "image/jpeg",
    "image/png",
    "image/webp",
    "image/avif",
    "image/gif",
    "image/jxl",
    "image/heic",
    "image/bmp",
    "image/tiff",
];

/// The image type an entry name stands for, by its extension.
fn image_type(name: &str) -> &'static str {
    let ext = name
        .rsplit('.')
        .next()
        .unwrap_or_default()
        .to_ascii_lowercase();
    match ext.as_str() {
        "jpg" | "jpeg" | "jpe" | "jfif" => "image/jpeg",
        "png" => "image/png",
        "webp" => "image/webp",
        "avif" => "image/avif",
        "gif" => "image/gif",
        "jxl" => "image/jxl",
        "heic" | "heif" => "image/heic",
        "bmp" => "image/bmp",
        "tif" | "tiff" => "image/tiff",
        _ => "other",
    }
}

/// `[{ mime, count, bytes }]` over the pages, most common first; `bytes` is null when the format
/// does not record sizes.
fn image_types(pages: &[lanrurugi_scanner::archive_format::DirectoryEntry]) -> Value {
    let mut by_type: BTreeMap<&str, (u64, Option<u64>)> = BTreeMap::new();
    for page in pages {
        let entry = by_type
            .entry(image_type(&page.name))
            .or_insert((0, Some(0)));
        entry.0 += 1;
        entry.1 = entry.1.zip(page.size).map(|(a, b)| a + b);
    }
    type_rows(by_type)
}

fn type_rows(by_type: BTreeMap<&str, (u64, Option<u64>)>) -> Value {
    let mut rows: Vec<_> = by_type.into_iter().collect();
    rows.sort_by(|a, b| b.1 .0.cmp(&a.1 .0).then(a.0.cmp(b.0)));
    json!(rows
        .into_iter()
        .map(|(mime, (count, bytes))| json!({ "mime": mime, "count": count, "bytes": bytes }))
        .collect::<Vec<_>>())
}

/// Several archives' type breakdowns, added up.
fn merge_image_types(infos: &[Value]) -> Value {
    let mut by_type: BTreeMap<&str, (u64, Option<u64>)> = BTreeMap::new();
    for row in infos
        .iter()
        .filter_map(|i| i["image_types"].as_array())
        .flatten()
    {
        let Some(mime) = row["mime"].as_str() else {
            continue;
        };
        let mime = IMAGE_MIMES
            .iter()
            .find(|m| **m == mime)
            .copied()
            .unwrap_or("other");
        let entry = by_type.entry(mime).or_insert((0, Some(0)));
        entry.0 += row["count"].as_u64().unwrap_or(0);
        entry.1 = entry.1.zip(row["bytes"].as_u64()).map(|(a, b)| a + b);
    }
    type_rows(by_type)
}

/// Average and most common page size, over the pages whose size is known. `measure` reads the
/// sizes not yet known (cached for next time); without it only known sizes count.
async fn page_size_summary(state: &AppState, archive: &Archive, measure: bool) -> Value {
    let id = archive.id.as_str();
    let blake3 = archive.blake3.as_deref();
    let sizes = if measure {
        crate::page_dimensions::first_pages(state, id, &archive.file, blake3, usize::MAX).await
    } else {
        crate::page_dimensions::known_pages(state, id, &archive.file, blake3).await
    };
    let sizes: Vec<(u32, u32)> = sizes.unwrap_or_default().into_iter().flatten().collect();
    size_summary(&sizes, archive.pagecount)
}

fn size_summary(sizes: &[(u32, u32)], pages: u32) -> Value {
    if sizes.is_empty() {
        return json!({ "measured": 0, "pages": pages });
    }
    let n = sizes.len() as u64;
    let width: u64 = sizes.iter().map(|(w, _)| u64::from(*w)).sum();
    let height: u64 = sizes.iter().map(|(_, h)| u64::from(*h)).sum();
    let mut counts: HashMap<(u32, u32), u64> = HashMap::new();
    for size in sizes {
        *counts.entry(*size).or_default() += 1;
    }
    let ((cw, ch), common) = counts
        .into_iter()
        .max_by(|a, b| a.1.cmp(&b.1).then(b.0.cmp(&a.0)))
        .unwrap_or(((0, 0), 0));
    json!({
        "measured": n, "pages": pages,
        "avg_width": width / n, "avg_height": height / n,
        "width_sum": width, "height_sum": height,
        "common_width": cw, "common_height": ch, "common_count": common,
    })
}

/// Members' page sizes together: averages weighted by pages measured, the most common size the
/// one most pages share within a single member.
fn merge_page_sizes(members: &[Value]) -> Value {
    let dims: Vec<&Value> = members.iter().map(|m| &m["dimensions"]).collect();
    let get = |d: &Value, f: &str| d[f].as_u64().unwrap_or(0);
    let measured: u64 = dims.iter().map(|d| get(d, "measured")).sum();
    let pages: u64 = dims.iter().map(|d| get(d, "pages")).sum();
    if measured == 0 {
        return json!({ "measured": 0, "pages": pages });
    }
    let width: u64 = dims.iter().map(|d| get(d, "width_sum")).sum();
    let height: u64 = dims.iter().map(|d| get(d, "height_sum")).sum();
    let common = dims.iter().max_by_key(|d| get(d, "common_count")).copied();
    json!({
        "measured": measured, "pages": pages,
        "avg_width": width / measured, "avg_height": height / measured,
        "width_sum": width, "height_sum": height,
        "common_width": common.map(|d| get(d, "common_width")),
        "common_height": common.map(|d| get(d, "common_height")),
        "common_count": common.map(|d| get(d, "common_count")),
    })
}

/// Each member's facts, and the subject's own: an archive's are its file's; a tankoubon's are its
/// members' added up with the latest change, and its own creation as its addition (what the
/// library's date sort uses), the earliest member's only when that is unknown.
async fn subject_info(state: &AppState, subject: &Subject, measure: bool) -> (Vec<Value>, Value) {
    let mut members: Vec<Value> = Vec::with_capacity(subject.members.len());
    for chunk in subject.members.chunks(8) {
        let infos = futures_util::future::join_all(chunk.iter().map(archive_info)).await;
        for (archive, mut info) in chunk.iter().zip(infos) {
            info["dimensions"] = page_size_summary(state, archive, measure).await;
            members.push(info);
        }
    }
    if subject.kind == "archive" {
        let own = members.first().cloned().unwrap_or(Value::Null);
        return (members, own);
    }
    let sum = |field: &str| -> Option<u64> { members.iter().map(|i| i[field].as_u64()).sum() };
    let min = |field: &str| members.iter().filter_map(|i| i[field].as_u64()).min();
    let max = |field: &str| members.iter().filter_map(|i| i[field].as_u64()).max();
    let info = json!({
        "file_size": sum("file_size"),
        "date_added": subject.added_at.or_else(|| min("date_added")),
        "file_modified": max("file_modified"),
        "replaced_at": max("replaced_at"),
        "last_read": max("last_read"),
        "entries": sum("entries"),
        "image_entries": sum("image_entries"),
        "other_entries": sum("other_entries"),
        "folders": sum("folders"),
        "image_bytes": sum("image_bytes"),
        "image_types": merge_image_types(&members),
        "dimensions": merge_page_sizes(&members),
    });
    (members, info)
}

/// One archive or tankoubon, resolved to its members with their page offsets.
struct Subject {
    id: String,
    kind: &'static str,
    title: String,
    members: Vec<Archive>,
    /// A tankoubon's own arrival time (`Grouping::added_at`); `None` for an archive.
    added_at: Option<u64>,
}

impl Subject {
    fn size(&self) -> u64 {
        self.members.iter().map(|a| a.arcsize).sum()
    }
    fn pagecount(&self) -> u32 {
        self.members.iter().map(|a| a.pagecount).sum()
    }
    fn chapters(&self) -> usize {
        self.members.iter().map(|a| a.toc.len()).sum()
    }
    /// Every chapter as `{page, name}`, pages in the subject's own numbering.
    fn toc(&self) -> Vec<Value> {
        let mut offset = 0;
        let mut out = Vec::new();
        for member in &self.members {
            let mut entries = member.toc.clone();
            entries.sort_by_key(|e| e.page);
            out.extend(
                entries
                    .into_iter()
                    .map(|e| json!({ "page": e.page + offset, "name": e.name })),
            );
            offset += member.pagecount;
        }
        out
    }
    /// The members' totals merged, pages renumbered for a tankoubon.
    fn merged(&self, by_member: &HashMap<String, Totals>) -> Totals {
        let mut merged = Totals::default();
        let mut offset = 0;
        for member in &self.members {
            if let Some(totals) = by_member.get(member.id.as_str()) {
                merged.merge(&shifted(totals, offset));
            }
            offset += member.pagecount;
        }
        merged
    }
}

async fn subject(state: &AppState, id: &str) -> Option<Subject> {
    if id.starts_with("TANK_") {
        let tank = state
            .repos
            .groupings
            .get(&TankId(id.to_string()))
            .await
            .ok()
            .flatten()?;
        let mut members = Vec::with_capacity(tank.archives.len());
        for member in &tank.archives {
            if let Ok(Some(archive)) = state.repos.archives.get(member).await {
                members.push(archive);
            }
        }
        Some(Subject {
            id: id.to_string(),
            kind: "tankoubon",
            added_at: tank.added_at(),
            title: tank.name,
            members,
        })
    } else {
        let archive = state
            .repos
            .archives
            .get(&ArchiveId(id.to_string()))
            .await
            .ok()
            .flatten()?;
        Some(Subject {
            id: id.to_string(),
            kind: "archive",
            title: archive.title.clone(),
            members: vec![archive],
            added_at: None,
        })
    }
}

async fn subject_stats(state: &AppState, id: &str, window: Option<&str>) -> Response {
    let Some(subject) = subject(state, id).await else {
        return not_found("stats", format!("{id} doesn't exist"));
    };
    let (window_name, window) = resolve_window(state, window).await;
    let ids: Vec<String> = subject.members.iter().map(|a| a.id.to_string()).collect();
    let by_member = match repo(state).read_many(&ids, &window).await {
        Ok(found) => found,
        Err(e) => return error(StatusCode::INTERNAL_SERVER_ERROR, "stats", e.to_string()),
    };
    let totals = subject.merged(&by_member);
    let mut identities = Identities::new(state);
    let (member_infos, info) = subject_info(state, &subject, true).await;
    let mut offset = 0;
    let members: Vec<Value> = subject
        .members
        .iter()
        .zip(member_infos)
        .map(|(a, info)| {
            let row = json!({
                "id": a.id, "title": a.title, "size": a.arcsize,
                "pagecount": a.pagecount, "chapters": a.toc.len(), "page_offset": offset,
                "info": info,
            });
            offset += a.pagecount;
            row
        })
        .collect();
    let mut body = json!({
        "id": subject.id,
        "kind": subject.kind,
        "window": window_name,
        "title": subject.title,
        "size": subject.size(),
        "pagecount": subject.pagecount(),
        "chapters": subject.chapters(),
        "toc": subject.toc(),
        "info": info,
        "views": totals.views(),
        "dwell_ms": totals.dwell_ms(),
        "identities": identities.list(&totals).await,
        "pages": page_rows(&totals),
    });
    if subject.kind == "tankoubon" {
        body["members"] = json!(members);
    }
    axum::Json(body).into_response()
}

/// `GET /archives/{id}/stats?window=7d|30d|all`
async fn archive_stats(
    State(state): State<AppState>,
    Path(id): Path<String>,
    Query(query): Query<WindowQuery>,
) -> Response {
    subject_stats(&state, &id, query.window.as_deref()).await
}

/// `GET /tankoubons/{id}/stats?window=` — members merged, pages in the tankoubon's numbering.
async fn tankoubon_stats(
    State(state): State<AppState>,
    Path(id): Path<String>,
    Query(query): Query<WindowQuery>,
) -> Response {
    if !id.starts_with("TANK_") {
        return not_found("stats", format!("{id} is not a tankoubon"));
    }
    subject_stats(&state, &id, query.window.as_deref()).await
}

#[derive(Deserialize)]
struct BatchBody {
    ids: Vec<String>,
    #[serde(default)]
    window: Option<String>,
}

/// Every named subject with its merged totals, read in one batched pass.
async fn batch_totals(
    state: &AppState,
    ids: &[String],
    window: &Window,
) -> Result<Vec<(Subject, Totals, Value, Vec<Value>)>, String> {
    let mut subjects = Vec::new();
    let mut seen = HashSet::new();
    for id in ids.iter().take(MAX_BATCH) {
        if seen.insert(id.clone())
            && let Some(s) = subject(state, id).await
        {
            subjects.push(s);
        }
    }
    let member_ids: Vec<String> = subjects
        .iter()
        .flat_map(|s| s.members.iter().map(|a| a.id.to_string()))
        .collect::<HashSet<_>>()
        .into_iter()
        .collect();
    let by_member = repo(state)
        .read_many(&member_ids, window)
        .await
        .map_err(|e| e.to_string())?;
    // Eight at a time: each reads one file's metadata and entry list.
    let mut infos: Vec<(Vec<Value>, Value)> = Vec::with_capacity(subjects.len());
    for chunk in subjects.chunks(8) {
        let done =
            futures_util::future::join_all(chunk.iter().map(|s| subject_info(state, s, false)))
                .await;
        infos.extend(done);
    }
    Ok(subjects
        .into_iter()
        .zip(infos)
        .map(|(s, (members, info))| {
            let totals = s.merged(&by_member);
            (s, totals, info, members)
        })
        .collect())
}

/// `POST /stats/archives` — a summary of many archives and tankoubons at once.
async fn batch_stats(
    State(state): State<AppState>,
    axum::Json(body): axum::Json<BatchBody>,
) -> Response {
    let (window_name, window) = resolve_window(&state, body.window.as_deref()).await;
    let rows = match batch_totals(&state, &body.ids, &window).await {
        Ok(rows) => rows,
        Err(e) => return error(StatusCode::INTERNAL_SERVER_ERROR, "batch_stats", e),
    };
    let mut all = Totals::default();
    let mut size = 0;
    let mut pagecount = 0u64;
    let mut chapters = 0;
    let items: Vec<Value> = rows
        .iter()
        .map(|(s, totals, info, _)| {
            all.merge(&Totals {
                opens: totals.opens.clone(),
                actor_dwell: totals.actor_dwell.clone(),
                ..Totals::default()
            });
            size += s.size();
            pagecount += u64::from(s.pagecount());
            chapters += s.chapters();
            json!({
                "id": s.id, "kind": s.kind, "title": s.title,
                "views": totals.views(), "dwell_ms": totals.dwell_ms(),
                "size": s.size(), "pagecount": s.pagecount(), "chapters": s.chapters(),
                "by_kind": by_kind(totals),
                "info": info,
            })
        })
        .collect();
    axum::Json(json!({
        "window": window_name,
        "total": {
            "count": items.len(), "views": all.views(), "dwell_ms": all.dwell_ms(),
            "size": size, "pagecount": pagecount, "chapters": chapters,
            "by_kind": by_kind(&all),
        },
        "items": items,
    }))
    .into_response()
}

/// `DELETE /stats/guests` — forgets every guest's reading everywhere.
async fn clear_guests(State(state): State<AppState>) -> Response {
    match repo(&state).clear_guests().await {
        Ok(archives) => axum::Json(json!({ "archives": archives })).into_response(),
        Err(e) => error(
            StatusCode::INTERNAL_SERVER_ERROR,
            "clear_guest_stats",
            e.to_string(),
        ),
    }
}

/// A search term matching exactly `namespace:value`.
fn exact_tag_query(namespace: &str, value: &str) -> String {
    let escaped = value.replace('\\', "\\\\").replace('"', "\\\"");
    format!("{namespace}:\"{escaped}\"")
}

/// `GET /archives/{id}/related` — same artist, circle or cosplayer, and the same tankoubons.
async fn related(State(state): State<AppState>, Path(id): Path<ArchiveId>) -> Response {
    let archive = match state.repos.archives.get(&id).await {
        Ok(Some(a)) => a,
        Ok(None) => return not_found("related", format!("{id} doesn't exist")),
        Err(e) => return error(StatusCode::INTERNAL_SERVER_ERROR, "related", e.to_string()),
    };
    let mut groups = Vec::new();
    for namespace in ["artist", "group", "cosplayer"] {
        let prefix = format!("{namespace}:");
        let values: Vec<String> = archive
            .tags
            .iter()
            .filter_map(|t| t.tag.trim().strip_prefix(&prefix).map(str::to_string))
            .take(3)
            .collect();
        for value in values {
            let query = exact_tag_query(namespace, &value);
            let params = SearchParams {
                filter: query.clone(),
                ..Default::default()
            };
            let Ok(result) = search(
                &state.redis.archive,
                &state.redis.search,
                &state.equivalence,
                &state.bookmarks,
                &params,
            )
            .await
            else {
                continue;
            };
            let others: Vec<&String> = result.ids.iter().filter(|i| *i != id.as_str()).collect();
            if others.is_empty() {
                continue;
            }
            let mut listed = Vec::new();
            for other in others.iter().take(RELATED_LIMIT) {
                if let Ok(Some(a)) = state.repos.archives.get(&ArchiveId((*other).clone())).await {
                    listed.push(json!({ "id": a.id, "title": a.title }));
                }
            }
            groups.push(json!({
                "kind": namespace, "value": value, "query": query,
                "total": others.len(), "archives": listed,
            }));
        }
    }
    for tank in state
        .repos
        .groupings
        .for_archive(&id)
        .await
        .unwrap_or_default()
    {
        let mut listed = Vec::new();
        for member in tank
            .archives
            .iter()
            .filter(|m| **m != id)
            .take(RELATED_LIMIT)
        {
            if let Ok(Some(a)) = state.repos.archives.get(member).await {
                listed.push(json!({ "id": a.id, "title": a.title }));
            }
        }
        groups.push(json!({
            "kind": "tankoubon", "value": tank.name, "id": tank.tankid,
            "total": tank.archives.len().saturating_sub(1), "archives": listed,
        }));
    }
    axum::Json(json!({ "groups": groups })).into_response()
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn events_fold_into_one_increment_within_the_page_range() {
        let events = vec![
            Event::Open,
            Event::Page { page: 3 },
            Event::Page { page: 3 },
            Event::Page { page: 99 },
            Event::Dwell {
                page: 3,
                ms: 2_000_000,
            },
            Event::Dwell { page: 0, ms: 10 },
        ];
        let inc = increment(&events, 10);
        assert_eq!(inc.opens, 1);
        assert_eq!(inc.pages, vec![(3, 2)]);
        assert_eq!(inc.dwell, vec![(3, MAX_DWELL_MS)]);
    }

    #[test]
    fn only_well_formed_visitor_ids_are_guests() {
        assert!(valid_visitor("abcdefgh12345678"));
        assert!(!valid_visitor("ABCDEFGH12345678"));
        assert!(!valid_visitor("short"));
    }

    #[test]
    fn windows_list_their_days_back_from_today() {
        let today = jiff::civil::date(2026, 3, 2);
        assert_eq!(
            dates_back(today, 3),
            ["2026-03-02", "2026-03-01", "2026-02-28"]
        );
        assert_eq!(window_days(Some("nonsense")).1, Some(30));
    }

    #[test]
    fn tankoubon_pages_follow_member_offsets() {
        let mut member = Totals::default();
        member.page_views.insert(2, 5);
        let moved = shifted(&member, 40);
        assert_eq!(moved.page_views.get(&42), Some(&5));
    }

    #[test]
    fn exact_tag_queries_escape_quotes() {
        assert_eq!(exact_tag_query("artist", "a\"b"), "artist:\"a\\\"b\"");
    }
}
